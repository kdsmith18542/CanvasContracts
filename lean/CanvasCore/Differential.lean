import Lean.Data.Json
import CanvasCore.Semantics

/-!
# Rust ↔ Lean differential harness (Lean side)

Decodes the scenario JSON emitted by `src/core/differential.rs`, runs the calls
on the Lean reference interpreter and encodes the normalized outcome JSON. The
Rust integration test `tests/lean_differential_tests.rs` runs the same scenario
on the Rust interpreter and asserts that both JSON outcomes are equal.

Wire format notes:
- `u128`/`i128` values (balances, amounts, literal uint/int) are decimal
  strings, because `serde_json` numbers are 64-bit;
- `Value` and `Literal` share the tagged `{"kind": ..., "value": ...}` shape;
- storage snapshots list maps sorted by name and entries sorted by key bytes,
  with keys hex-encoded from their tagged key encoding.
-/

namespace CanvasCore.Differential

open Lean (Json toJson)

abbrev Decode (α : Type) := Except String α

def field (j : Json) (key : String) : Decode Json := j.getObjVal? key

def fieldStr (j : Json) (key : String) : Decode String := do
  let v ← field j key
  v.getStr?

def fieldNat (j : Json) (key : String) : Decode Nat := do
  let v ← field j key
  v.getNat?

def fieldBool (j : Json) (key : String) : Decode Bool := do
  let v ← field j key
  v.getBool?

def fieldArr (j : Json) (key : String) : Decode (List Json) := do
  let v ← field j key
  let arr ← v.getArr?
  pure arr.toList

def fieldOpt (j : Json) (key : String) : Decode (Option Json) := do
  let v ← field j key
  if v.isNull then pure none else pure (some v)

def fieldOptMissing (j : Json) (key : String) : Decode (Option Json) := do
  match j.getObjVal? key with
  | .error _ => pure none
  | .ok v => if v.isNull then pure none else pure (some v)

def fieldOptStr (j : Json) (key : String) : Decode (Option String) := do
  match ← fieldOpt j key with
  | none => pure none
  | some v => pure (some (← v.getStr?))

def decodeNatString (j : Json) : Decode Nat := do
  let text ← j.getStr?
  match text.toNat? with
  | some n => pure n
  | none => throw s!"invalid natural number string '{text}'"

def decodeIntString (j : Json) : Decode Int := do
  let text ← j.getStr?
  match text.toInt? with
  | some n => pure n
  | none => throw s!"invalid integer string '{text}'"

def decodeBytes (j : Json) : Decode (List UInt8) := do
  let arr ← j.getArr?
  let nums ← arr.toList.mapM (fun item => item.getNat?)
  nums.mapM (fun n => if n ≤ 255 then pure (UInt8.ofNat n) else throw s!"byte out of range: {n}")

/-! ## CoreIR JSON decoding -/

partial def decodeCoreType (j : Json) : Decode CoreType := do
  let kind ← fieldStr j "kind"
  match kind with
  | "unit" => pure .unit
  | "bool" => pure .bool
  | "bytes" => pure .bytes
  | "text" => pure .text
  | "uint" =>
      let v ← field j "value"
      pure (.uint (← fieldNat v "bits"))
  | "int" =>
      let v ← field j "value"
      pure (.int (← fieldNat v "bits"))
  | "decimal" =>
      let v ← field j "value"
      pure (.decimal (← fieldNat v "digits"))
  | "address" =>
      let v ← field j "value"
      pure (.address (← fieldOptStr v "chain"))
  | "asset" => pure (.asset (← fieldStr j "value"))
  | "cap" => pure (.cap (← fieldStr j "value"))
  | "vault" =>
      let v ← field j "value"
      pure (.vault (← decodeCoreType v))
  | "option" =>
      let v ← field j "value"
      pure (.option (← decodeCoreType v))
  | "map" =>
      let v ← field j "value"
      let key ← decodeCoreType (← field v "key")
      let value ← decodeCoreType (← field v "value")
      let maxEntries ←
        match ← fieldOpt v "max_entries" with
        | none => pure none
        | some n => pure (some (← n.getNat?))
      pure (.map key value maxEntries)
  | "bounded_vec" =>
      let v ← field j "value"
      let element ← decodeCoreType (← field v "element")
      let maxLen ← fieldNat v "max_len"
      pure (.boundedVec element maxLen)
  | "result" => do
      let arr ← fieldArr j "value"
      match arr with
      | [okJson, errJson] =>
          pure (.result (← decodeCoreType okJson) (← decodeCoreType errJson))
      | _ => throw "result type expects [ok, error]"
  | other => throw s!"unknown core type kind '{other}'"

def decodeAssetDecl (j : Json) : Decode AssetDecl := do
  let name ← fieldStr j "name"
  let kind ← fieldStr j "kind"
  match kind with
  | "coin" => pure { name := name, kind := .coin }
  | "vault" => pure { name := name, kind := .vault }
  | other => throw s!"unknown asset kind '{other}'"

def decodeStorageField (j : Json) : Decode StorageField := do
  let name ← fieldStr j "name"
  let ty ← decodeCoreType (← field j "ty")
  pure { name := name, ty := ty }

def decodeEffect (j : Json) : Decode Effect := do
  let kind ← fieldStr j "kind"
  match kind with
  | "read" => pure (.read (← fieldStr j "name"))
  | "write" => pure (.write (← fieldStr j "name"))
  | "send" => pure (.send (← fieldStr j "name"))
  | "emit" => pure (.emit (← fieldStr j "name"))
  | "now" => pure .now
  | other => throw s!"unknown effect kind '{other}'"

def decodeCallerSpec (j : Json) : Decode CallerSpec := do
  let kind ← fieldStr j "kind"
  match kind with
  | "anyone" => pure .anyone
  | "role" => pure (.role (← fieldStr j "name"))
  | "actor" => pure (.actor (← fieldStr j "name"))
  | other => throw s!"unknown caller kind '{other}'"

def decodeParam (j : Json) : Decode Param := do
  let name ← fieldStr j "name"
  let ty ← decodeCoreType (← field j "ty")
  pure { name := name, ty := ty }

def decodeLiteral (j : Json) : Decode Literal := do
  let kind ← fieldStr j "kind"
  match kind with
  | "unit" => pure .unit
  | "bool" => pure (.bool (← fieldBool j "value"))
  | "uint" => do
      let v ← field j "value"
      pure (.uint (← decodeNatString v))
  | "int" => do
      let v ← field j "value"
      pure (.int (← decodeIntString v))
  | "text" => pure (.text (← fieldStr j "value"))
  | "bytes" => do
      let v ← field j "value"
      pure (.bytes (← decodeBytes v))
  | other => throw s!"unknown literal kind '{other}'"

def decodeValue (j : Json) : Decode Value := do
  pure (literalValue (← decodeLiteral j))

def decodeOperand (j : Json) : Decode Operand := do
  let kind ← fieldStr j "kind"
  match kind with
  | "var" => pure (.var (← fieldNat j "value"))
  | "lit" => do
      let v ← field j "value"
      pure (.lit (← decodeLiteral v))
  | "param" => pure (.param (← fieldNat j "value"))
  | other => throw s!"unknown operand kind '{other}'"

def decodeBinaryOp (text : String) : Decode BinaryOp :=
  match text with
  | "add" => pure .add
  | "sub" => pure .sub
  | "mul" => pure .mul
  | "div" => pure .div
  | "rem" => pure .rem
  | other => throw s!"unknown binary op '{other}'"

def decodeCompareOp (text : String) : Decode CompareOp :=
  match text with
  | "eq" => pure .eq
  | "ne" => pure .ne
  | "lt" => pure .lt
  | "le" => pure .le
  | "gt" => pure .gt
  | "ge" => pure .ge
  | other => throw s!"unknown compare op '{other}'"

def decodeExprKind (j : Json) : Decode ExprKind := do
  let kind ← fieldStr j "kind"
  match kind with
  | "const" => do
      let v ← field j "value"
      pure (.const (← decodeLiteral v))
  | "param" => pure (.param (← fieldNat j "index"))
  | "caller_address" => pure .callerAddress
  | "contract_id" => pure .contractId
  | "block_height" => pure .blockHeight
  | "now" => pure .now
  | "payment" => pure .payment
  | "checked_bin_op" => do
      let op ← decodeBinaryOp (← fieldStr j "op")
      let left ← decodeOperand (← field j "left")
      let right ← decodeOperand (← field j "right")
      pure (.checkedBinOp op left right)
  | "compare" => do
      let op ← decodeCompareOp (← fieldStr j "op")
      let left ← decodeOperand (← field j "left")
      let right ← decodeOperand (← field j "right")
      pure (.compare op left right)
  | "and" => do
      let left ← decodeOperand (← field j "left")
      let right ← decodeOperand (← field j "right")
      pure (.logicalAnd left right)
  | "or" => do
      let left ← decodeOperand (← field j "left")
      let right ← decodeOperand (← field j "right")
      pure (.logicalOr left right)
  | "not" => pure (.not (← decodeOperand (← field j "operand")))
  | "hash_sha256" =>
      pure (.hashSha256 (← decodeOperand (← field j "input")))
  | "verify_signature" => do
      let message ← decodeOperand (← field j "message")
      let signature ← decodeOperand (← field j "signature")
      let publicKey ← decodeOperand (← field j "public_key")
      pure (.verifySignature message signature publicKey)
  | "storage_get" => do
      let map ← fieldStr j "map"
      let key ← decodeOperand (← field j "key")
      pure (.storageGet map key)
  | "storage_take" => do
      let map ← fieldStr j "map"
      let key ← decodeOperand (← field j "key")
      let amount ← decodeOperand (← field j "amount")
      pure (.storageTake map key amount)
  | "asset_mint" => do
      let asset ← fieldStr j "asset"
      let cap ← fieldStr j "cap"
      let amount ← decodeOperand (← field j "amount")
      pure (.assetMint asset cap amount)
  | "asset_merge" => do
      let asset ← fieldStr j "asset"
      let left ← decodeOperand (← field j "left")
      let right ← decodeOperand (← field j "right")
      pure (.assetMerge asset left right)
  | "asset_burn" => do
      let asset ← fieldStr j "asset"
      let cap ← fieldStr j "cap"
      let value ← decodeOperand (← field j "value")
      pure (.assetBurn asset cap value)
  | "chrono_query" => do
      let opJson ← field j "op"
      let op ← match ← fieldStr opJson "op" with
        | "verify_proof" => pure (.verifyProof (← fieldStr opJson "signer"))
        | "verify_range" => pure (.verifyRange (← fieldStr opJson "signer"))
        | "find_event" => pure .findEvent
        | "tx_by_sender" => pure .txBySender
        | "tx_by_recipient" => pure .txByRecipient
        | "string_field" => pure (.stringField (← fieldStr opJson "field"))
        | "u64_field" => pure (.u64Field (← fieldStr opJson "field"))
        | other => throw s!"unknown chrono op '{other}'"
      let inputs ← (← field j "inputs").getArr?
      pure (.chronoQuery op (← inputs.toList.mapM decodeOperand))
  | "contract_view" => do
      let contract ← decodeOperand (← field j "contract")
      let method ← fieldStr j "method"
      let args ←
        match ← fieldOpt j "args" with
        | none => pure []
        | some value => do (← value.getArr?).toList.mapM decodeOperand
      let returns ← decodeCoreType (← field j "returns")
      pure (.contractView contract method args returns)
  | other => throw s!"unknown expression kind '{other}'"

partial def decodeStmt (j : Json) : Decode Stmt := do
  let kind ← fieldStr j "kind"
  match kind with
  | "bind" => do
      let result ← fieldNat j "result"
      let linear ← fieldBool j "linear"
      let expr ← decodeExprKind (← field j "expr")
      pure (.bind result linear expr)
  | "put_storage" => do
      let map ← fieldStr j "map"
      let key ← decodeOperand (← field j "key")
      let value ← decodeOperand (← field j "value")
      pure (.putStorage map key value)
  | "set_state" => pure (.setState (← fieldStr j "state"))
  | "emit" => do
      let event ← fieldStr j "event"
      let dataJson ← fieldArr j "data"
      let data ← dataJson.mapM (fun item => decodeOperand item)
      pure (.emit event data)
  | "revert" => pure (.revert (← fieldStr j "reason"))
  | "if" => do
      let condition ← decodeOperand (← field j "condition")
      let thenJson ← fieldArr j "then_body"
      let thenBody ← thenJson.mapM (fun item => decodeStmt item)
      let elseJson ← fieldArr j "else_body"
      let elseBody ← elseJson.mapM (fun item => decodeStmt item)
      pure (.ite condition thenBody elseBody)
  | other => throw s!"unknown statement kind '{other}'"

def decodeSendMessage (j : Json) : Decode SendMessage := do
  let route ← fieldStr j "route"
  let recipient ← decodeOperand (← field j "recipient")
  let value ←
    match ← fieldOpt j "value" with
    | none => pure none
    | some v => do
        let asset ← fieldStr v "asset"
        let amount ← decodeOperand (← field v "amount")
        pure (some { asset := asset, amount := amount })
  let args ←
    match ← fieldOptMissing j "args" with
    | none => pure []
    | some argsJson => do
        let arr ← argsJson.getArr?
        arr.toList.mapM (fun item => decodeOperand item)
  pure { route := route, recipient := recipient, value := value, args := args }

def decodeHandler (j : Json) : Decode Handler := do
  let name ← fieldStr j "name"
  let guard ← decodeCallerSpec (← field j "by")
  let usesJson ← fieldArr j "uses"
  let uses ← usesJson.mapM (fun item => decodeEffect item)
  let inState ← fieldOptStr j "in_state"
  let nextState ← fieldOptStr j "next_state"
  let paramsJson ← fieldArr j "params"
  let params ← paramsJson.mapM (fun item => decodeParam item)
  let bodyJson ← fieldArr j "body"
  let body ← bodyJson.mapM (fun item => decodeStmt item)
  let sendsJson ← fieldArr j "sends"
  let sends ← sendsJson.mapM (fun item => decodeSendMessage item)
  pure { name := name, «by» := guard, uses := uses, inState := inState, nextState := nextState,
         params := params, body := body, sends := sends }

def decodeContract (j : Json) : Decode CoreContract := do
  let schema ← fieldStr j "schema"
  let name ← fieldStr j "name"
  let assetsJson ← fieldArr j "assets"
  let assets ← assetsJson.mapM (fun item => decodeAssetDecl item)
  let rolesJson ← fieldArr j "roles"
  let roles ← rolesJson.mapM (fun item => item.getStr?)
  let statesJson ← fieldArr j "states"
  let states ← statesJson.mapM (fun item => item.getStr?)
  let initialState ← fieldOptStr j "initial_state"
  let storageJson ← fieldArr j "storage"
  let storage ← storageJson.mapM (fun item => decodeStorageField item)
  let handlersJson ← fieldArr j "handlers"
  let handlers ← handlersJson.mapM (fun item => decodeHandler item)
  pure { schema := schema, name := name, assets := assets, roles := roles, states := states,
         initialState := initialState, storage := storage, handlers := handlers }

/-! ## Scenario, runner and outcome JSON -/

structure SeedBalance where
  map : String
  key : Value
  amount : Nat
  deriving Repr

structure CallRequest where
  handler : String
  args : List Value
  caller : Caller
  deriving Repr

structure Scenario where
  contract : CoreContract
  initialBalances : List SeedBalance
  calls : List CallRequest
  deriving Repr

def decodeCaller (j : Json) : Decode Caller := do
  let address ← fieldOptStr j "address"
  let rolesJson ← fieldArr j "roles"
  let roles ← rolesJson.mapM (fun item => item.getStr?)
  let actorsJson ← fieldArr j "actors"
  let actors ← actorsJson.mapM (fun item => do
    let arr ← item.getArr?
    match arr.toList with
    | [nameJson, addressJson] => pure (← nameJson.getStr?, ← addressJson.getStr?)
    | _ => throw "actor entry must be [name, address]")
  let contractId ← fieldOptStr j "contract_id"
  let blockHeight ←
    match ← fieldOpt j "block_height" with
    | none => pure none
    | some value => pure (some (← decodeNatString value))
  let blockTimestamp ←
    match ← fieldOpt j "block_timestamp" with
    | none => pure none
    | some value => pure (some (← decodeNatString value))
  let payment ←
    match ← fieldOpt j "payment" with
    | none => pure none
    | some value => pure (some (← decodeNatString value))
  let verifiedSignatures ←
    match ← fieldOpt j "verified_signatures" with
    | none => pure []
    | some value => do
        let entries ← value.getArr?
        entries.toList.mapM (fun entry => do
          let arr ← entry.getArr?
          match arr.toList with
          | [messageJson, signatureJson, publicKeyJson] =>
              pure (← decodeBytes messageJson, ← decodeBytes signatureJson,
                    ← decodeBytes publicKeyJson)
          | _ => throw "verified_signatures entry must be [message, signature, public_key]")
  let viewResults ←
    match ← fieldOpt j "views" with
    | none => pure []
    | some value => do
        let entries ← value.getArr?
        entries.toList.mapM (fun entry => do
          let contract ← decodeValue (← field entry "contract")
          let method ← fieldStr entry "method"
          let args ←
            match ← fieldOpt entry "args" with
            | none => pure []
            | some argsJson => do (← argsJson.getArr?).toList.mapM decodeValue
          let result ←
            match ← fieldOpt entry "result" with
            | none => pure none
            | some Json.null => pure none
            | some resultJson => pure (some (← decodeValue resultJson))
          pure (contract, method, args, result))
  pure { address := address, roles := roles, actors := actors,
         contract_id := contractId, block_height := blockHeight,
         block_timestamp := blockTimestamp, payment := payment,
         verifiedSignatures := verifiedSignatures, viewResults := viewResults }

def decodeScenario (j : Json) : Decode Scenario := do
  let contract ← decodeContract (← field j "contract")
  let balancesJson ← fieldArr j "initial_balances"
  let initialBalances ← balancesJson.mapM (fun item => do
    let map ← fieldStr item "map"
    let key ← decodeValue (← field item "key")
    let amount ← decodeNatString (← field item "amount")
    pure { map := map, key := key, amount := amount })
  let callsJson ← fieldArr j "calls"
  let calls ← callsJson.mapM (fun item => do
    let handler ← fieldStr item "handler"
    let argsJson ← fieldArr item "args"
    let args ← argsJson.mapM (fun arg => decodeValue arg)
    let caller ← decodeCaller (← field item "caller")
    pure { handler := handler, args := args, caller := caller })
  pure { contract := contract, initialBalances := initialBalances, calls := calls }

structure CallResult where
  ok : Bool
  state : Option String
  sends : List OutgoingMessage
  events : List EmittedEvent
  error : Option AbortReason

structure ScenarioOutcome where
  results : List CallResult
  state : Option String
  storage : Storage

def seedBalances (interpreter : Interpreter) : List SeedBalance → Decode Interpreter
  | [] => pure interpreter
  | seed :: rest => do
      let next ←
        match interpreter.setBalance seed.map seed.key seed.amount with
        | .ok next => pure next
        | .error reason => throw s!"seeding '{seed.map}' failed: {repr reason}"
      seedBalances next rest

def executeCalls (interpreter : Interpreter) : List CallRequest → List CallResult × Interpreter
  | [] => ([], interpreter)
  | call :: rest =>
      match interpreter.call call.handler call.args call.caller with
      | .ok (outcome, next) =>
          let (results, final) := executeCalls next rest
          ({ ok := true, state := outcome.state, sends := outcome.sends,
             events := outcome.events, error := none } :: results, final)
      | .error reason =>
          let (results, final) := executeCalls interpreter rest
          ({ ok := false, state := none, sends := [], events := [], error := some reason }
            :: results, final)

def runScenario (scenario : Scenario) : Decode ScenarioOutcome := do
  let seeded ← seedBalances (Interpreter.initial scenario.contract) scenario.initialBalances
  let (results, final) := executeCalls seeded scenario.calls
  pure { results := results, state := final.state, storage := final.storage }

/-! ## Outcome JSON encoding -/

def optStrJson : Option String → Json
  | some value => toJson value
  | none => Json.null

def optNatStringJson : Option Nat → Json
  | some value => toJson (toString value)
  | none => Json.null

def valueToJson : Value → Json
  | .unit => Json.mkObj [("kind", toJson "unit")]
  | .bool value => Json.mkObj [("kind", toJson "bool"), ("value", toJson value)]
  | .uint value =>
      Json.mkObj [("kind", toJson "uint"), ("value", toJson (toString value))]
  | .int value =>
      Json.mkObj [("kind", toJson "int"), ("value", toJson (toString value))]
  | .text value => Json.mkObj [("kind", toJson "text"), ("value", toJson value)]
  | .bytes raw =>
      Json.mkObj [("kind", toJson "bytes"), ("value", toJson (raw.map (fun b => b.toNat)))]

def sendToJson (message : OutgoingMessage) : Json :=
  Json.mkObj [
    ("route", toJson message.route),
    ("recipient", valueToJson message.recipient),
    ("asset", optStrJson message.asset),
    ("amount", optNatStringJson message.amount),
    ("args", toJson (message.args.map valueToJson))
  ]

def eventToJson (event : EmittedEvent) : Json :=
  Json.mkObj [
    ("event", toJson event.event),
    ("data", toJson (event.data.map valueToJson))
  ]

def abortToJson : AbortReason → Json
  | .unknownHandler name =>
      Json.mkObj [("kind", toJson "unknown_handler"), ("name", toJson name)]
  | .wrongState handler expected actual =>
      Json.mkObj [("kind", toJson "wrong_state"), ("handler", toJson handler),
        ("expected", toJson expected), ("actual", toJson actual)]
  | .unauthorized handler =>
      Json.mkObj [("kind", toJson "unauthorized"), ("handler", toJson handler)]
  | .missingCapability cap =>
      Json.mkObj [("kind", toJson "missing_capability"), ("cap", toJson cap)]
  | .arityMismatch handler expected actual =>
      Json.mkObj [("kind", toJson "arity_mismatch"), ("handler", toJson handler),
        ("expected", toJson expected), ("actual", toJson actual)]
  | .insufficientBalance map available requested =>
      Json.mkObj [("kind", toJson "insufficient_balance"), ("map", toJson map),
        ("available", toJson (toString available)), ("requested", toJson (toString requested))]
  | .overflow => Json.mkObj [("kind", toJson "overflow")]
  | .underflow => Json.mkObj [("kind", toJson "underflow")]
  | .divideByZero => Json.mkObj [("kind", toJson "divide_by_zero")]
  | .typeMismatch expected found =>
      Json.mkObj [("kind", toJson "type_mismatch"), ("expected", toJson expected),
        ("found", toJson found)]
  | .missingValue id =>
      Json.mkObj [("kind", toJson "missing_value"), ("id", toJson id)]
  | .linearUsedTwice id =>
      Json.mkObj [("kind", toJson "linear_used_twice"), ("id", toJson id)]
  | .linearDropped id =>
      Json.mkObj [("kind", toJson "linear_dropped"), ("id", toJson id)]
  | .duplicateValue id =>
      Json.mkObj [("kind", toJson "duplicate_value"), ("id", toJson id)]
  | .invalidStorageKey id =>
      Json.mkObj [("kind", toJson "invalid_storage_key"), ("id", toJson id)]
  | .unknownStorageMap map =>
      Json.mkObj [("kind", toJson "unknown_storage_map"), ("map", toJson map)]
  | .mapFull map max =>
      Json.mkObj [("kind", toJson "map_full"), ("map", toJson map), ("max", toJson max)]
  | .unknownState state =>
      Json.mkObj [("kind", toJson "unknown_state"), ("state", toJson state)]
  | .paramOutOfRange index =>
      Json.mkObj [("kind", toJson "param_out_of_range"), ("index", toJson index)]
  | .missingEnv name =>
      Json.mkObj [("kind", toJson "missing_env"), ("name", toJson name)]
  | .reverted reason =>
      Json.mkObj [("kind", toJson "reverted"), ("reason", toJson reason)]

def callResultToJson (result : CallResult) : Json :=
  Json.mkObj [
    ("ok", toJson result.ok),
    ("state", optStrJson result.state),
    ("sends", toJson (result.sends.map sendToJson)),
    ("events", toJson (result.events.map eventToJson)),
    ("error", match result.error with
      | some reason => abortToJson reason
      | none => Json.null)
  ]

def hexDigit (n : Nat) : Char :=
  if n < 10 then Char.ofNat (48 + n) else Char.ofNat (87 + n)

def byteToHex (byte : UInt8) : String :=
  let n := byte.toNat
  String.ofList [hexDigit (n / 16), hexDigit (n % 16)]

def bytesToHex (bytes : List UInt8) : String :=
  bytes.foldl (fun acc byte => acc ++ byteToHex byte) ""

def insertSorted (lt : α → α → Bool) (x : α) : List α → List α
  | [] => [x]
  | y :: ys => if lt x y then x :: y :: ys else y :: insertSorted lt x ys

def sortBy (lt : α → α → Bool) (xs : List α) : List α :=
  xs.foldr (insertSorted lt) []

def bytesLt : List UInt8 → List UInt8 → Bool
  | [], [] => false
  | [], _ :: _ => true
  | _ :: _, [] => false
  | x :: xs, y :: ys =>
      if x < y then true else if y < x then false else bytesLt xs ys

def entryToJson (entry : List UInt8 × Value) : Json :=
  Json.mkObj [
    ("key_hex", toJson (bytesToHex entry.1)),
    ("value", valueToJson entry.2)
  ]

def storageToJson (storage : Storage) : List Json :=
  let sortedMaps := sortBy (fun a b => compare a.1 b.1 == .lt) storage
  sortedMaps.map (fun (map, entries) =>
    let sortedEntries := sortBy (fun a b => bytesLt a.1 b.1) entries
    Json.mkObj [
      ("map", toJson map),
      ("entries", toJson (sortedEntries.map entryToJson))
    ])

def outcomeToJson (outcome : ScenarioOutcome) : Json :=
  Json.mkObj [
    ("results", toJson (outcome.results.map callResultToJson)),
    ("state", optStrJson outcome.state),
    ("storage", toJson (storageToJson outcome.storage))
  ]

end CanvasCore.Differential
