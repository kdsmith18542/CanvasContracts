import CanvasCore.Semantics
import CanvasCore.Checker

/-!
# CoreIR examples run by the Lean reference interpreter

The `Token` and `Escrow` contracts from `docs/plan/LANGUAGE_CORE_DESIGN.md`,
written as CoreIR values and executed at compile time by `#guard`. These are
the same scenarios as the Rust reference interpreter tests in
`src/core/interp.rs`.
-/

namespace CanvasCore.Examples

open CanvasCore

def addressParam (name : String) : Param := { name := name, ty := .address none }
def amountParam (name : String) : Param := { name := name, ty := .uint 128 }

def tokenContract : CoreContract := {
  name := "Token"
  assets := [{ name := "Coin", kind := .coin }]
  roles := ["Minter"]
  storage := [{ name := "balances", ty := .map (.address none) (.asset "Coin") none }]
  handlers := [
    { name := "transfer"
      «by» := .anyone
      uses := [.write "balances"]
      params := [addressParam "to", amountParam "amount"]
      body := [
        .bind 0 false .callerAddress,
        .bind 1 true (.storageTake "balances" (.var 0) (.param 1)),
        .putStorage "balances" (.param 0) (.var 1)
      ] },
    { name := "mint"
      «by» := .role "Minter"
      uses := [.write "balances"]
      params := [addressParam "to", amountParam "amount"]
      body := [
        .bind 0 true (.assetMint "Coin" "Minter" (.param 1)),
        .putStorage "balances" (.param 0) (.var 0)
      ] }
  ]
}

def escrowContract : CoreContract := {
  name := "Escrow"
  assets := [{ name := "Native", kind := .coin }]
  roles := ["Arbiter"]
  states := ["Open", "Released", "Refunded"]
  storage := [{ name := "held", ty := .map (.address none) (.asset "Native") none }]
  handlers := [
    { name := "deposit"
      «by» := .actor "buyer"
      uses := [.write "held"]
      inState := some "Open"
      params := [amountParam "amount"]
      body := [
        .bind 0 true (.param 0),
        .putStorage "held" (.lit (.text "escrow")) (.var 0)
      ] },
    { name := "release"
      «by» := .role "Arbiter"
      uses := [.write "held", .send "native", .emit "Released"]
      inState := some "Open"
      nextState := some "Released"
      params := [addressParam "to", amountParam "amount"]
      body := [
        .bind 0 true (.storageTake "held" (.lit (.text "escrow")) (.param 1)),
        .emit "Released" [.lit (.text "escrow")]
      ]
      sends := [
        { route := "native"
          recipient := .param 0
          value := some { asset := "Native", amount := .var 0 } }
      ] }
  ]
}

def minter : Caller := { roles := ["Minter"] }
def alice : Caller := { address := some "alice" }
def stranger : Caller := { address := some "0xstranger" }
def arbiter : Caller := { roles := ["Arbiter"] }
def buyer : Caller := { address := some "0xbuyer", actors := [("buyer", "0xbuyer")] }

/-- Mint 100 to alice, transfer 40 to bob: balances are 60 and 40. -/
def tokenConservation : Bool :=
  match (Interpreter.initial tokenContract).call "mint" [.text "alice", .uint 100] minter with
  | .error _ => false
  | .ok (_, i1) =>
      match i1.call "transfer" [.text "bob", .uint 40] alice with
      | .error _ => false
      | .ok (_, i2) =>
          i2.balance "balances" (.text "alice") == some 60 &&
          i2.balance "balances" (.text "bob") == some 40

/-- A transfer above the balance aborts and leaves no trace on later calls. -/
def insufficientBalanceAborts : Bool :=
  match (Interpreter.initial tokenContract).setBalance "balances" (.text "alice") 25 with
  | .error _ => false
  | .ok seeded =>
      match seeded.call "transfer" [.text "bob", .uint 30] alice with
      | .ok _ => false
      | .error reason =>
          reason == .insufficientBalance "balances" 25 30 &&
          match seeded.call "transfer" [.text "bob", .uint 10] alice with
          | .error _ => false
          | .ok (_, i2) =>
              i2.balance "balances" (.text "alice") == some 15 &&
              i2.balance "balances" (.text "bob") == some 10

/-- Minting without the `Minter` role is refused. -/
def mintRequiresRole : Bool :=
  match (Interpreter.initial tokenContract).call "mint" [.text "mallory", .uint 1000] stranger with
  | .ok _ => false
  | .error reason => reason == .unauthorized "mint"

/-- Escrow: actor guard, arbiter-only release, queued send, state change, release-once. -/
def escrowFlow : Bool :=
  match (Interpreter.initial escrowContract).call "deposit" [.uint 50] stranger with
  | .ok _ => false
  | .error reason =>
      reason == .unauthorized "deposit" &&
      match (Interpreter.initial escrowContract).call "deposit" [.uint 50] buyer with
      | .error _ => false
      | .ok (_, i1) =>
          i1.balance "held" (.text "escrow") == some 50 &&
          match i1.call "release" [.text "seller", .uint 20] stranger with
          | .ok _ => false
          | .error reason2 =>
              reason2 == .unauthorized "release" &&
              match i1.call "release" [.text "seller", .uint 20] arbiter with
              | .error _ => false
              | .ok (outcome, i2) =>
                  outcome.state == some "Released" &&
                  outcome.sends.length == 1 &&
                  outcome.events.length == 1 &&
                  i2.balance "held" (.text "escrow") == some 30 &&
                  match i2.call "release" [.text "seller", .uint 30] arbiter with
                  | .ok _ => false
                  | .error reason3 => reason3 == .wrongState "release" "Open" "Released"

/-- An insufficient escrow release aborts without changing balance or state. -/
def escrowAbortIsAtomic : Bool :=
  match (Interpreter.initial escrowContract).call "deposit" [.uint 5] buyer with
  | .error _ => false
  | .ok (_, i1) =>
      match i1.call "release" [.text "seller", .uint 50] arbiter with
      | .ok _ => false
      | .error reason =>
          reason == .insufficientBalance "held" 5 50 &&
          i1.state == some "Open" &&
          i1.balance "held" (.text "escrow") == some 5

#guard tokenConservation
#guard insufficientBalanceAborts
#guard mintRequiresRole
#guard escrowFlow
#guard escrowAbortIsAtomic

-- Both design-document contracts pass the static CoreIR checker.
#guard (Checker.checkContract tokenContract).isEmpty
#guard (Checker.checkContract escrowContract).isEmpty

end CanvasCore.Examples
