/-!
# CoreIR data model (Lean 4)

Mirrors `src/core/mod.rs` (`canvas.core.v1`). The canonical CBOR encoding and
SHA-256 hash stay in Rust for now; this file is the typed core form that the
Lean reference semantics executes and the future per-build checker inspects.
-/

namespace CanvasCore

inductive AssetKind where
  | coin
  | vault
  deriving Repr, DecidableEq

inductive CoreType where
  | unit
  | bool
  | uint (bits : Nat)
  | int (bits : Nat)
  | decimal (digits : Nat)
  | bytes
  | text
  | address (chain : Option String)
  | asset (name : String)
  | vault (inner : CoreType)
  | cap (role : String)
  | map (key value : CoreType) (maxEntries : Option Nat)
  | boundedVec (element : CoreType) (maxLen : Nat)
  | option (inner : CoreType)
  | result (ok err : CoreType)
  deriving Repr, DecidableEq

structure AssetDecl where
  name : String
  kind : AssetKind
  deriving Repr, DecidableEq

structure StorageField where
  name : String
  ty : CoreType
  deriving Repr, DecidableEq

inductive Effect where
  | read (field : String)
  | write (field : String)
  | send (route : String)
  | emit (event : String)
  | now
  deriving Repr, DecidableEq

inductive CallerSpec where
  | anyone
  | role (name : String)
  | actor (name : String)
  deriving Repr, DecidableEq

structure Param where
  name : String
  ty : CoreType
  deriving Repr, DecidableEq

inductive Literal where
  | unit
  | bool (value : Bool)
  | uint (value : Nat)
  | int (value : Int)
  | text (value : String)
  | bytes (value : List UInt8)
  deriving Repr, DecidableEq

inductive Operand where
  | var (id : Nat)
  | lit (value : Literal)
  | param (index : Nat)
  deriving Repr, DecidableEq

inductive BinaryOp where
  | add
  | sub
  | mul
  | div
  | rem
  deriving Repr, DecidableEq

inductive CompareOp where
  | eq
  | ne
  | lt
  | le
  | gt
  | ge
  deriving Repr, DecidableEq

/-- Operation of `ExprKind.chronoQuery`; matches `ChronoOp` in `src/core/mod.rs`.
Proof checks pin their trusted checkpoint signer (hex) in the op. -/
inductive ChronoOp where
  | verifyProof (signer : String)
  | verifyRange (signer : String)
  | findEvent
  | txBySender
  | txByRecipient
  | stringField (field : String)
  | u64Field (field : String)
  deriving Repr, DecidableEq

/-- Right-hand side of `Stmt.bind`; matches `ExprKind` in `src/core/mod.rs`. -/
inductive ExprKind where
  | const (value : Literal)
  | param (index : Nat)
  | callerAddress
  | contractId
  | blockHeight
  | now
  | payment
  | checkedBinOp (op : BinaryOp) (left right : Operand)
  | compare (op : CompareOp) (left right : Operand)
  | logicalAnd (left right : Operand)
  | logicalOr (left right : Operand)
  | not (operand : Operand)
  | hashSha256 (input : Operand)
  | verifySignature (message signature publicKey : Operand)
  | chronoQuery (op : ChronoOp) (inputs : List Operand)
  | storageGet (map : String) (key : Operand)
  | storageTake (map : String) (key amount : Operand)
  | assetMint (asset cap : String) (amount : Operand)
  | assetMerge (asset : String) (left right : Operand)
  | assetBurn (asset cap : String) (value : Operand)
  /-- Read-only call of `method` on another contract, typed `returns`. -/
  | contractView (contract : Operand) (method : String) (args : List Operand)
      (returns : CoreType)
  deriving Repr, DecidableEq

inductive Stmt where
  | bind (result : Nat) (linear : Bool) (expr : ExprKind)
  | putStorage (map : String) (key value : Operand)
  | setState (state : String)
  | emit (event : String) (data : List Operand)
  | revert (reason : String)
  | ite (condition : Operand) (thenBody elseBody : List Stmt)
  deriving Repr

structure AssetTransfer where
  asset : String
  amount : Operand
  deriving Repr, DecidableEq

structure SendMessage where
  route : String
  recipient : Operand
  value : Option AssetTransfer := none
  args : List Operand := []
  deriving Repr, DecidableEq

structure Handler where
  name : String
  «by» : CallerSpec
  uses : List Effect := []
  inState : Option String := none
  nextState : Option String := none
  params : List Param := []
  body : List Stmt := []
  sends : List SendMessage := []
  deriving Repr

structure CoreContract where
  schema : String := "canvas.core.v1"
  name : String
  assets : List AssetDecl := []
  roles : List String := []
  states : List String := []
  initialState : Option String := none
  storage : List StorageField := []
  handlers : List Handler := []
  deriving Repr

def CoreContract.handler (contract : CoreContract) (name : String) : Option Handler :=
  contract.handlers.find? (fun handler => handler.name == name)

end CanvasCore
