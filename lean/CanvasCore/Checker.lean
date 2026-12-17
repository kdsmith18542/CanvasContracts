import Lean.Data.Json
import CanvasCore.Cbor
import CanvasCore.Types

/-!
# Per-build CoreIR checker (Lean 4)

Decodes canonical CoreIR CBOR (`CanvasCore.Cbor`, emitted by
`CoreContract::canonical_bytes()` in Rust) into `CoreContract` and re-checks
the core rules over it:

- `by role r` must name a declared role; only that role's capability is in
  scope, and `assetMint ... cap` must use a capability in scope;
- every referenced asset must be declared;
- every storage operation must target a declared `Map` field, with `read`/`write`
  effects declared in the handler's `uses` (reads accept `read(m)` or
  `write(m)`; puts require `write(m)`);
- every `emit` and `send` must have its `Emit(event)` / `Send(route)` effect;
- `in_state`, `next_state`, `setState` and `initial_state` must name declared
  states;
- parameters must be in range, value IDs bound before use and bound once,
  and every linear value must be consumed exactly once (dropped or reused
  linear values are refused);
- handler names and storage field names must be unique, and the schema must
  be `canvas.core.v1`.

This is the Lean side of translation validation: a buggy Rust front end that
emits a bad core form is refused. Full proofs about the checker come with the
core-rules proofs milestone; the static rules here are executable and tested
against deliberately corrupted core forms in `tests/lean_checker_tests.rs`.
-/

namespace CanvasCore.Checker

open Lean (Json toJson)
open CanvasCore.Cbor

abbrev Decode (α : Type) := Except String α

/-! ## CBOR helpers -/

def asMap (item : Cbor) : Decode (List (Cbor × Cbor)) :=
  match item with
  | .map entries => pure entries
  | _ => throw "expected CBOR map"

def asArray (item : Cbor) : Decode (List Cbor) :=
  match item with
  | .array items => pure items
  | _ => throw "expected CBOR array"

def asText (item : Cbor) : Decode String :=
  match item with
  | .text value => pure value
  | _ => throw "expected CBOR text string"

def asNat (item : Cbor) : Decode Nat :=
  match item with
  | .uint value => pure value
  | _ => throw "expected CBOR unsigned integer"

def asBytes (item : Cbor) : Decode (List UInt8) :=
  match item with
  | .bytes value => pure value
  | _ => throw "expected CBOR byte string"

def asBool (item : Cbor) : Decode Bool :=
  match item with
  | .bool value => pure value
  | _ => throw "expected CBOR boolean"

def mapField? (entries : List (Cbor × Cbor)) (key : String) : Option Cbor :=
  match entries.find? (fun entry => match entry.1 with | .text text => text == key | _ => false) with
  | some (_, value) => some value
  | none => none

def requireField (entries : List (Cbor × Cbor)) (key : String) : Decode Cbor :=
  match mapField? entries key with
  | some value => pure value
  | none => throw s!"missing CoreIR field '{key}'"

def fieldText (entries : List (Cbor × Cbor)) (key : String) : Decode String := do
  asText (← requireField entries key)

def fieldNat (entries : List (Cbor × Cbor)) (key : String) : Decode Nat := do
  asNat (← requireField entries key)

def fieldBool (entries : List (Cbor × Cbor)) (key : String) : Decode Bool := do
  asBool (← requireField entries key)

def fieldArray (entries : List (Cbor × Cbor)) (key : String) : Decode (List Cbor) := do
  asArray (← requireField entries key)

def optField? (entries : List (Cbor × Cbor)) (key : String) : Decode (Option Cbor) :=
  match mapField? entries key with
  | none => pure none
  | some .null => pure none
  | some value => pure (some value)

def optFieldText (entries : List (Cbor × Cbor)) (key : String) : Decode (Option String) := do
  match ← optField? entries key with
  | none => pure none
  | some value => pure (some (← asText value))

def optFieldNat (entries : List (Cbor × Cbor)) (key : String) : Decode (Option Nat) := do
  match ← optField? entries key with
  | none => pure none
  | some value => pure (some (← asNat value))

def decodeTextField (item : Cbor) : Decode String := asText item

/-! ## CoreIR CBOR decoding (mirrors `CoreContract::to_cbor` in Rust) -/

partial def decodeCoreType (item : Cbor) : Decode CoreType := do
  match item with
  | .text tag =>
      match tag with
      | "unit" => pure .unit
      | "bool" => pure .bool
      | "bytes" => pure .bytes
      | "text" => pure .text
      | other => throw s!"unknown CoreType '{other}'"
  | .array items =>
      match items with
      | [.text "uint", .uint bits] => pure (.uint bits)
      | [.text "int", .uint bits] => pure (.int bits)
      | [.text "decimal", .uint digits] => pure (.decimal digits)
      | [.text "address", chain] =>
          match chain with
          | .null => pure (.address none)
          | .text name => pure (.address (some name))
          | _ => throw "CoreType address chain must be text or null"
      | [.text "asset", .text name] => pure (.asset name)
      | [.text "vault", inner] => pure (.vault (← decodeCoreType inner))
      | [.text "cap", .text role] => pure (.cap role)
      | [.text "map", key, value, maxEntries] =>
          let max ←
            match maxEntries with
            | .null => pure none
            | .uint n => pure (some n)
            | _ => throw "CoreType map max_entries must be uint or null"
          pure (.map (← decodeCoreType key) (← decodeCoreType value) max)
      | [.text "bounded_vec", element, .uint maxLen] =>
          pure (.boundedVec (← decodeCoreType element) maxLen)
      | [.text "option", inner] => pure (.option (← decodeCoreType inner))
      | [.text "result", ok, err] =>
          pure (.result (← decodeCoreType ok) (← decodeCoreType err))
      | _ => throw "invalid CoreType CBOR array"
  | _ => throw "CoreType must be a CBOR text tag or array"

def decodeAssetDecl (item : Cbor) : Decode AssetDecl := do
  let entries ← asMap item
  let name ← fieldText entries "name"
  let kindText ← fieldText entries "kind"
  let kind ←
    match kindText with
    | "coin" => pure AssetKind.coin
    | "vault" => pure AssetKind.vault
    | other => throw s!"unknown asset kind '{other}'"
  pure { name := name, kind := kind }

def decodeStorageField (item : Cbor) : Decode StorageField := do
  let entries ← asMap item
  let name ← fieldText entries "name"
  let ty ← decodeCoreType (← requireField entries "ty")
  pure { name := name, ty := ty }

def decodeEffect (item : Cbor) : Decode Effect := do
  match item with
  | .text "now" => pure .now
  | .array [.text "read", .text field] => pure (.read field)
  | .array [.text "write", .text field] => pure (.write field)
  | .array [.text "send", .text route] => pure (.send route)
  | .array [.text "emit", .text event] => pure (.emit event)
  | _ => throw "invalid Effect CBOR"

def decodeCallerSpec (item : Cbor) : Decode CallerSpec := do
  match item with
  | .text "anyone" => pure .anyone
  | .array [.text "role", .text name] => pure (.role name)
  | .array [.text "actor", .text name] => pure (.actor name)
  | _ => throw "invalid CallerSpec CBOR"

def decodeParam (item : Cbor) : Decode Param := do
  let entries ← asMap item
  let name ← fieldText entries "name"
  let ty ← decodeCoreType (← requireField entries "ty")
  pure { name := name, ty := ty }

def bytesToNatBE (bytes : List UInt8) : Nat :=
  bytes.foldl (fun acc byte => acc * 256 + byte.toNat) 0

def decodeUInt128 (raw : List UInt8) : Decode Nat :=
  if raw.length == 16 then pure (bytesToNatBE raw)
  else throw s!"uint literal must be 16 bytes, got {raw.length}"

def decodeInt128 (raw : List UInt8) : Decode Int :=
  if raw.length == 16 then
    let n := bytesToNatBE raw
    if n ≥ 2 ^ 127 then pure ((n : Int) - (2 ^ 128 : Int)) else pure (n : Int)
  else throw s!"int literal must be 16 bytes, got {raw.length}"

def decodeLiteral (item : Cbor) : Decode Literal := do
  match item with
  | .array [.text "unit"] => pure .unit
  | .array [.text "bool", .bool value] => pure (.bool value)
  | .array [.text "uint", .bytes raw] => pure (.uint (← decodeUInt128 raw))
  | .array [.text "int", .bytes raw] => pure (.int (← decodeInt128 raw))
  | .array [.text "text", .text value] => pure (.text value)
  | .array [.text "bytes", .bytes raw] => pure (.bytes raw)
  | _ => throw "invalid Literal CBOR"

def decodeOperand (item : Cbor) : Decode Operand := do
  match item with
  | .array [.text "var", .uint id] => pure (.var id)
  | .array [.text "lit", literal] => pure (.lit (← decodeLiteral literal))
  | .array [.text "param", .uint index] => pure (.param index)
  | _ => throw "invalid Operand CBOR"

def decodeBinaryOp (tag : String) : Decode BinaryOp :=
  match tag with
  | "add" => pure .add
  | "sub" => pure .sub
  | "mul" => pure .mul
  | "div" => pure .div
  | "rem" => pure .rem
  | other => throw s!"unknown binary op '{other}'"

def decodeCompareOp (tag : String) : Decode CompareOp :=
  match tag with
  | "eq" => pure .eq
  | "ne" => pure .ne
  | "lt" => pure .lt
  | "le" => pure .le
  | "gt" => pure .gt
  | "ge" => pure .ge
  | other => throw s!"unknown compare op '{other}'"

def decodeChronoOp (item : Cbor) : Decode ChronoOp := do
  match item with
  | .array [.text "verify_proof", .text signer] => pure (.verifyProof signer)
  | .array [.text "verify_range", .text signer] => pure (.verifyRange signer)
  | .array [.text "find_event"] => pure .findEvent
  | .array [.text "tx_by_sender"] => pure .txBySender
  | .array [.text "tx_by_recipient"] => pure .txByRecipient
  | .array [.text "string_field", .text field] => pure (.stringField field)
  | .array [.text "u64_field", .text field] => pure (.u64Field field)
  | _ => throw "invalid ChronoOp CBOR"

def decodeExprKind (item : Cbor) : Decode ExprKind := do
  match item with
  | .array [.text "const", literal] => pure (.const (← decodeLiteral literal))
  | .array [.text "param", .uint index] => pure (.param index)
  | .array [.text "caller_address"] => pure .callerAddress
  | .array [.text "contract_id"] => pure .contractId
  | .array [.text "block_height"] => pure .blockHeight
  | .array [.text "now"] => pure .now
  | .array [.text "payment"] => pure .payment
  | .array [.text "checked_binop", .text op, left, right] =>
      pure (.checkedBinOp (← decodeBinaryOp op) (← decodeOperand left) (← decodeOperand right))
  | .array [.text "compare", .text op, left, right] =>
      pure (.compare (← decodeCompareOp op) (← decodeOperand left) (← decodeOperand right))
  | .array [.text "and", left, right] =>
      pure (.logicalAnd (← decodeOperand left) (← decodeOperand right))
  | .array [.text "or", left, right] =>
      pure (.logicalOr (← decodeOperand left) (← decodeOperand right))
  | .array [.text "not", operand] => pure (.not (← decodeOperand operand))
  | .array [.text "hash_sha256", input] =>
      pure (.hashSha256 (← decodeOperand input))
  | .array [.text "verify_signature", message, signature, publicKey] =>
      pure (.verifySignature
        (← decodeOperand message)
        (← decodeOperand signature)
        (← decodeOperand publicKey))
  | .array [.text "chrono_query", op, .array inputs] =>
      pure (.chronoQuery (← decodeChronoOp op) (← inputs.mapM decodeOperand))
  | .array [.text "storage_get", .text map, key] =>
      pure (.storageGet map (← decodeOperand key))
  | .array [.text "storage_take", .text map, key, amount] =>
      pure (.storageTake map (← decodeOperand key) (← decodeOperand amount))
  | .array [.text "asset_mint", .text asset, .text cap, amount] =>
      pure (.assetMint asset cap (← decodeOperand amount))
  | .array [.text "asset_merge", .text asset, left, right] =>
      pure (.assetMerge asset (← decodeOperand left) (← decodeOperand right))
  | .array [.text "contract_view", contract, .text method, .array args, returns] =>
      pure (.contractView (← decodeOperand contract) method (← args.mapM decodeOperand)
        (← decodeCoreType returns))
  | .array [.text "asset_burn", .text asset, .text cap, value] =>
      pure (.assetBurn asset cap (← decodeOperand value))
  | _ => throw "invalid ExprKind CBOR"

partial def decodeStmt (item : Cbor) : Decode Stmt := do
  let entries ← asMap item
  let kind ← fieldText entries "kind"
  match kind with
  | "bind" =>
      let result ← fieldNat entries "result"
      let linear ← fieldBool entries "linear"
      let expr ← decodeExprKind (← requireField entries "expr")
      pure (.bind result linear expr)
  | "put_storage" =>
      let map ← fieldText entries "map"
      let key ← decodeOperand (← requireField entries "key")
      let value ← decodeOperand (← requireField entries "value")
      pure (.putStorage map key value)
  | "set_state" => pure (.setState (← fieldText entries "state"))
  | "emit" =>
      let event ← fieldText entries "event"
      let dataJson ← fieldArray entries "data"
      let data ← dataJson.mapM (fun operand => decodeOperand operand)
      pure (.emit event data)
  | "revert" => pure (.revert (← fieldText entries "reason"))
  | "if" =>
      let condition ← decodeOperand (← requireField entries "condition")
      let thenJson ← fieldArray entries "then_body"
      let thenBody ← thenJson.mapM (fun stmt => decodeStmt stmt)
      let elseJson ← fieldArray entries "else_body"
      let elseBody ← elseJson.mapM (fun stmt => decodeStmt stmt)
      pure (.ite condition thenBody elseBody)
  | other => throw s!"unknown statement kind '{other}'"

def decodeAssetTransfer (item : Cbor) : Decode AssetTransfer := do
  let entries ← asMap item
  let asset ← fieldText entries "asset"
  let amount ← decodeOperand (← requireField entries "amount")
  pure { asset := asset, amount := amount }

def decodeSendMessage (item : Cbor) : Decode SendMessage := do
  let entries ← asMap item
  let route ← fieldText entries "route"
  let recipient ← decodeOperand (← requireField entries "recipient")
  let value ←
    match ← optField? entries "value" with
    | none => pure none
    | some transfer => pure (some (← decodeAssetTransfer transfer))
  let args ←
    match ← optField? entries "args" with
    | none => pure []
    | some argsJson => (← asArray argsJson).mapM (fun operand => decodeOperand operand)
  pure { route := route, recipient := recipient, value := value, args := args }

def decodeHandler (item : Cbor) : Decode Handler := do
  let entries ← asMap item
  let name ← fieldText entries "name"
  let guard ← decodeCallerSpec (← requireField entries "by")
  let usesJson ← fieldArray entries "uses"
  let uses ← usesJson.mapM (fun effect => decodeEffect effect)
  let inState ← optFieldText entries "in_state"
  let nextState ← optFieldText entries "next_state"
  let paramsJson ← fieldArray entries "params"
  let params ← paramsJson.mapM (fun param => decodeParam param)
  let bodyJson ← fieldArray entries "body"
  let body ← bodyJson.mapM (fun stmt => decodeStmt stmt)
  let sendsJson ← fieldArray entries "sends"
  let sends ← sendsJson.mapM (fun send => decodeSendMessage send)
  pure { name := name, «by» := guard, uses := uses, inState := inState, nextState := nextState,
         params := params, body := body, sends := sends }

def decodeContractItem (item : Cbor) : Decode CoreContract := do
  let entries ← asMap item
  let schema ← fieldText entries "schema"
  let name ← fieldText entries "name"
  let assetsJson ← fieldArray entries "assets"
  let assets ← assetsJson.mapM (fun asset => decodeAssetDecl asset)
  let rolesJson ← fieldArray entries "roles"
  let roles ← rolesJson.mapM (fun role => asText role)
  let statesJson ← fieldArray entries "states"
  let states ← statesJson.mapM (fun state => asText state)
  let initialState ← optFieldText entries "initial_state"
  let storageJson ← fieldArray entries "storage"
  let storage ← storageJson.mapM (fun field => decodeStorageField field)
  let handlersJson ← fieldArray entries "handlers"
  let handlers ← handlersJson.mapM (fun handler => decodeHandler handler)
  pure { schema := schema, name := name, assets := assets, roles := roles, states := states,
         initialState := initialState, storage := storage, handlers := handlers }

/-- Decodes canonical CoreIR CBOR bytes into a `CoreContract`. -/
def decodeContractCbor (bytes : Array UInt8) : Decode CoreContract := do
  let item ← decodeCanonical bytes
  decodeContractItem item

/-! ## Violations -/

inductive Violation where
  | unsupportedSchema (schema : String)
  | duplicateHandler (handler : String)
  | duplicateStorageField (field : String)
  | undeclaredInitialState (state : String)
  | unknownRole (handler role : String)
  | undeclaredAsset (handler asset : String)
  | undeclaredStorageAsset (field asset : String)
  | undeclaredStorageMap (handler map : String)
  | missingEffect (handler effect : String)
  | capabilityNotGranted (handler cap : String)
  | undeclaredState (handler state : String)
  | paramOutOfRange (handler : String) (index : Nat)
  | missingValue (handler : String) (id : Nat)
  | linearUsedTwice (handler : String) (id : Nat)
  | linearDropped (handler : String) (id : Nat)
  | duplicateBinding (handler : String) (id : Nat)
  | unbalancedBranchLinear (handler branch : String)
  deriving Repr, DecidableEq

def optStrJson : Option String → Json
  | some value => toJson value
  | none => Json.null

def violationJson (code : String) (handler : Option String) (detail : String) : Json :=
  Json.mkObj [
    ("code", toJson code),
    ("handler", optStrJson handler),
    ("detail", toJson detail)
  ]

def violationToJson : Violation → Json
  | .unsupportedSchema schema =>
      violationJson "unsupported_schema" none schema
  | .duplicateHandler handler =>
      violationJson "duplicate_handler" (some handler) handler
  | .duplicateStorageField field =>
      violationJson "duplicate_storage_field" none field
  | .undeclaredInitialState state =>
      violationJson "undeclared_initial_state" none state
  | .unknownRole handler role =>
      violationJson "unknown_role" (some handler) role
  | .undeclaredAsset handler asset =>
      violationJson "undeclared_asset" (some handler) asset
  | .undeclaredStorageAsset field asset =>
      violationJson "undeclared_storage_asset" none s!"field '{field}': asset '{asset}'"
  | .undeclaredStorageMap handler map =>
      violationJson "undeclared_storage_map" (some handler) map
  | .missingEffect handler effect =>
      violationJson "missing_effect" (some handler) effect
  | .capabilityNotGranted handler cap =>
      violationJson "capability_not_granted" (some handler) cap
  | .undeclaredState handler state =>
      violationJson "undeclared_state" (some handler) state
  | .paramOutOfRange handler index =>
      violationJson "param_out_of_range" (some handler) (toString index)
  | .missingValue handler id =>
      violationJson "missing_value" (some handler) (toString id)
  | .linearUsedTwice handler id =>
      violationJson "linear_used_twice" (some handler) (toString id)
  | .linearDropped handler id =>
      violationJson "linear_dropped" (some handler) (toString id)
  | .duplicateBinding handler id =>
      violationJson "duplicate_binding" (some handler) (toString id)
  | .unbalancedBranchLinear handler branch =>
      violationJson "unbalanced_branch_linear" (some handler)
        s!"{branch} branch changes outer linear state"

/-! ## Static rule checks -/

structure HandlerCheck where
  contract : CoreContract
  handler : Handler
  capabilities : List String
  bound : List (Nat × Bool) := []
  linearLive : List Nat := []
  linearConsumed : List Nat := []
  violations : List Violation := []

def addViolation (state : HandlerCheck) (violation : Violation) : HandlerCheck :=
  { state with violations := violation :: state.violations }

def isDeclaredMap (contract : CoreContract) (map : String) : Bool :=
  contract.storage.any (fun field =>
    field.name == map && match field.ty with | .map _ _ _ => true | _ => false)

def isDeclaredAsset (contract : CoreContract) (asset : String) : Bool :=
  contract.assets.any (fun declaration => declaration.name == asset)

def isDeclaredRole (contract : CoreContract) (role : String) : Bool :=
  contract.roles.contains role

def isDeclaredState (contract : CoreContract) (state : String) : Bool :=
  contract.states.contains state

def usesReadOrWrite (handler : Handler) (map : String) : Bool :=
  handler.uses.any (fun effect =>
    match effect with
    | .read name => name == map
    | .write name => name == map
    | _ => false)

def usesWrite (handler : Handler) (map : String) : Bool :=
  handler.uses.any (fun effect =>
    match effect with
    | .write name => name == map
    | _ => false)

def usesSend (handler : Handler) (route : String) : Bool :=
  handler.uses.any (fun effect =>
    match effect with
    | .send name => name == route
    | _ => false)

def usesEmit (handler : Handler) (event : String) : Bool :=
  handler.uses.any (fun effect =>
    match effect with
    | .emit name => name == event
    | _ => false)

def usesNow (handler : Handler) : Bool :=
  handler.uses.any (fun effect =>
    match effect with
    | .now => true
    | _ => false)

/-- Records a use of an operand: parameter bounds, bound values and linear use counts. -/
def useOperand (state : HandlerCheck) (operand : Operand) : HandlerCheck :=
  match operand with
  | .lit _ => state
  | .param index =>
      if index < state.handler.params.length then state
      else addViolation state (.paramOutOfRange state.handler.name index)
  | .var id =>
      match state.bound.find? (fun entry => entry.1 == id) with
      | none => addViolation state (.missingValue state.handler.name id)
      | some (_, linear) =>
          if !linear then state
          else if state.linearLive.contains id then
            { state with
              linearLive := state.linearLive.filter (fun live => live != id)
              linearConsumed := id :: state.linearConsumed }
          else if state.linearConsumed.contains id then
            addViolation state (.linearUsedTwice state.handler.name id)
          else
            addViolation state (.missingValue state.handler.name id)

def checkStorageRead (state : HandlerCheck) (map : String) (operand : Operand) : HandlerCheck :=
  if !isDeclaredMap state.contract map then
    useOperand (addViolation state (.undeclaredStorageMap state.handler.name map)) operand
  else if !usesReadOrWrite state.handler map then
    useOperand (addViolation state (.missingEffect state.handler.name s!"read({map})")) operand
  else
    useOperand state operand

def checkExpr (state : HandlerCheck) (expr : ExprKind) : HandlerCheck :=
  match expr with
  | .const _ => state
  | .param index =>
      if index < state.handler.params.length then state
      else addViolation state (.paramOutOfRange state.handler.name index)
  | .callerAddress => state
  | .contractId => state
  | .blockHeight => state
  | .now =>
      if usesNow state.handler then state
      else addViolation state (.missingEffect state.handler.name "now")
  | .payment => state
  | .checkedBinOp _ left right => useOperand (useOperand state left) right
  | .compare _ left right => useOperand (useOperand state left) right
  | .logicalAnd left right => useOperand (useOperand state left) right
  | .logicalOr left right => useOperand (useOperand state left) right
  | .not operand => useOperand state operand
  | .hashSha256 input => useOperand state input
  | .verifySignature message signature publicKey =>
      useOperand (useOperand (useOperand state message) signature) publicKey
  | .chronoQuery _ inputs => inputs.foldl useOperand state
  | .storageGet map key => checkStorageRead state map key
  | .storageTake map key amount =>
      useOperand (checkStorageRead state map key) amount
  | .assetMint asset cap amount =>
      let state1 :=
        if isDeclaredAsset state.contract asset then state
        else addViolation state (.undeclaredAsset state.handler.name asset)
      let state2 :=
        if state.capabilities.contains cap then state1
        else addViolation state1 (.capabilityNotGranted state.handler.name cap)
      useOperand state2 amount
  | .assetMerge asset left right =>
      let state1 :=
        if isDeclaredAsset state.contract asset then state
        else addViolation state (.undeclaredAsset state.handler.name asset)
      useOperand (useOperand state1 left) right
  | .assetBurn asset cap value =>
      let state1 :=
        if isDeclaredAsset state.contract asset then state
        else addViolation state (.undeclaredAsset state.handler.name asset)
      let state2 :=
        if state.capabilities.contains cap then state1
        else addViolation state1 (.capabilityNotGranted state.handler.name cap)
      useOperand state2 value
  | .contractView contract _ args _ => args.foldl useOperand (useOperand state contract)

def listEqNat (left right : List Nat) : Bool :=
  left.length == right.length &&
    left.all (fun value => right.contains value) &&
    right.all (fun value => left.contains value)

def duplicateNatIds (ids : List Nat) : List Nat :=
  (ids.foldl (fun (seenAndDups : List Nat × List Nat) id =>
    let (seen, dups) := seenAndDups
    if seen.contains id then (seen, id :: dups) else (id :: seen, dups)) ([], [])).2.reverse

mutual
def stmtBindIds (stmt : Stmt) : List Nat :=
  match stmt with
  | .bind result _ _ => [result]
  | .ite _ thenBody elseBody =>
      stmtBindIdsList thenBody ++ stmtBindIdsList elseBody
  | _ => []
termination_by sizeOf stmt
decreasing_by
  all_goals simp_wf
  all_goals omega

def stmtBindIdsList (stmts : List Stmt) : List Nat :=
  match stmts with
  | [] => []
  | stmt :: rest => stmtBindIds stmt ++ stmtBindIdsList rest
termination_by sizeOf stmts
end

def branchOuterIds (state1 : HandlerCheck) : List Nat :=
  state1.bound.map (fun entry => entry.1)

def branchOuterLinearLive (state1 branch : HandlerCheck) : List Nat :=
  let outerIds := branchOuterIds state1
  branch.linearLive.filter (fun id => outerIds.contains id)

def branchOuterLinearConsumed (state1 branch : HandlerCheck) : List Nat :=
  let outerIds := branchOuterIds state1
  branch.linearConsumed.filter (fun id => outerIds.contains id)

def branchOuterBalanced (state1 branch : HandlerCheck) : Bool :=
  listEqNat (branchOuterLinearLive state1 branch) state1.linearLive &&
    listEqNat (branchOuterLinearConsumed state1 branch) state1.linearConsumed

def branchLocalIds (state1 branch : HandlerCheck) : List Nat :=
  let outerIds := branchOuterIds state1
  (branch.bound.filter (fun entry => !outerIds.contains entry.1)).map
    (fun entry => entry.1)

def branchLinearViolations (state1 branch : HandlerCheck) (label : String) : List Violation :=
  let newViolations :=
    branch.violations.filter (fun violation => !state1.violations.contains violation)
  let localIds := branchLocalIds state1 branch
  let dropped : List Violation :=
    (localIds.filter (fun id => branch.linearLive.contains id)).map
      (fun id => Violation.linearDropped state1.handler.name id)
  let imbalance : List Violation :=
    if branchOuterBalanced state1 branch then []
    else [.unbalancedBranchLinear state1.handler.name label]
  newViolations.reverse ++ dropped ++ imbalance

mutual
def checkStmt (state : HandlerCheck) (stmt : Stmt) : HandlerCheck :=
  match stmt with
  | .bind result linear expr =>
      let state1 := checkExpr state expr
      if state1.bound.any (fun entry => entry.1 == result) then
        addViolation state1 (.duplicateBinding state.handler.name result)
      else
        let bound' := (result, linear) :: state1.bound
        let state2 := { state1 with bound := bound' }
        if linear then { state2 with linearLive := result :: state2.linearLive } else state2
  | .putStorage map key value =>
      let state1 :=
        if !isDeclaredMap state.contract map then
          addViolation state (.undeclaredStorageMap state.handler.name map)
        else if !usesWrite state.handler map then
          addViolation state (.missingEffect state.handler.name s!"write({map})")
        else state
      useOperand (useOperand state1 key) value
  | .setState target =>
      if isDeclaredState state.contract target then state
      else addViolation state (.undeclaredState state.handler.name target)
  | .emit event data =>
      let state1 :=
        if usesEmit state.handler event then state
        else addViolation state (.missingEffect state.handler.name s!"emit({event})")
      data.foldl useOperand state1
  | .revert _ => state
  | .ite condition thenBody elseBody =>
      let state1 := useOperand state condition
      let thenState := checkStmts thenBody state1
      let elseState := checkStmts elseBody state1
      let thenExtra := branchLinearViolations state1 thenState "then"
      let elseExtra := branchLinearViolations state1 elseState "else"
      -- Branch-local bindings are scoped to the branch; outer bindings and
      -- linear state are restored for statements after the `if`.
      { state1 with
        violations := (elseExtra ++ thenExtra).reverse ++ state1.violations }
termination_by sizeOf stmt

def checkStmts (stmts : List Stmt) (state : HandlerCheck) : HandlerCheck :=
  match stmts with
  | [] => state
  | stmt :: rest => checkStmts rest (checkStmt state stmt)
termination_by sizeOf stmts
end

def checkSend (state : HandlerCheck) (send : SendMessage) : HandlerCheck :=
  let state1 :=
    if usesSend state.handler send.route then state
    else addViolation state (.missingEffect state.handler.name s!"send({send.route})")
  let state2 := useOperand state1 send.recipient
  let state3 :=
    match send.value with
    | none => state2
    | some transfer =>
        let state2' :=
          if isDeclaredAsset state.contract transfer.asset then state2
          else addViolation state2 (.undeclaredAsset state.handler.name transfer.asset)
        useOperand state2' transfer.amount
  send.args.foldl useOperand state3

def handlerStart (contract : CoreContract) (handler : Handler) : HandlerCheck :=
  let capabilities : List String :=
    match handler.«by» with
    | .role role => [role]
    | _ => []
  let initialViolations : List Violation :=
    match handler.«by» with
    | .role role =>
        if isDeclaredRole contract role then []
        else [.unknownRole handler.name role]
    | _ => []
  let stateViolations : List Violation :=
    (match handler.inState with
      | some state =>
          if isDeclaredState contract state then [] else [.undeclaredState handler.name state]
      | none => []) ++
    (match handler.nextState with
      | some state =>
          if isDeclaredState contract state then [] else [.undeclaredState handler.name state]
      | none => [])
  { contract := contract
    handler := handler
    capabilities := capabilities
    violations := (initialViolations ++ stateViolations).reverse }

def handlerAfterBody (contract : CoreContract) (handler : Handler) : HandlerCheck :=
  handler.body.foldl checkStmt (handlerStart contract handler)

def handlerAfterSends (contract : CoreContract) (handler : Handler) : HandlerCheck :=
  handler.sends.foldl checkSend (handlerAfterBody contract handler)

def finalizeHandlerCheck (handler : Handler) (afterSends : HandlerCheck) : HandlerCheck :=
  let afterLinear := afterSends.linearLive.foldl
    (fun state id => addViolation state (.linearDropped handler.name id))
    afterSends
  -- Bind ids must be unique across all nested branch bodies too.
  let allBindIds :=
    handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) []
  let duplicates := duplicateNatIds allBindIds
  duplicates.foldl
    (fun state id => addViolation state (.duplicateBinding handler.name id))
    afterLinear

def checkHandler (contract : CoreContract) (handler : Handler) : List Violation :=
  (finalizeHandlerCheck handler (handlerAfterSends contract handler)).violations.reverse

def checkCoreType (contract : CoreContract) (field : String) (ty : CoreType) :
    List Violation :=
  match ty with
  | .asset asset =>
      if isDeclaredAsset contract asset then []
      else [.undeclaredStorageAsset field asset]
  | .vault inner => checkCoreType contract field inner
  | .option inner => checkCoreType contract field inner
  | .map key value _ =>
      checkCoreType contract field key ++ checkCoreType contract field value
  | .boundedVec element _ => checkCoreType contract field element
  | .result ok err => checkCoreType contract field ok ++ checkCoreType contract field err
  | _ => []

def duplicateNames (names : List String) : List String :=
  names.foldl (fun (seenAndDups : List String × List String) name =>
    let (seen, dups) := seenAndDups
    if seen.contains name then (seen, name :: dups) else (name :: seen, dups)) ([], [])
    |> Prod.snd
    |> List.reverse

/-- Runs every static core check over the contract. Empty means the core form is accepted. -/
def checkContract (contract : CoreContract) : List Violation :=
  let schemaViolations : List Violation :=
    if contract.schema == "canvas.core.v1" then []
    else [.unsupportedSchema contract.schema]
  let handlerNameViolations : List Violation :=
    (duplicateNames (contract.handlers.map (fun handler => handler.name))).map
      (fun name => Violation.duplicateHandler name)
  let storageNameViolations : List Violation :=
    (duplicateNames (contract.storage.map (fun field => field.name))).map
      (fun name => Violation.duplicateStorageField name)
  let initialStateViolations : List Violation :=
    match contract.initialState with
    | some state =>
        if isDeclaredState contract state then [] else [.undeclaredInitialState state]
    | none => []
  let storageViolations : List Violation :=
    contract.storage.foldl (fun acc field => acc ++ checkCoreType contract field.name field.ty) []
  let handlerViolations : List Violation :=
    contract.handlers.foldl (fun acc handler => acc ++ checkHandler contract handler) []
  schemaViolations ++ handlerNameViolations ++ storageNameViolations ++
    initialStateViolations ++ storageViolations ++ handlerViolations

/-- JSON report printed by `core_cli check <core.cbor>`. -/
def checkReportJson (result : Decode (List Violation)) : Json :=
  match result with
  | .error message =>
      Json.mkObj [
        ("ok", toJson false),
        ("violations", toJson ([] : List Json)),
        ("error", toJson message)
      ]
  | .ok violations =>
      Json.mkObj [
        ("ok", toJson violations.isEmpty),
        ("violations", toJson (violations.map violationToJson)),
        ("error", Json.null)
      ]

/-- Decodes canonical CoreIR CBOR and runs the static core checks. -/
def checkCoreCbor (bytes : Array UInt8) : Decode (List Violation) := do
  let contract ← decodeContractCbor bytes
  pure (checkContract contract)

end CanvasCore.Checker
