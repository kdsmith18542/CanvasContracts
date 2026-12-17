import CanvasCore.Types

/-!
# CoreIR reference semantics (Lean 4)

Executable reference interpreter for `canvas.core.v1`, mirroring
`src/core/interp.rs`:

- guards: caller (`by`), typestate (`in_state`) and argument arity;
- checked 128-bit unsigned/signed arithmetic (overflow, underflow and division
  by zero abort the whole call);
- linear values (`bind ... linear`) must be consumed exactly once;
- run-time conditionals (`Stmt.ite`) evaluate a boolean operand and execute
  one branch body (non-boolean conditions abort with `type_mismatch`);
- storage maps are typed: `uint`/`asset` amount maps add on `put` (checked)
  and subtract on `take` (insufficient-balance abort), while scalar `text`,
  `bool`, `bytes`, ... maps overwrite on `put` and return typed defaults on
  `get` (type mismatches abort);
- `assetMint` requires the capability role granted by `by role`;
- `chronoQuery` (ChronoNode proof checks and JSON reads) is a host oracle
  (`Caller.chronoResults`), like `verifySignature`;
- `hashSha256` hashes `Bytes` or UTF-8 `Text` into a 32-byte `Bytes` digest
  using a pure Lean SHA-256 implementation checked against Rust `sha2`;
- outgoing messages are queued and returned only after the state change is
  saved; any abort leaves storage and typestate untouched;
- statement execution (`execStmt`/`execStatements`) is total by well-founded
  recursion on `sizeOf`, so CoreIR's loop-free statement trees always
  terminate (`ite_branch_size_lt` is the branch measure decrease).

The Rust and Lean interpreters are meant to be run on the same CoreIR
contracts and transaction histories (differential testing); any disagreement
is a bug in one of them.
-/

namespace CanvasCore

inductive Value where
  | unit
  | bool (value : Bool)
  | uint (value : Nat)
  | int (value : Int)
  | text (value : String)
  | bytes (value : List UInt8)
  deriving Repr, DecidableEq

/-- Whether a `contractView` result has its declared type (`uint`, `int` or
`bool`); anything else reverts `VIEW_FAILED`. -/
def viewResultFits : CoreType → Value → Bool
  | .uint _, .uint _ => true
  | .int _, .int _ => true
  | .bool, .bool _ => true
  | _, _ => false

def Value.typeName : Value → String
  | .unit => "unit"
  | .bool _ => "bool"
  | .uint _ => "uint"
  | .int _ => "int"
  | .text _ => "text"
  | .bytes _ => "bytes"

inductive AbortReason where
  | unknownHandler (name : String)
  | wrongState (handler expected actual : String)
  | unauthorized (handler : String)
  | missingCapability (cap : String)
  | arityMismatch (handler : String) (expected actual : Nat)
  | insufficientBalance (map : String) (available requested : Nat)
  | overflow
  | underflow
  | divideByZero
  | typeMismatch (expected found : String)
  | missingValue (id : Nat)
  | linearUsedTwice (id : Nat)
  | linearDropped (id : Nat)
  | duplicateValue (id : Nat)
  | invalidStorageKey (id : Nat)
  | unknownStorageMap (map : String)
  | mapFull (map : String) (max : Nat)
  | unknownState (state : String)
  | paramOutOfRange (index : Nat)
  | missingEnv (name : String)
  | reverted (reason : String)
  deriving Repr, DecidableEq

structure Caller where
  address : Option String := none
  roles : List String := []
  actors : List (String × String) := []
  contract_id : Option String := none
  block_height : Option Nat := none
  block_timestamp : Option Nat := none
  payment : Option Nat := none
  /-- Host-attested valid `(message, signature, public_key)` triples for
  `verifySignature` (the Lean reference semantics models Ed25519 verification
  as a BaaLS host oracle; malformed/absent triples verify as false). -/
  verifiedSignatures : List (List UInt8 × List UInt8 × List UInt8) := []
  /-- Host results of `chronoQuery` (ChronoNode proof checks and JSON reads
  run by pure BaaLS host functions): `(op, inputs, result)`, where a `none`
  result is a read that found nothing (reverts `CHRONO_QUERY_FAILED`). An
  unlisted query aborts with `missing_env`. -/
  chronoResults : List (ChronoOp × List Value × Option Value) := []
  /-- Host results of `contractView` (read-only calls into other contracts):
  `(contract, method, args, result)`, where a `none` result is a callee that
  failed (reverts `VIEW_FAILED`). An unlisted view aborts with `missing_env`. -/
  viewResults : List (Value × String × List Value × Option Value) := []
  deriving Repr, DecidableEq

structure OutgoingMessage where
  route : String
  recipient : Value
  asset : Option String := none
  amount : Option Nat := none
  args : List Value := []
  deriving Repr, DecidableEq

structure EmittedEvent where
  event : String
  data : List Value
  deriving Repr, DecidableEq

structure HandlerOutcome where
  sends : List OutgoingMessage := []
  events : List EmittedEvent := []
  state : Option String := none
  deriving Repr, DecidableEq

abbrev Run (α : Type) := Except AbortReason α

/-! ## Checked 128-bit arithmetic -/

def maxU128 : Nat := 2 ^ 128 - 1
def minInt128 : Int := -(2 ^ 127)
def maxInt128 : Int := 2 ^ 127 - 1

def checkedAddU (a b : Nat) : Run Nat :=
  let r := a + b
  if r ≤ maxU128 then .ok r else .error .overflow

def checkedSubU (a b : Nat) : Run Nat :=
  if b ≤ a then .ok (a - b) else .error .underflow

def checkedMulU (a b : Nat) : Run Nat :=
  let r := a * b
  if r ≤ maxU128 then .ok r else .error .overflow

def checkedDivU (a b : Nat) : Run Nat :=
  if b == 0 then .error .divideByZero else .ok (a / b)

def checkedRemU (a b : Nat) : Run Nat :=
  if b == 0 then .error .divideByZero else .ok (a % b)

/-- Signed division truncated toward zero, as in Rust. -/
def truncDiv (a b : Int) : Int :=
  let q : Int := Int.ofNat (a.natAbs / b.natAbs)
  if (a < 0 ∧ b > 0) ∨ (a > 0 ∧ b < 0) then -q else q

def truncRem (a b : Int) : Int := a - b * truncDiv a b

def checkedAddI (a b : Int) : Run Int :=
  let r := a + b
  if minInt128 ≤ r ∧ r ≤ maxInt128 then .ok r else .error .overflow

def checkedSubI (a b : Int) : Run Int :=
  let r := a - b
  if minInt128 ≤ r ∧ r ≤ maxInt128 then .ok r else .error .underflow

def checkedMulI (a b : Int) : Run Int :=
  let r := a * b
  if minInt128 ≤ r ∧ r ≤ maxInt128 then .ok r else .error .overflow

def checkedDivI (a b : Int) : Run Int :=
  if b == 0 then
    .error .divideByZero
  else
    let r := truncDiv a b
    if minInt128 ≤ r ∧ r ≤ maxInt128 then .ok r else .error .overflow

def checkedRemI (a b : Int) : Run Int :=
  if b == 0 then
    .error .divideByZero
  else if a == minInt128 && b == -1 then
    .error .overflow
  else
    let r := truncRem a b
    if minInt128 ≤ r ∧ r ≤ maxInt128 then .ok r else .error .overflow

def evalBinOp (op : BinaryOp) (left right : Value) : Run Value :=
  match left, right with
  | .uint a, .uint b =>
      match op with
      | .add => match checkedAddU a b with | .ok v => .ok (.uint v) | .error e => .error e
      | .sub => match checkedSubU a b with | .ok v => .ok (.uint v) | .error e => .error e
      | .mul => match checkedMulU a b with | .ok v => .ok (.uint v) | .error e => .error e
      | .div => match checkedDivU a b with | .ok v => .ok (.uint v) | .error e => .error e
      | .rem => match checkedRemU a b with | .ok v => .ok (.uint v) | .error e => .error e
  | .int a, .int b =>
      match op with
      | .add => match checkedAddI a b with | .ok v => .ok (.int v) | .error e => .error e
      | .sub => match checkedSubI a b with | .ok v => .ok (.int v) | .error e => .error e
      | .mul => match checkedMulI a b with | .ok v => .ok (.int v) | .error e => .error e
      | .div => match checkedDivI a b with | .ok v => .ok (.int v) | .error e => .error e
      | .rem => match checkedRemI a b with | .ok v => .ok (.int v) | .error e => .error e
  | .uint _, _ => .error (.typeMismatch "two integers of the same signedness" right.typeName)
  | .int _, _ => .error (.typeMismatch "two integers of the same signedness" right.typeName)
  | _, _ => .error (.typeMismatch "two integers of the same signedness" left.typeName)

def evalCompare (op : CompareOp) (left right : Value) : Run Value :=
  let ordering : Option Ordering :=
    match left, right with
    | .uint a, .uint b => some (compare a b)
    | .int a, .int b => some (compare a b)
    | .text a, .text b => some (compare a b)
    | _, _ => none
  let mismatch : Run Value := .error (.typeMismatch "matching comparable values" right.typeName)
  match op with
  | .eq => .ok (.bool (left == right))
  | .ne => .ok (.bool (left != right))
  | .lt =>
      match ordering with
      | some o => .ok (.bool (o == .lt))
      | none => mismatch
  | .le =>
      match ordering with
      | some o => .ok (.bool (o != .gt))
      | none => mismatch
  | .gt =>
      match ordering with
      | some o => .ok (.bool (o == .gt))
      | none => mismatch
  | .ge =>
      match ordering with
      | some o => .ok (.bool (o != .lt))
      | none => mismatch

/-! ## Storage keys -/

/-- Fixed-width big-endian bytes of a natural number. -/
def natToBytes (n : Nat) (width : Nat) : List UInt8 :=
  (List.range width).map (fun i =>
    UInt8.ofNat ((n / 256 ^ (width - 1 - i)) % 256))

/-- Two's complement `mod 2^128` for signed keys. -/
def intToTwosComplement (value : Int) : Nat :=
  (value % (2 ^ 128)).toNat

/-- Deterministic storage key encoding; same tags as `storage_key_bytes` in Rust. -/
def storageKeyBytes : Value → Option (List UInt8)
  | .uint number => some (0x00 :: natToBytes number 16)
  | .int number => some (0x01 :: natToBytes (intToTwosComplement number) 16)
  | .text text => some (0x02 :: text.toUTF8.toList)
  | .bytes raw => some (0x03 :: raw)
  | .bool flag => some [0x04, if flag then 1 else 0]
  | .unit => none

def literalValue : Literal → Value
  | .unit => .unit
  | .bool value => .bool value
  | .uint value => .uint value
  | .int value => .int value
  | .text value => .text value
  | .bytes value => .bytes value

def keyBytesOrError (value : Value) : Run (List UInt8) :=
  match storageKeyBytes value with
  | some bytes => .ok bytes
  | none => .error (.invalidStorageKey 0)

/-! ## Storage maps -/

/-- Stored entries per map: storage key bytes to a typed runtime value. -/
abbrev StorageEntries := List (List UInt8 × Value)
abbrev Storage := List (String × StorageEntries)

def getMapEntries (storage : Storage) (map : String) : StorageEntries :=
  match storage.find? (fun entry => entry.1 == map) with
  | some (_, entries) => entries
  | none => []

def setMapEntries (storage : Storage) (map : String) (entries : StorageEntries) : Storage :=
  if storage.any (fun entry => entry.1 == map) then
    storage.map (fun entry => if entry.1 == map then (map, entries) else entry)
  else
    storage ++ [(map, entries)]

def getStored (entries : StorageEntries) (key : List UInt8) : Option Value :=
  match entries.find? (fun entry => entry.1 == key) with
  | some (_, value) => some value
  | none => none

def putStored (entries : StorageEntries) (key : List UInt8) (value : Value) : StorageEntries :=
  if entries.any (fun entry => entry.1 == key) then
    entries.map (fun entry => if entry.1 == key then (key, value) else entry)
  else
    entries ++ [(key, value)]

def removeStored (entries : StorageEntries) (key : List UInt8) : StorageEntries :=
  entries.filter (fun entry => entry.1 != key)

def storedAmount (entries : StorageEntries) (key : List UInt8) : Nat :=
  match getStored entries key with
  | some (.uint amount) => amount
  | _ => 0

def ensureMap (contract : CoreContract) (map : String) : Run Unit :=
  if contract.storage.any (fun field =>
      field.name == map && match field.ty with | .map _ _ _ => true | _ => false) then
    .ok ()
  else
    .error (.unknownStorageMap map)

def mapValueType (contract : CoreContract) (map : String) : Option CoreType :=
  match contract.storage.find? (fun field => field.name == map) with
  | some field => match field.ty with | .map _ value _ => some value | _ => none
  | none => none

def mapMaxEntries (contract : CoreContract) (map : String) : Option Nat :=
  match contract.storage.find? (fun field => field.name == map) with
  | some field => match field.ty with | .map _ _ maxEntries => maxEntries | _ => none
  | none => none

def checkMapCapacity (contract : CoreContract) (map : String) (entries : StorageEntries)
    (key : List UInt8) : Run Unit :=
  if (getStored entries key).isSome then
    .ok ()
  else
    match mapMaxEntries contract map with
    | some max =>
        if entries.length >= max then
          .error (.mapFull map max)
        else
          .ok ()
    | none => .ok ()

/-- `uint` and `asset` maps are amounts: missing keys read 0, `put` adds with
overflow checks and `take` subtracts. Other scalar maps overwrite on `put` and
return the declared value type's default when missing. -/
def isAmountType : CoreType → Bool
  | .uint _ => true
  | .asset _ => true
  | _ => false

def storageTypeName : CoreType → String
  | .unit => "unit"
  | .bool => "bool"
  | .uint _ => "uint"
  | .asset _ => "uint"
  | .int _ => "int"
  | .text => "text"
  | .address _ => "text"
  | .bytes => "bytes"
  | _ => "storage value"

def storageValueMatches : CoreType → Value → Bool
  | .unit, .unit => true
  | .bool, .bool _ => true
  | .int _, .int _ => true
  | .text, .text _ => true
  | .address _, .text _ => true
  | .bytes, .bytes _ => true
  | .uint _, .uint _ => true
  | .asset _, .uint _ => true
  | _, _ => false

def defaultStorageValue : CoreType → Option Value
  | .unit => some .unit
  | .bool => some (.bool false)
  | .uint _ => some (.uint 0)
  | .asset _ => some (.uint 0)
  | .int _ => some (.int 0)
  | .text => some (.text "")
  | .address _ => some (.text "")
  | .bytes => some (.bytes [])
  | _ => none

/-! ## Handler execution -/

/-- The asset name of a declared amount map (`Map<K, Asset A>`), if any. -/
def contractMapAsset? (contract : CoreContract) (map : String) : Option String :=
  match contract.storage.find? (fun field => field.name == map) with
  | some field =>
      match field.ty with
      | .map _ (.asset asset) _ => some asset
      | _ => none
  | none => none

/-- Static asset provenance of a binding expression, used to tag live linear
values for the asset-conservation proof. -/
def exprAssetTag (contract : CoreContract) (_handler : Handler) (expr : ExprKind) :
    Option String :=
  match expr with
  | .assetMint asset _ _ => some asset
  | .assetMerge asset _ _ => some asset
  | .storageTake map _ _ => contractMapAsset? contract map
  | _ => none

structure Frame where
  contract : CoreContract
  handler : Handler
  caller : Caller
  args : List Value
  capabilities : List String
  env : List (Nat × Value) := []
  linearLive : List Nat := []
  linearConsumed : List Nat := []
  storage : Storage := []
  state : Option String := none
  sends : List OutgoingMessage := []
  events : List EmittedEvent := []
  /-- Asset tag of each linear binding (proof bookkeeping; never affects
  execution results). -/
  linearAssets : List (Nat × String) := []
  /-- Assets minted by successful `assetMint` expressions, in order. -/
  minted : List (String × Nat) := []
  /-- Assets burned by successful `assetBurn` expressions, in order. -/
  burned : List (String × Nat) := []

def lookupEnv (env : List (Nat × Value)) (id : Nat) : Option Value :=
  match env.find? (fun entry => entry.1 == id) with
  | some (_, value) => some value
  | none => none

def evalOperand (frame : Frame) (operand : Operand) : Run (Value × Frame) :=
  match operand with
  | .lit literal => .ok (literalValue literal, frame)
  | .param index =>
      match frame.args[index]? with
      | some value => .ok (value, frame)
      | none => .error (.paramOutOfRange index)
  | .var id =>
      if frame.linearLive.contains id then
        let frame1 := { frame with
          linearLive := frame.linearLive.filter (fun x => x != id)
          linearConsumed := id :: frame.linearConsumed }
        match lookupEnv frame.env id with
        | some value => .ok (value, frame1)
        | none => .error (.missingValue id)
      else if frame.linearConsumed.contains id then
        .error (.linearUsedTwice id)
      else
        match lookupEnv frame.env id with
        | some value => .ok (value, frame)
        | none => .error (.missingValue id)

def evalOperands (frame : Frame) (operands : List Operand) : Run (List Value × Frame) :=
  match operands with
  | [] => .ok ([], frame)
  | operand :: rest => do
      let (value, frame1) ← evalOperand frame operand
      let (values, frame2) ← evalOperands frame1 rest
      pure (value :: values, frame2)

/-! ## SHA-256 (pure reference implementation for `ExprKind.hashSha256`) -/

def mask32 (x : Nat) : Nat := x % 4294967296

def xor32 (a b : Nat) : Nat := mask32 (Nat.xor (mask32 a) (mask32 b))

def and32 (a b : Nat) : Nat := mask32 (Nat.land (mask32 a) (mask32 b))

def not32 (a : Nat) : Nat := Nat.xor (mask32 a) 4294967295

def rotr32 (x n : Nat) : Nat :=
  let x := mask32 x
  mask32 (x / 2 ^ n + (x % 2 ^ n) * 2 ^ (32 - n))

def shr32 (x n : Nat) : Nat := mask32 x / 2 ^ n

def sha256K : List Nat :=
  [0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
   0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
   0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
   0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
   0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
   0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
   0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
   0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
   0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
   0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
   0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
   0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
   0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
   0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
   0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
   0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2]

def sha256Pad (input : List UInt8) : List Nat :=
  let bytes := input.map (fun byte => byte.toNat)
  let len := bytes.length
  let rem := (len + 1) % 64
  let zeros := if rem <= 56 then 56 - rem else 120 - rem
  let bitLen := len * 8
  let lenBytes := (List.range 8).map
    (fun i => (bitLen / 2 ^ (8 * (7 - i))) % 256)
  bytes ++ [128] ++ List.replicate zeros 0 ++ lenBytes

def sha256Chunks (fuel : Nat) (xs : List Nat) : List (List Nat) :=
  match fuel with
  | 0 => []
  | fuel + 1 =>
      match xs with
      | [] => []
      | _ => xs.take 64 :: sha256Chunks fuel (xs.drop 64)

def sha256Schedule (block : List Nat) : List Nat :=
  let w0 := (List.range 16).map (fun i =>
    mask32 (block.getD (4 * i) 0 * 16777216 +
            block.getD (4 * i + 1) 0 * 65536 +
            block.getD (4 * i + 2) 0 * 256 +
            block.getD (4 * i + 3) 0))
  (List.range 48).foldl (fun (w : List Nat) (i : Nat) =>
    let t := i + 16
    let x := w.getD (t - 15) 0
    let y := w.getD (t - 2) 0
    let s0 := xor32 (rotr32 x 7) (xor32 (rotr32 x 18) (shr32 x 3))
    let s1 := xor32 (rotr32 y 17) (xor32 (rotr32 y 19) (shr32 y 10))
    let next := mask32 (w.getD (t - 16) 0 + s0 + w.getD (t - 7) 0 + s1)
    w ++ [next]) w0

def sha256Compress (hash block : List Nat) : List Nat :=
  let w := sha256Schedule block
  let h0 := hash.getD 0 0
  let h1 := hash.getD 1 0
  let h2 := hash.getD 2 0
  let h3 := hash.getD 3 0
  let h4 := hash.getD 4 0
  let h5 := hash.getD 5 0
  let h6 := hash.getD 6 0
  let h7 := hash.getD 7 0
  let state := (List.range 64).foldl (fun (s : List Nat) (i : Nat) =>
    let a := s.getD 0 0
    let b := s.getD 1 0
    let c := s.getD 2 0
    let d := s.getD 3 0
    let e := s.getD 4 0
    let f := s.getD 5 0
    let g := s.getD 6 0
    let h := s.getD 7 0
    let s1 := xor32 (rotr32 e 6) (xor32 (rotr32 e 11) (rotr32 e 25))
    let ch := xor32 (and32 e f) (and32 (not32 e) g)
    let temp1 := mask32 (h + s1 + ch + sha256K.getD i 0 + w.getD i 0)
    let s0 := xor32 (rotr32 a 2) (xor32 (rotr32 a 13) (rotr32 a 22))
    let maj := xor32 (and32 a b) (xor32 (and32 a c) (and32 b c))
    let temp2 := mask32 (s0 + maj)
    [mask32 (temp1 + temp2), a, b, c, mask32 (d + temp1), e, f, g])
    [h0, h1, h2, h3, h4, h5, h6, h7]
  [mask32 (h0 + state.getD 0 0), mask32 (h1 + state.getD 1 0),
   mask32 (h2 + state.getD 2 0), mask32 (h3 + state.getD 3 0),
   mask32 (h4 + state.getD 4 0), mask32 (h5 + state.getD 5 0),
   mask32 (h6 + state.getD 6 0), mask32 (h7 + state.getD 7 0)]

def sha256WordBytes (word : Nat) : List UInt8 :=
  [((word / 16777216) % 256).toUInt8,
   ((word / 65536) % 256).toUInt8,
   ((word / 256) % 256).toUInt8,
   (word % 256).toUInt8]

def sha256Bytes (input : List UInt8) : List UInt8 :=
  let padded := sha256Pad input
  let blocks := sha256Chunks ((padded.length + 63) / 64) padded
  let initial := [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
                  0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]
  let final := blocks.foldl (fun hash block => sha256Compress hash block) initial
  List.flatten (final.map sha256WordBytes)

def evalExpr (frame : Frame) (expr : ExprKind) : Run (Value × Frame) :=
  match expr with
  | .const value => .ok (literalValue value, frame)
  | .param index =>
      match frame.args[index]? with
      | some value => .ok (value, frame)
      | none => .error (.paramOutOfRange index)
  | .callerAddress =>
      match frame.caller.address with
      | some address => .ok (.text address, frame)
      | none => .error (.unauthorized frame.handler.name)
  | .contractId =>
      match frame.caller.contract_id with
      | some id => .ok (.text id, frame)
      | none => .error (.missingEnv "contract_id")
  | .blockHeight =>
      match frame.caller.block_height with
      | some height => .ok (.uint height, frame)
      | none => .error (.missingEnv "block_height")
  | .now =>
      match frame.caller.block_timestamp with
      | some timestamp => .ok (.uint timestamp, frame)
      | none => .error (.missingEnv "now")
  | .payment =>
      match frame.caller.payment with
      | some amount => .ok (.uint amount, frame)
      | none => .error (.missingEnv "payment")
  | .checkedBinOp op left right => do
      let (leftValue, frame1) ← evalOperand frame left
      let (rightValue, frame2) ← evalOperand frame1 right
      let result ← evalBinOp op leftValue rightValue
      pure (result, frame2)
  | .compare op left right => do
      let (leftValue, frame1) ← evalOperand frame left
      let (rightValue, frame2) ← evalOperand frame1 right
      let result ← evalCompare op leftValue rightValue
      pure (result, frame2)
  | .logicalAnd left right => do
      let (leftValue, frame1) ← evalOperand frame left
      let (rightValue, frame2) ← evalOperand frame1 right
      match leftValue with
      | .bool a =>
          match rightValue with
          | .bool b => pure (.bool (a && b), frame2)
          | other => .error (.typeMismatch "bool" other.typeName)
      | other => .error (.typeMismatch "bool" other.typeName)
  | .logicalOr left right => do
      let (leftValue, frame1) ← evalOperand frame left
      let (rightValue, frame2) ← evalOperand frame1 right
      match leftValue with
      | .bool a =>
          match rightValue with
          | .bool b => pure (.bool (a || b), frame2)
          | other => .error (.typeMismatch "bool" other.typeName)
      | other => .error (.typeMismatch "bool" other.typeName)
  | .not operand => do
      let (value, frame1) ← evalOperand frame operand
      match value with
      | .bool flag => pure (.bool (!flag), frame1)
      | other => .error (.typeMismatch "bool" other.typeName)
  | .hashSha256 input => do
      let (value, frame1) ← evalOperand frame input
      match value with
      | .bytes raw => pure (.bytes (sha256Bytes raw), frame1)
      | .text text => pure (.bytes (sha256Bytes text.toUTF8.toList), frame1)
      | other => .error (.typeMismatch "bytes or text" other.typeName)
  | .verifySignature message signature publicKey => do
      let (messageValue, frame1) ← evalOperand frame message
      let messageBytes ← match messageValue with
        | .bytes raw => pure raw
        | .text text => pure text.toUTF8.toList
        | other =>
            (Except.error (.typeMismatch "bytes or text" other.typeName) : Run (List UInt8))
      let (signatureValue, frame2) ← evalOperand frame1 signature
      let signatureBytes ← match signatureValue with
        | .bytes raw => pure raw
        | other => (Except.error (.typeMismatch "bytes" other.typeName) : Run (List UInt8))
      let (publicKeyValue, frame3) ← evalOperand frame2 publicKey
      let publicKeyBytes ← match publicKeyValue with
        | .bytes raw => pure raw
        | other => (Except.error (.typeMismatch "bytes" other.typeName) : Run (List UInt8))
      let valid := frame3.caller.verifiedSignatures.any (fun entry =>
        entry.1 == messageBytes && entry.2.1 == signatureBytes && entry.2.2 == publicKeyBytes)
      pure (.bool valid, frame3)
  | .chronoQuery op inputs => do
      let (values, frame1) ← evalOperands frame inputs
      match frame1.caller.chronoResults.find? (fun entry => entry.1 == op && entry.2.1 == values) with
      | some (_, _, some result) => pure (result, frame1)
      | some (_, _, none) => .error (.reverted "CHRONO_QUERY_FAILED")
      | none => .error (.missingEnv "chrono_query")
  | .storageGet map key => do
      ensureMap frame.contract map
      let (keyValue, frame1) ← evalOperand frame key
      let keyBytes ← keyBytesOrError keyValue
      let valueType := (mapValueType frame.contract map).getD (.uint 128)
      if isAmountType valueType then
        let amount := storedAmount (getMapEntries frame1.storage map) keyBytes
        pure (.uint amount, frame1)
      else
        match getStored (getMapEntries frame1.storage map) keyBytes with
        | some value => pure (value, frame1)
        | none =>
            match defaultStorageValue valueType with
            | some value => pure (value, frame1)
            | none => .error (.typeMismatch "storable map value" (storageTypeName valueType))
  | .storageTake map key amount => do
      ensureMap frame.contract map
      let (keyValue, frame1) ← evalOperand frame key
      let keyBytes ← keyBytesOrError keyValue
      let (amountValue, frame2) ← evalOperand frame1 amount
      match amountValue with
      | .uint requested =>
          let valueType := (mapValueType frame2.contract map).getD (.uint 128)
          if !isAmountType valueType then
            .error (.typeMismatch "uint amount map" (storageTypeName valueType))
          else
            let entries := getMapEntries frame2.storage map
            let available := storedAmount entries keyBytes
            if available < requested then
              .error (.insufficientBalance map available requested)
            else
              let remaining := available - requested
              let entries' :=
                if remaining == 0 then removeStored entries keyBytes
                else putStored entries keyBytes (.uint remaining)
              pure (.uint requested, { frame2 with storage := setMapEntries frame2.storage map entries' })
      | other => .error (.typeMismatch "uint" other.typeName)
  | .assetMint asset cap amount =>
      if !(frame.contract.assets.any (fun declaration => declaration.name == asset)) then
        .error (.typeMismatch "declared asset" "undeclared asset")
      else if !(frame.capabilities.contains cap) then
        .error (.missingCapability cap)
      else do
        let (amountValue, frame1) ← evalOperand frame amount
        match amountValue with
        | .uint value =>
            pure (.uint value, { frame1 with minted := frame1.minted ++ [(asset, value)] })
        | other => .error (.typeMismatch "uint" other.typeName)
  | .assetMerge asset left right =>
      if !(frame.contract.assets.any (fun declaration => declaration.name == asset)) then
        .error (.typeMismatch "declared asset" "undeclared asset")
      else do
        let (leftValue, frame1) ← evalOperand frame left
        let (rightValue, frame2) ← evalOperand frame1 right
        match leftValue, rightValue with
        | .uint a, .uint b =>
            match checkedAddU a b with
            | .ok sum => pure (.uint sum, frame2)
            | .error e => .error e
        | .uint _, other => .error (.typeMismatch "uint" other.typeName)
        | other, _ => .error (.typeMismatch "uint" other.typeName)
  | .assetBurn asset cap value =>
      if !(frame.contract.assets.any (fun declaration => declaration.name == asset)) then
        .error (.typeMismatch "declared asset" "undeclared asset")
      else if !(frame.capabilities.contains cap) then
        .error (.missingCapability cap)
      else do
        let (valueResult, frame1) ← evalOperand frame value
        match valueResult with
        | .uint amount =>
            pure (.unit, { frame1 with burned := frame1.burned ++ [(asset, amount)] })
        | other => .error (.typeMismatch "uint" other.typeName)
  | .contractView contract method args returns => do
      let (target, frame1) ← evalOperand frame contract
      let (values, frame2) ← evalOperands frame1 args
      match frame2.caller.viewResults.find?
          (fun entry => entry.1 == target && entry.2.1 == method && entry.2.2.1 == values) with
      | some (_, _, _, some result) =>
          if viewResultFits returns result then pure (result, frame2)
          else .error (.reverted "VIEW_FAILED")
      | some (_, _, _, none) => .error (.reverted "VIEW_FAILED")
      | none => .error (.missingEnv "contract_view")

mutual
def execStmt (frame : Frame) (stmt : Stmt) : Run Frame :=
  match stmt with
  | .bind result linear expr =>
      if frame.env.any (fun entry => entry.1 == result) then
        .error (.duplicateValue result)
      else
        match evalExpr frame expr with
        | .error e => .error e
        | .ok (value, frame1) =>
            let env' := (result, value) :: frame1.env
            let live' := if linear then result :: frame1.linearLive else frame1.linearLive
            let tags' :=
              if linear then
                match exprAssetTag frame1.contract frame1.handler expr with
                | some asset => (result, asset) :: frame1.linearAssets
                | none => frame1.linearAssets
              else frame1.linearAssets
            .ok { frame1 with env := env', linearLive := live', linearAssets := tags' }
  | .putStorage map key value => do
      ensureMap frame.contract map
      let (keyValue, frame1) ← evalOperand frame key
      let keyBytes ← keyBytesOrError keyValue
      let (valueValue, frame2) ← evalOperand frame1 value
      let valueType := (mapValueType frame2.contract map).getD (.uint 128)
      if isAmountType valueType then
        match valueValue with
        | .uint amount =>
            let entries := getMapEntries frame2.storage map
            let current := storedAmount entries keyBytes
            let next ← checkedAddU current amount
            checkMapCapacity frame2.contract map entries keyBytes
            let entries' := putStored entries keyBytes (.uint next)
            pure { frame2 with storage := setMapEntries frame2.storage map entries' }
        | other => .error (.typeMismatch "uint" other.typeName)
      else
        if storageValueMatches valueType valueValue then
          let entries := getMapEntries frame2.storage map
          checkMapCapacity frame2.contract map entries keyBytes
          let entries' := putStored entries keyBytes valueValue
          pure { frame2 with storage := setMapEntries frame2.storage map entries' }
        else
          .error (.typeMismatch (storageTypeName valueType) valueValue.typeName)
  | .setState state =>
      if frame.contract.states.contains state then
        .ok { frame with state := some state }
      else
        .error (.unknownState state)
  | .emit event data => do
      let (values, frame1) ← evalOperands frame data
      pure { frame1 with events := frame1.events ++ [{ event := event, data := values }] }
  | .revert reason => .error (.reverted reason)
  | .ite condition thenBody elseBody => do
      let (conditionValue, frame1) ← evalOperand frame condition
      match conditionValue with
      | .bool taken =>
          execStatements frame1 (if taken then thenBody else elseBody)
      | other => .error (.typeMismatch "bool" other.typeName)
termination_by sizeOf stmt
decreasing_by
  cases taken <;> simp_all <;> omega

def execStatements (frame : Frame) (statements : List Stmt) : Run Frame :=
  match statements with
  | [] => .ok frame
  | stmt :: rest => do
      let frame1 ← execStmt frame stmt
      execStatements frame1 rest
termination_by sizeOf statements
end

def execSend (frame : Frame) (send : SendMessage) : Run Frame := do
  let (recipient, frame1) ← evalOperand frame send.recipient
  let (asset, amount, frame2) ←
    match send.value with
    | none => pure ((none : Option String), (none : Option Nat), frame1)
    | some transfer => do
        let (amountValue, frame2) ← evalOperand frame1 transfer.amount
        match amountValue with
        | .uint amount => pure (some transfer.asset, some amount, frame2)
        | other => .error (.typeMismatch "uint" other.typeName)
  let (args, frame3) ← evalOperands frame2 send.args
  pure { frame3 with sends := frame3.sends ++
    [{ route := send.route, recipient := recipient, asset := asset, amount := amount,
       args := args }] }

def execSends (frame : Frame) (sends : List SendMessage) : Run Frame :=
  match sends with
  | [] => .ok frame
  | send :: rest => do
      let frame1 ← execSend frame send
      execSends frame1 rest

def authorize (handler : Handler) (caller : Caller) : Run (List String) :=
  match handler.«by» with
  | .anyone => .ok []
  | .role role =>
      if caller.roles.contains role then .ok [role]
      else .error (.unauthorized handler.name)
  | .actor actor =>
      match caller.address, caller.actors.lookup actor with
      | some address, some expected =>
          if address == expected then .ok [] else .error (.unauthorized handler.name)
      | _, _ => .error (.unauthorized handler.name)

/-- Runs the guard, body, sends and linear check against a working copy. Pure. -/
def runHandlerBody (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String) :
    Run (HandlerOutcome × Storage × Option String) :=
  match authorize handler caller with
  | .error e => .error e
  | .ok capabilities =>
      if args.length != handler.params.length then
        .error (.arityMismatch handler.name handler.params.length args.length)
      else
        let frame : Frame := {
          contract := contract
          handler := handler
          caller := caller
          args := args
          capabilities := capabilities
          storage := storage
          state := state
        }
        match execStatements frame handler.body with
        | .error e => .error e
        | .ok frame1 =>
            match execSends frame1 handler.sends with
            | .error e => .error e
            | .ok frame2 =>
                match frame2.linearLive with
                | id :: _ => .error (.linearDropped id)
                | [] =>
                    match handler.nextState with
                    | some next =>
                        if contract.states.contains next then
                          let outcome : HandlerOutcome := {
                            sends := frame2.sends
                            events := frame2.events
                            state := some next
                          }
                          .ok (outcome, frame2.storage, some next)
                        else
                          .error (.unknownState next)
                    | none =>
                        let outcome : HandlerOutcome := {
                          sends := frame2.sends
                          events := frame2.events
                          state := frame2.state
                        }
                        .ok (outcome, frame2.storage, frame2.state)

/-- Runs the handler body against a working copy. Pure: no interpreter is mutated. -/
def runCall (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String) :
    Run (HandlerOutcome × Storage × Option String) :=
  match handler.inState with
  | some expected =>
      if state != some expected then
        .error (.wrongState handler.name expected (state.getD "none"))
      else runHandlerBody contract handler args caller storage state
  | none => runHandlerBody contract handler args caller storage state

/-- State of one interpreter instance: contract, storage and typestate. -/
structure Interpreter where
  contract : CoreContract
  storage : Storage := []
  state : Option String := none
  deriving Repr

def Interpreter.initial (contract : CoreContract) : Interpreter :=
  { contract := contract
    state := contract.initialState <|> contract.states.head? }

def Interpreter.balance (interpreter : Interpreter) (map : String) (key : Value) : Option Nat := do
  let keyBytes ← storageKeyBytes key
  pure (storedAmount (getMapEntries interpreter.storage map) keyBytes)

def Interpreter.storageValue (interpreter : Interpreter) (map : String) (key : Value) :
    Option Value := do
  let keyBytes ← storageKeyBytes key
  let valueType := (mapValueType interpreter.contract map).getD (.uint 128)
  match getStored (getMapEntries interpreter.storage map) keyBytes with
  | some value => pure value
  | none =>
      if isAmountType valueType then pure (.uint 0) else defaultStorageValue valueType

def Interpreter.setState (interpreter : Interpreter) (state : Option String) : Interpreter :=
  { interpreter with state := state }

def Interpreter.setBalance (interpreter : Interpreter) (map : String) (key : Value)
    (amount : Nat) : Run Interpreter := do
  let keyBytes ← keyBytesOrError key
  let entries := getMapEntries interpreter.storage map
  pure { interpreter with
    storage := setMapEntries interpreter.storage map (putStored entries keyBytes (.uint amount)) }

/-- Runs one handler call atomically: on error the interpreter is unchanged. -/
def Interpreter.call (interpreter : Interpreter) (handlerName : String) (args : List Value)
    (caller : Caller) : Run (HandlerOutcome × Interpreter) :=
  match interpreter.contract.handler handlerName with
  | none => .error (.unknownHandler handlerName)
  | some handler =>
      match runCall interpreter.contract handler args caller interpreter.storage interpreter.state with
      | .error e => .error e
      | .ok (outcome, storage, state) =>
          .ok (outcome, { interpreter with storage := storage, state := state })

/-! ## Small checked facts about the semantics -/

theorem maxU128_add_one_overflows : checkedAddU maxU128 1 = .error .overflow := by
  unfold checkedAddU
  have h : ¬ (maxU128 + 1 ≤ maxU128) := by
    unfold maxU128
    decide
  simp [h]

theorem checkedSubU_underflow (a b : Nat) (h : a < b) : checkedSubU a b = .error .underflow := by
  unfold checkedSubU
  have hnot : ¬ b ≤ a := Nat.not_le.mpr h
  simp [hnot]

/-- Signed remainder traps on `i128::MIN % -1`, matching Rust's `checked_rem`. -/
theorem checkedRemI_min_neg_one_overflows :
    checkedRemI minInt128 (-1) = .error .overflow := by
  simp [checkedRemI, minInt128]

/-- Any successful call returns an interpreter whose contract is unchanged. -/
theorem call_keeps_contract (interpreter : Interpreter) (handlerName : String)
    (args : List Value) (caller : Caller) (outcome : HandlerOutcome) (next : Interpreter)
    (h : interpreter.call handlerName args caller = .ok (outcome, next)) :
    next.contract = interpreter.contract := by
  unfold Interpreter.call at h
  split at h
  · cases h
  · split at h
    · cases h
    · cases h
      rfl

end CanvasCore
