import CanvasCore.Semantics
import CanvasCore.Checker

/-!
# Core rule proofs

Checked facts about the executable CoreIR semantics in `CanvasCore.Semantics`.
The full type-soundness / effect-honesty / checker-soundness development is
still future work; these lemmas prove the access-control and capability core
rules that back `by` guards, `Asset.mint` and `Asset.burn`, checked-amount
bounds/conservation, linear-use consumption and abort behavior, typestate
guards/transitions (`runCall`/`runHandlerBody`), and the fact that message
evaluation (`execSend`/`execSends`) cannot touch storage or typestate.
-/

namespace CanvasCore

open CanvasCore.Checker

/-! ## Access control: capabilities only come from `by role` -/

theorem authorize_anyone_caps (handler : Handler) (caller : Caller)
    (hby : handler.«by» = .anyone) :
    authorize handler caller = .ok [] := by
  unfold authorize
  simp [hby]

theorem authorize_role_caps (handler : Handler) (caller : Caller) (role : String)
    (hby : handler.«by» = .role role) (hr : caller.roles.contains role = true) :
    authorize handler caller = .ok [role] := by
  have hmem : role ∈ caller.roles := by simpa using hr
  unfold authorize
  simp [hby, hmem]

theorem authorize_role_unauthorized (handler : Handler) (caller : Caller) (role : String)
    (hby : handler.«by» = .role role) (hr : caller.roles.contains role = false) :
    authorize handler caller = .error (.unauthorized handler.name) := by
  have hmem : role ∉ caller.roles := by simpa using hr
  unfold authorize
  simp [hby, hmem]

/-- Every capability returned by a successful `authorize` is the handler's
    `by role` name; no other handler shape grants capabilities. -/
theorem authorize_capabilities_sound (handler : Handler) (caller : Caller)
    (caps : List String) (h : authorize handler caller = .ok caps) :
    ∀ cap, cap ∈ caps → handler.«by» = .role cap := by
  intro cap hcap
  unfold authorize at h
  cases hby : handler.«by» with
  | anyone =>
      simp [hby] at h
      cases h
      simp at hcap
  | role role =>
      simp [hby] at h
      split at h
      · cases h
        have hc : cap = role := by simpa using hcap
        rw [hc]
      · cases h
  | actor actor =>
      simp [hby] at h
      split at h
      · split at h
        · cases h; simp at hcap
        · cases h
      · cases h

/-- No capability is ever granted for an `anyone` handler. -/
theorem authorize_anyone_caps_empty (handler : Handler) (caller : Caller)
    (caps : List String) (hby : handler.«by» = .anyone)
    (h : authorize handler caller = .ok caps) : caps = [] := by
  unfold authorize at h
  simp [hby] at h
  exact h

/-- No capability is ever granted for an actor-guarded handler either. -/
theorem authorize_actor_caps_empty (handler : Handler) (caller : Caller) (actor : String)
    (caps : List String) (hby : handler.«by» = .actor actor)
    (h : authorize handler caller = .ok caps) : caps = [] := by
  unfold authorize at h
  simp [hby] at h
  split at h
  · split at h
    · cases h; rfl
    · cases h
  · cases h

theorem evalExpr_assetMint_requires_declared_asset (frame : Frame) (asset cap : String)
    (amount : Operand) (value : Value) (frame' : Frame)
    (h : evalExpr frame (.assetMint asset cap amount) = .ok (value, frame')) :
    frame.contract.assets.any (fun declaration => declaration.name == asset) = true := by
  unfold evalExpr at h
  by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
  · exact hdecl
  · simp [hdecl] at h

theorem evalExpr_assetBurn_requires_declared_asset (frame : Frame) (asset cap : String)
    (valueOperand : Operand) (value : Value) (frame' : Frame)
    (h : evalExpr frame (.assetBurn asset cap valueOperand) = .ok (value, frame')) :
    frame.contract.assets.any (fun declaration => declaration.name == asset) = true := by
  unfold evalExpr at h
  by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
  · exact hdecl
  · simp [hdecl] at h

/-! ## Token capabilities: mint and burn check the granted role -/

theorem evalExpr_assetMint_requires_capability (frame : Frame) (asset cap : String)
    (amount : Operand) (value : Value) (frame' : Frame)
    (h : evalExpr frame (.assetMint asset cap amount) = .ok (value, frame')) :
    frame.capabilities.contains cap = true := by
  unfold evalExpr at h
  by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
  · by_cases hcap : cap ∈ frame.capabilities
    · simpa using hcap
    · simp [hdecl, hcap] at h
  · simp [hdecl] at h

theorem evalExpr_assetBurn_requires_capability (frame : Frame) (asset cap : String)
    (valueOperand : Operand) (value : Value) (frame' : Frame)
    (h : evalExpr frame (.assetBurn asset cap valueOperand) = .ok (value, frame')) :
    frame.capabilities.contains cap = true := by
  unfold evalExpr at h
  by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
  · by_cases hcap : cap ∈ frame.capabilities
    · simpa using hcap
    · simp [hdecl, hcap] at h
  · simp [hdecl] at h

/-- A successful `AssetBurn` always yields `unit`. -/
theorem evalExpr_assetBurn_returns_unit (frame : Frame) (asset cap : String)
    (valueOperand : Operand) (value : Value) (frame' : Frame)
    (h : evalExpr frame (.assetBurn asset cap valueOperand) = .ok (value, frame')) :
    value = .unit := by
  unfold evalExpr at h
  by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
  · by_cases hcap : cap ∈ frame.capabilities
    · simp [hdecl, hcap] at h
      cases hres : evalOperand frame valueOperand with
      | error e => simp [hres, bind, Except.bind] at h
      | ok pair =>
          rcases pair with ⟨v, f⟩
          simp [hres, bind, Except.bind] at h
          cases v with
          | uint _ =>
              simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
              exact h.1.symm
          | unit => simp at h
          | bool _ => simp at h
          | int _ => simp at h
          | text _ => simp at h
          | bytes _ => simp at h
    · simp [hdecl, hcap] at h
  · simp [hdecl] at h

/-! ## Message evaluation cannot write storage or state -/

theorem evalOperand_preserves_world (frame : Frame) (operand : Operand)
    (value : Value) (frame' : Frame)
    (h : evalOperand frame operand = .ok (value, frame')) :
    frame'.contract = frame.contract ∧
    frame'.capabilities = frame.capabilities ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events ∧
    frame'.sends = frame.sends := by
  unfold evalOperand at h
  split at h
  · cases h; simp
  · split at h
    · cases h; simp
    · cases h
  · split at h
    · split at h
      · cases h; simp
      · cases h
    · split at h
      · cases h
      · split at h
        · cases h; simp
        · cases h

theorem evalOperands_preserves_world (frame : Frame) (operands : List Operand)
    (values : List Value) (frame' : Frame)
    (h : evalOperands frame operands = .ok (values, frame')) :
    frame'.contract = frame.contract ∧
    frame'.capabilities = frame.capabilities ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events ∧
    frame'.sends = frame.sends := by
  revert frame values frame'
  induction operands with
  | nil =>
      intro frame values frame' h
      simp [evalOperands] at h
      rcases h with ⟨rfl, rfl⟩
      exact ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩
  | cons operand rest ih =>
      intro frame values frame' h
      simp only [evalOperands, bind, Except.bind] at h
      cases ho : evalOperand frame operand with
      | error e => simp [ho] at h
      | ok pair =>
          rcases pair with ⟨value, frame1⟩
          simp only [ho] at h
          have p1 := evalOperand_preserves_world frame operand value frame1 ho
          cases hrest : evalOperands frame1 rest with
          | error e => simp [hrest] at h
          | ok restPair =>
              rcases restPair with ⟨restValues, frame2⟩
              simp only [hrest] at h
              have p2 := ih frame1 restValues frame2 hrest
              cases h
              simp [p2.1, p1.1, p2.2.1, p1.2.1, p2.2.2.1, p1.2.2.1,
                p2.2.2.2.1, p1.2.2.2.1, p2.2.2.2.2.1, p1.2.2.2.2.1,
                p2.2.2.2.2.2, p1.2.2.2.2.2]

theorem execSend_preserves_world (frame : Frame) (send : SendMessage)
    (frame' : Frame) (h : execSend frame send = .ok frame') :
    frame'.contract = frame.contract ∧
    frame'.capabilities = frame.capabilities ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events := by
  unfold execSend at h
  cases hrecip : evalOperand frame send.recipient with
  | error e => simp [hrecip, bind, Except.bind] at h
  | ok pair =>
      rcases pair with ⟨recipient, frame1⟩
      have p1 := evalOperand_preserves_world frame send.recipient recipient frame1 hrecip
      simp only [hrecip, bind, Except.bind] at h
      cases hsvalue : send.value with
      | none =>
          simp only [hsvalue, pure, Except.pure] at h
          cases hargs : evalOperands frame1 send.args with
          | error e => simp [hargs] at h
          | ok apair =>
              rcases apair with ⟨argsValues, frame2⟩
              simp only [hargs] at h
              have p2 := evalOperands_preserves_world frame1 send.args argsValues frame2 hargs
              cases h
              simp [p2.1, p1.1, p2.2.1, p1.2.1, p2.2.2.1, p1.2.2.1,
                    p2.2.2.2.1, p1.2.2.2.1, p2.2.2.2.2.1, p1.2.2.2.2.1]
      | some transfer =>
          simp only [hsvalue] at h
          cases hval : evalOperand frame1 transfer.amount with
          | error e => simp [hval] at h
          | ok vpair =>
              rcases vpair with ⟨amountValue, frame2⟩
              have p2 := evalOperand_preserves_world frame1 transfer.amount amountValue frame2 hval
              simp only [hval] at h
              cases amountValue with
              | uint amount =>
                  simp only [pure, Except.pure] at h
                  cases hargs : evalOperands frame2 send.args with
                  | error e => simp [hargs] at h
                  | ok apair =>
                      rcases apair with ⟨argsValues, frame3⟩
                      simp only [hargs] at h
                      have p3 := evalOperands_preserves_world frame2 send.args argsValues frame3 hargs
                      cases h
                      simp [p3.1, p2.1, p1.1, p3.2.1, p2.2.1, p1.2.1,
                        p3.2.2.1, p2.2.2.1, p1.2.2.1,
                        p3.2.2.2.1, p2.2.2.2.1, p1.2.2.2.1,
                        p3.2.2.2.2.1, p2.2.2.2.2.1, p1.2.2.2.2.1]
              | unit => simp at h
              | bool _ => simp at h
              | int _ => simp at h
              | text _ => simp at h
              | bytes _ => simp at h

theorem execSends_preserves_world (frame : Frame) (sends : List SendMessage)
    (frame' : Frame) (h : execSends frame sends = .ok frame') :
    frame'.contract = frame.contract ∧
    frame'.capabilities = frame.capabilities ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events := by
  induction sends generalizing frame with
  | nil =>
      simp [execSends] at h
      cases h
      simp
  | cons send rest ih =>
      simp only [execSends] at h
      cases hsend : execSend frame send with
      | error e => simp [hsend, bind, Except.bind] at h
      | ok frame1 =>
          have p1 := execSend_preserves_world frame send frame1 hsend
          have hrest : execSends frame1 rest = .ok frame' := by
            simpa [hsend, bind, Except.bind] using h
          have p2 := ih frame1 hrest
          simp [p2.1, p1.1, p2.2.1, p1.2.1, p2.2.2.1, p1.2.2.1,
                p2.2.2.2.1, p1.2.2.2.1, p2.2.2.2.2, p1.2.2.2.2]

/-! ## Checked amounts: bounds and conservation -/

theorem checkedAddU_le_max (a b r : Nat) (h : checkedAddU a b = .ok r) : r ≤ maxU128 := by
  unfold checkedAddU at h
  by_cases hle : a + b ≤ maxU128
  · simp [hle] at h
    cases h
    exact hle
  · simp [hle] at h

theorem checkedAddU_ge_left (a b r : Nat) (h : checkedAddU a b = .ok r) : a ≤ r := by
  unfold checkedAddU at h
  by_cases hle : a + b ≤ maxU128
  · simp [hle] at h
    cases h
    omega
  · simp [hle] at h

theorem checkedAddU_ge_right (a b r : Nat) (h : checkedAddU a b = .ok r) : b ≤ r := by
  unfold checkedAddU at h
  by_cases hle : a + b ≤ maxU128
  · simp [hle] at h
    cases h
    omega
  · simp [hle] at h

theorem checkedSubU_conserves (a b r : Nat) (h : checkedSubU a b = .ok r) :
    b ≤ a ∧ a = r + b := by
  unfold checkedSubU at h
  by_cases hba : b ≤ a
  · simp [hba] at h
    cases h
    exact ⟨hba, by omega⟩
  · simp [hba] at h

theorem checkedSubU_le_left (a b r : Nat) (h : checkedSubU a b = .ok r) : r ≤ a := by
  have := (checkedSubU_conserves a b r h).2
  omega

theorem checkedMulU_le_max (a b r : Nat) (h : checkedMulU a b = .ok r) : r ≤ maxU128 := by
  unfold checkedMulU at h
  by_cases hle : a * b ≤ maxU128
  · simp [hle] at h
    cases h
    exact hle
  · simp [hle] at h

/-- A successful mint returns exactly the amount operand it was given. -/
theorem evalExpr_assetMint_result (frame : Frame) (asset cap : String) (amount : Operand)
    (value : Value) (frame' : Frame)
    (hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true)
    (hcap : frame.capabilities.contains cap = true)
    (h : evalExpr frame (.assetMint asset cap amount) = .ok (value, frame')) :
    ∃ n frame1, evalOperand frame amount = .ok (.uint n, frame1) ∧
      value = .uint n ∧ frame' = { frame1 with minted := frame1.minted ++ [(asset, n)] } := by
  have hcapMem : cap ∈ frame.capabilities := List.contains_iff_mem.mp hcap
  unfold evalExpr at h
  simp [hdecl, hcapMem] at h
  cases hval : evalOperand frame amount with
  | error e => simp [hval, bind, Except.bind] at h
  | ok pair =>
      rcases pair with ⟨amountValue, frame1⟩
      simp [hval, bind, Except.bind] at h
      cases amountValue with
      | uint n =>
          simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
          exact ⟨n, frame1, rfl, h.1.symm, h.2.symm⟩
      | unit => simp at h
      | bool _ => simp at h
      | int _ => simp at h
      | text _ => simp at h
      | bytes _ => simp at h

/-- A successful merge returns the checked sum of its two uint operands. -/
theorem evalExpr_assetMerge_result (frame : Frame) (asset : String) (left right : Operand)
    (value : Value) (frame' : Frame)
    (hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true)
    (h : evalExpr frame (.assetMerge asset left right) = .ok (value, frame')) :
    ∃ a b lv rv frame1 frame2 sum, evalOperand frame left = .ok (lv, frame1) ∧
      lv = .uint a ∧ evalOperand frame1 right = .ok (rv, frame2) ∧
      rv = .uint b ∧ checkedAddU a b = .ok sum ∧ value = .uint sum ∧ frame' = frame2 := by
  unfold evalExpr at h
  simp [hdecl] at h
  cases hl : evalOperand frame left with
  | error e => simp [hl, bind, Except.bind] at h
  | ok lpair =>
      rcases lpair with ⟨lv, frame1⟩
      simp [hl, bind, Except.bind] at h
      cases hr : evalOperand frame1 right with
      | error e => simp [hr] at h
      | ok rpair =>
          rcases rpair with ⟨rv, frame2⟩
          simp [hr] at h
          cases lv with
          | uint a =>
              cases rv with
              | uint b =>
                  dsimp only at h
                  cases hsum : checkedAddU a b with
                  | error e => simp [hsum] at h
                  | ok sum =>
                      simp [hsum] at h
                      change Except.ok (Value.uint sum, frame2) = Except.ok (value, frame') at h
                      simp only [Except.ok.injEq, Prod.mk.injEq] at h
                      exact ⟨a, b, .uint a, .uint b, frame1, frame2, sum,
                        rfl, rfl, hr, rfl, hsum, h.1.symm, h.2.symm⟩
              | unit => simp at h
              | bool _ => simp at h
              | int _ => simp at h
              | text _ => simp at h
              | bytes _ => simp at h
          | unit => simp at h
          | bool _ => simp at h
          | int _ => simp at h
          | text _ => simp at h
          | bytes _ => simp at h

/-! ## Linear values: consumption happens exactly once -/

theorem evalOperand_var_linear_consumes_once (frame : Frame) (id : Nat) (value : Value)
    (frame' : Frame) (hlive : id ∈ frame.linearLive)
    (h : evalOperand frame (.var id) = .ok (value, frame')) :
    frame'.linearLive = frame.linearLive.filter (fun x => x != id) ∧
    frame'.linearConsumed = id :: frame.linearConsumed ∧
    id ∉ frame'.linearLive := by
  unfold evalOperand at h
  simp [hlive] at h
  cases hlookup : lookupEnv frame.env id with
  | none => simp [hlookup] at h
  | some envValue =>
      rw [hlookup] at h
      simp only [Except.ok.injEq, Prod.mk.injEq] at h
      rcases h with ⟨_, rfl⟩
      refine ⟨rfl, rfl, ?_⟩
      simp [List.mem_filter]

theorem evalOperand_var_consumed_aborts (frame : Frame) (id : Nat)
    (hnotlive : id ∉ frame.linearLive)
    (hcons : id ∈ frame.linearConsumed) :
    evalOperand frame (.var id) = .error (.linearUsedTwice id) := by
  unfold evalOperand
  simp [hnotlive, hcons]

theorem evalOperand_var_not_consumed_missing (frame : Frame) (id : Nat)
    (hnotlive : id ∉ frame.linearLive)
    (hnotcons : id ∉ frame.linearConsumed)
    (hmissing : lookupEnv frame.env id = none) :
    evalOperand frame (.var id) = .error (.missingValue id) := by
  unfold evalOperand
  simp [hnotlive, hnotcons, hmissing]

theorem evalOperand_lit_preserves_linear (frame : Frame) (literal : Literal)
    (value : Value) (frame' : Frame)
    (h : evalOperand frame (.lit literal) = .ok (value, frame')) :
    value = literalValue literal ∧ frame' = frame := by
  unfold evalOperand at h
  cases h
  exact ⟨rfl, rfl⟩

/-! ## Typestate, arity and linear-drop enforcement in `runCall` -/

theorem runCall_wrong_state (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String) (expected : String)
    (hby : handler.inState = some expected) (hne : state ≠ some expected) :
    runCall contract handler args caller storage state =
      .error (.wrongState handler.name expected (state.getD "none")) := by
  unfold runCall
  have hbne : (state != some expected) = true := by
    simpa using hne
  simp [hby, hbne]

theorem runCall_ok_in_state (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String) (expected : String)
    (outcome : HandlerOutcome) (storage' : Storage) (state' : Option String)
    (hby : handler.inState = some expected)
    (h : runCall contract handler args caller storage state = .ok (outcome, storage', state')) :
    state = some expected := by
  unfold runCall at h
  rw [hby] at h
  by_cases heq : state = some expected
  · exact heq
  · have hbne : (state != some expected) = true := by simpa using heq
    simp [hbne] at h

theorem runCall_in_state_matches (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String) (expected : String)
    (hby : handler.inState = some expected) (hstate : state = some expected) :
    runCall contract handler args caller storage state =
      runHandlerBody contract handler args caller storage state := by
  unfold runCall
  have hbne : (state != some expected) = false := by simp [hstate]
  simp [hby, hbne]

theorem runHandlerBody_unauthorized (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (e : AbortReason) (hauth : authorize handler caller = .error e) :
    runHandlerBody contract handler args caller storage state = .error e := by
  unfold runHandlerBody
  simp [hauth]

theorem runHandlerBody_arity_mismatch (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (caps : List String) (hauth : authorize handler caller = .ok caps)
    (harity : args.length ≠ handler.params.length) :
    runHandlerBody contract handler args caller storage state =
      .error (.arityMismatch handler.name handler.params.length args.length) := by
  unfold runHandlerBody
  have hne : (args.length != handler.params.length) = true := by
    simpa using harity
  simp [hauth, hne]

theorem runHandlerBody_linear_dropped_of_body (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (caps : List String) (frame1 frame2 : Frame) (id : Nat) (rest : List Nat)
    (hauth : authorize handler caller = .ok caps)
    (harity : args.length = handler.params.length)
    (hbody : execStatements
      { contract := contract, handler := handler, caller := caller, args := args,
        capabilities := caps, storage := storage, state := state } handler.body = .ok frame1)
    (hsends : execSends frame1 handler.sends = .ok frame2)
    (hlive : frame2.linearLive = id :: rest) :
    runHandlerBody contract handler args caller storage state =
      .error (.linearDropped id) := by
  unfold runHandlerBody
  simp [hauth, harity, hbody, hsends, hlive]

theorem runHandlerBody_ok_next_state (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (outcome : HandlerOutcome) (storage' : Storage) (state' : Option String)
    (next : String) (hnext : handler.nextState = some next)
    (hmem : next ∈ contract.states)
    (h : runHandlerBody contract handler args caller storage state =
      .ok (outcome, storage', state')) :
    state' = some next ∧ outcome.state = some next := by
  unfold runHandlerBody at h
  cases hauth : authorize handler caller with
  | error e => simp [hauth] at h
  | ok caps =>
      simp only [hauth] at h
      split at h
      · cases h
      · cases hbody : execStatements
            { contract := contract, handler := handler, caller := caller, args := args,
              capabilities := caps, storage := storage, state := state } handler.body with
        | error e => simp [hbody] at h
        | ok frame1 =>
            simp only [hbody] at h
            cases hsends : execSends frame1 handler.sends with
            | error e => simp [hsends] at h
            | ok frame2 =>
                simp only [hsends] at h
                split at h
                · cases h
                · simp only [hnext] at h
                  simp [hmem] at h
                  rcases h with ⟨h1, h2, h3⟩
                  subst outcome
                  subst storage'
                  subst state'
                  exact ⟨rfl, rfl⟩

theorem runHandlerBody_ok_no_next_state (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (outcome : HandlerOutcome) (storage' : Storage) (state' : Option String)
    (hnext : handler.nextState = none)
    (h : runHandlerBody contract handler args caller storage state =
      .ok (outcome, storage', state')) :
    outcome.state = state' := by
  unfold runHandlerBody at h
  cases hauth : authorize handler caller with
  | error e => simp [hauth] at h
  | ok caps =>
      simp only [hauth] at h
      split at h
      · cases h
      · cases hbody : execStatements
            { contract := contract, handler := handler, caller := caller, args := args,
              capabilities := caps, storage := storage, state := state } handler.body with
        | error e => simp [hbody] at h
        | ok frame1 =>
            simp only [hbody] at h
            cases hsends : execSends frame1 handler.sends with
            | error e => simp [hsends] at h
            | ok frame2 =>
                simp only [hsends] at h
                split at h
                · cases h
                · simp only [hnext] at h
                  cases h
                  rfl

theorem runHandlerBody_ok_unknown_next_state (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (outcome : HandlerOutcome) (storage' : Storage) (state' : Option String)
    (next : String) (hnext : handler.nextState = some next)
    (hnotmem : next ∉ contract.states)
    (h : runHandlerBody contract handler args caller storage state =
      .ok (outcome, storage', state')) : False := by
  unfold runHandlerBody at h
  cases hauth : authorize handler caller with
  | error e => simp [hauth] at h
  | ok caps =>
      simp only [hauth] at h
      split at h
      · cases h
      · cases hbody : execStatements
            { contract := contract, handler := handler, caller := caller, args := args,
              capabilities := caps, storage := storage, state := state } handler.body with
        | error e => simp [hbody] at h
        | ok frame1 =>
            simp only [hbody] at h
            cases hsends : execSends frame1 handler.sends with
            | error e => simp [hsends] at h
            | ok frame2 =>
                simp only [hsends] at h
                split at h
                · cases h
                · simp only [hnext] at h
                  simp [hnotmem] at h

theorem runCall_ok_next_state (contract : CoreContract) (handler : Handler) (args : List Value)
    (caller : Caller) (storage : Storage) (state : Option String)
    (outcome : HandlerOutcome) (storage' : Storage) (state' : Option String)
    (expected next : String) (hby : handler.inState = some expected)
    (hnext : handler.nextState = some next) (hmem : next ∈ contract.states)
    (h : runCall contract handler args caller storage state = .ok (outcome, storage', state')) :
    state = some expected ∧ state' = some next ∧ outcome.state = some next := by
  have hstate := runCall_ok_in_state contract handler args caller storage state expected
    outcome storage' state' hby h
  have hmatch := runCall_in_state_matches contract handler args caller storage state expected
    hby hstate
  rw [hmatch] at h
  have hnextRes := runHandlerBody_ok_next_state contract handler args caller storage state
    outcome storage' state' next hnext hmem h
  exact ⟨hstate, hnextRes.1, hnextRes.2⟩

theorem Interpreter_call_unknown_handler (interpreter : Interpreter) (handlerName : String)
    (args : List Value) (caller : Caller)
    (hnotfound : interpreter.contract.handler handlerName = none) :
    interpreter.call handlerName args caller = .error (.unknownHandler handlerName) := by
  unfold Interpreter.call
  simp [hnotfound]

/-! ## Messages after commit: sends only append, never mutate state -/

theorem execSend_appends_sends (frame : Frame) (send : SendMessage) (frame' : Frame)
    (h : execSend frame send = .ok frame') :
    ∃ extra, frame'.sends = frame.sends ++ extra := by
  unfold execSend at h
  cases hrec : evalOperand frame send.recipient with
  | error e => simp [hrec, bind, Except.bind] at h
  | ok pair =>
      rcases pair with ⟨recipient, frame1⟩
      simp only [hrec, bind, Except.bind] at h
      have p1 := evalOperand_preserves_world frame send.recipient recipient frame1 hrec
      cases hsvalue : send.value with
      | none =>
          simp only [hsvalue, pure, Except.pure] at h
          cases hargs : evalOperands frame1 send.args with
          | error e => simp [hargs] at h
          | ok apair =>
              rcases apair with ⟨argsValues, frame2⟩
              simp only [hargs] at h
              have p2 := evalOperands_preserves_world frame1 send.args argsValues frame2 hargs
              cases h
              exact ⟨[{ route := send.route, recipient := recipient, asset := none,
                        amount := none, args := argsValues }],
                by simp [p2.2.2.2.2.2, p1.2.2.2.2.2]⟩
      | some transfer =>
          simp only [hsvalue] at h
          cases hamount : evalOperand frame1 transfer.amount with
          | error e => simp [hamount] at h
          | ok apair =>
              rcases apair with ⟨amountValue, frame2⟩
              simp only [hamount] at h
              cases amountValue with
              | uint amount =>
                  simp only [pure, Except.pure] at h
                  cases hargs : evalOperands frame2 send.args with
                  | error e => simp [hargs] at h
                  | ok apair2 =>
                      rcases apair2 with ⟨argsValues, frame3⟩
                      simp only [hargs] at h
                      have p2 := evalOperand_preserves_world frame1 transfer.amount
                        (.uint amount) frame2 hamount
                      have p3 := evalOperands_preserves_world frame2 send.args argsValues frame3 hargs
                      cases h
                      refine ⟨[{ route := send.route, recipient := recipient,
                                 asset := some transfer.asset, amount := some amount,
                                 args := argsValues }], ?_⟩
                      simp [p3.2.2.2.2.2, p2.2.2.2.2.2, p1.2.2.2.2.2]
              | unit => simp at h
              | bool _ => simp at h
              | int _ => simp at h
              | text _ => simp at h
              | bytes _ => simp at h

theorem execSends_appends_sends (frame : Frame) (sends : List SendMessage) (frame' : Frame)
    (h : execSends frame sends = .ok frame') :
    ∃ extra, frame'.sends = frame.sends ++ extra := by
  induction sends generalizing frame with
  | nil =>
      simp [execSends] at h
      cases h
      exact ⟨[], by simp⟩
  | cons send rest ih =>
      simp only [execSends] at h
      cases hsend : execSend frame send with
      | error e => simp [hsend, bind, Except.bind] at h
      | ok frame1 =>
          have hrest : execSends frame1 rest = .ok frame' := by
            simpa [hsend, bind, Except.bind] using h
          have p1 := execSend_appends_sends frame send frame1 hsend
          have p2 := ih frame1 hrest
          rcases p1 with ⟨extra1, h1⟩
          rcases p2 with ⟨extra2, h2⟩
          exact ⟨extra1 ++ extra2, by simp [h2, h1, List.append_assoc]⟩

/-- Sends run after the body's state change: on success, returned storage,
events and state are the post-body values, sends only append to the queue, and
the send phase leaves storage/state/events untouched. -/
theorem runHandlerBody_messages_after_commit (contract : CoreContract) (handler : Handler)
    (args : List Value) (caller : Caller) (storage : Storage) (state : Option String)
    (caps : List String) (frame1 frame2 : Frame) (outcome : HandlerOutcome)
    (storage' : Storage) (state' : Option String)
    (hauth : authorize handler caller = .ok caps)
    (harity : args.length = handler.params.length)
    (hbody : execStatements
      { contract := contract, handler := handler, caller := caller, args := args,
        capabilities := caps, storage := storage, state := state } handler.body = .ok frame1)
    (hsends : execSends frame1 handler.sends = .ok frame2)
    (hlive : frame2.linearLive = [])
    (hnext : handler.nextState = none)
    (hout : runHandlerBody contract handler args caller storage state =
      .ok (outcome, storage', state')) :
    storage' = frame1.storage ∧
    state' = frame1.state ∧
    outcome.state = frame1.state ∧
    outcome.events = frame1.events ∧
    outcome.sends = frame2.sends ∧
    frame2.storage = frame1.storage ∧
    frame2.events = frame1.events ∧
    ∃ extra, frame2.sends = frame1.sends ++ extra := by
  have p := execSends_preserves_world frame1 handler.sends frame2 hsends
  have hsent := execSends_appends_sends frame1 handler.sends frame2 hsends
  unfold runHandlerBody at hout
  have harity' : (args.length != handler.params.length) = false := by simp [harity]
  simp [hauth, harity', hbody, hsends, hlive, hnext] at hout
  rcases hout with ⟨h1, h2, h3⟩
  subst outcome
  subst storage'
  subst state'
  exact ⟨p.2.2.1, p.2.2.2.1, p.2.2.2.1, p.2.2.2.2,
    rfl, p.2.2.1, p.2.2.2.2, hsent⟩

/-! ## Checker effect/linear rules preserve existing violations and flag violations -/

theorem useOperand_preserves_violations (state : HandlerCheck) (operand : Operand)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (useOperand state operand).violations := by
  cases operand with
  | lit literal => exact hv
  | param index =>
      by_cases hlt : index < state.handler.params.length
      · simp [useOperand, hlt, hv]
      · simp only [useOperand, hlt, ite_false]
        simp [addViolation]
        exact Or.inr hv
  | var id =>
      cases hfind : state.bound.find? (fun entry => entry.1 == id) with
      | none =>
          simp only [useOperand, hfind]
          simp [addViolation]
          exact Or.inr hv
      | some entry =>
          rcases entry with ⟨bid, linear⟩
          cases linear with
          | false => simpa [useOperand, hfind] using hv
          | true =>
              by_cases hlive : id ∈ state.linearLive
              · simp [useOperand, hfind, hlive, hv]
              · by_cases hcons : id ∈ state.linearConsumed
                · simp [useOperand, hfind, hlive, hcons, addViolation, hv]
                · simp [useOperand, hfind, hlive, hcons, addViolation, hv]

theorem useOperand_linear_reuse_violation (state : HandlerCheck) (id bid : Nat)
    (hfind : state.bound.find? (fun entry => entry.1 == id) = some (bid, true))
    (hnotlive : id ∉ state.linearLive) (hcons : id ∈ state.linearConsumed) :
    Violation.linearUsedTwice state.handler.name id ∈
      (useOperand state (.var id)).violations := by
  simp [useOperand, hfind, hnotlive, hcons, addViolation]

theorem checkStorageRead_undeclared_map (state : HandlerCheck) (map : String) (operand : Operand)
    (hdecl : isDeclaredMap state.contract map = false) :
    Violation.undeclaredStorageMap state.handler.name map ∈
      (checkStorageRead state map operand).violations := by
  unfold checkStorageRead
  simp only [hdecl, Bool.not_false, ite_true]
  apply useOperand_preserves_violations
  simp [addViolation]

theorem checkStorageRead_missing_read_effect (state : HandlerCheck) (map : String)
    (operand : Operand) (hdecl : isDeclaredMap state.contract map = true)
    (huse : usesReadOrWrite state.handler map = false) :
    Violation.missingEffect state.handler.name s!"read({map})" ∈
      (checkStorageRead state map operand).violations := by
  unfold checkStorageRead
  simp only [hdecl, Bool.not_true, huse, Bool.not_false, ite_true]
  apply useOperand_preserves_violations
  simp [addViolation]

theorem checkExpr_now_missing_effect (state : HandlerCheck)
    (hnow : usesNow state.handler = false) :
    Violation.missingEffect state.handler.name "now" ∈ (checkExpr state .now).violations := by
  unfold checkExpr
  simp only [hnow]
  simp [addViolation]

set_option linter.unusedSimpArgs false

/-! ## Honest effects: expression evaluation preserves state/sends/events/capabilities -/

/-- Frame fields that expression evaluation must never change: contract,
capabilities, typestate, queued sends and emitted events. -/
def PreservesWorld (frame frame' : Frame) : Prop :=
  frame'.contract = frame.contract ∧
  frame'.capabilities = frame.capabilities ∧
  frame'.state = frame.state ∧
  frame'.sends = frame.sends ∧
  frame'.events = frame.events

theorem PreservesWorld.refl (frame : Frame) : PreservesWorld frame frame :=
  ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem PreservesWorld.trans {a b c : Frame}
    (hab : PreservesWorld a b) (hbc : PreservesWorld b c) : PreservesWorld a c :=
  ⟨hbc.1.trans hab.1, hbc.2.1.trans hab.2.1, hbc.2.2.1.trans hab.2.2.1,
    hbc.2.2.2.1.trans hab.2.2.2.1, hbc.2.2.2.2.trans hab.2.2.2.2⟩

theorem evalOperand_preserves_world_fields (frame : Frame) (operand : Operand)
    (value : Value) (frame' : Frame) (h : evalOperand frame operand = .ok (value, frame')) :
    PreservesWorld frame frame' := by
  have p := evalOperand_preserves_world frame operand value frame' h
  exact ⟨p.1, p.2.1, p.2.2.2.1, p.2.2.2.2.2, p.2.2.2.2.1⟩

theorem evalOperands_preserves_world_fields (frame : Frame) (operands : List Operand)
    (values : List Value) (frame' : Frame)
    (h : evalOperands frame operands = .ok (values, frame')) :
    PreservesWorld frame frame' := by
  induction operands generalizing frame values frame' with
  | nil =>
      simp [evalOperands] at h
      rcases h with ⟨_, hf⟩
      rw [← hf]
      exact PreservesWorld.refl frame
  | cons op rest ih =>
      simp only [evalOperands, bind, Except.bind] at h
      cases ho : evalOperand frame op with
      | error e => simp [ho] at h
      | ok pair =>
          rcases pair with ⟨v, f1⟩
          simp only [ho] at h
          cases hr : evalOperands f1 rest with
          | error e => simp [hr] at h
          | ok rpair =>
              rcases rpair with ⟨vs, f2⟩
              simp only [hr, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
              rcases h with ⟨_, hf⟩
              rw [← hf]
              exact (evalOperand_preserves_world_fields frame op v f1 ho).trans (ih f1 vs f2 hr)

/-- Evaluating any CoreIR expression cannot change the contract, capabilities,
typestate, queued sends or emitted events (only storage can change, via
`StorageTake`, and only linear-value bookkeeping changes during operand reads). -/
theorem evalExpr_preserves_world_fields (frame : Frame) (expr : ExprKind)
    (value : Value) (frame' : Frame) (h : evalExpr frame expr = .ok (value, frame')) :
    PreservesWorld frame frame' := by
  cases expr with
  | const _ =>
      unfold evalExpr at h; cases h; exact PreservesWorld.refl frame
  | param index =>
      unfold evalExpr at h
      cases harg : frame.args[index]? with
      | none => simp [harg, bind, Except.bind] at h
      | some arg =>
          simp [harg, bind, Except.bind] at h
          rcases h with ⟨_, hf⟩
          rw [← hf]; exact PreservesWorld.refl frame
  | callerAddress =>
      unfold evalExpr at h
      cases hc : frame.caller.address with
      | none => simp [hc, bind, Except.bind] at h
      | some address =>
          simp [hc, bind, Except.bind] at h; rcases h with ⟨_, hf⟩; rw [← hf]; exact PreservesWorld.refl frame
  | contractId =>
      unfold evalExpr at h
      cases hc : frame.caller.contract_id with
      | none => simp [hc, bind, Except.bind] at h
      | some id =>
          simp [hc, bind, Except.bind] at h; rcases h with ⟨_, hf⟩; rw [← hf]; exact PreservesWorld.refl frame
  | blockHeight =>
      unfold evalExpr at h
      cases hc : frame.caller.block_height with
      | none => simp [hc, bind, Except.bind] at h
      | some height =>
          simp [hc, bind, Except.bind] at h; rcases h with ⟨_, hf⟩; rw [← hf]; exact PreservesWorld.refl frame
  | now =>
      unfold evalExpr at h
      cases hc : frame.caller.block_timestamp with
      | none => simp [hc, bind, Except.bind] at h
      | some timestamp =>
          simp [hc, bind, Except.bind] at h; rcases h with ⟨_, hf⟩; rw [← hf]; exact PreservesWorld.refl frame
  | payment =>
      unfold evalExpr at h
      cases hc : frame.caller.payment with
      | none => simp [hc, bind, Except.bind] at h
      | some amount =>
          simp [hc, bind, Except.bind] at h; rcases h with ⟨_, hf⟩; rw [← hf]; exact PreservesWorld.refl frame
  | checkedBinOp op left right =>
      unfold evalExpr at h
      cases hl : evalOperand frame left with
      | error e => simp [hl, bind, Except.bind] at h
      | ok lpair =>
          rcases lpair with ⟨lv, f1⟩
          simp only [hl, bind, Except.bind] at h
          cases hr : evalOperand f1 right with
          | error e => simp [hr, bind, Except.bind] at h
          | ok rpair =>
              rcases rpair with ⟨rv, f2⟩
              simp only [hr, bind, Except.bind] at h
              cases hb : evalBinOp op lv rv with
              | error e => simp [hb, bind, Except.bind] at h
              | ok res =>
                  simp only [hb, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                  rcases h with ⟨_, rfl⟩
                  exact (evalOperand_preserves_world_fields frame left lv f1 hl).trans
                    (evalOperand_preserves_world_fields f1 right rv f2 hr)
  | compare op left right =>
      unfold evalExpr at h
      cases hl : evalOperand frame left with
      | error e => simp [hl, bind, Except.bind] at h
      | ok lpair =>
          rcases lpair with ⟨lv, f1⟩
          simp only [hl, bind, Except.bind] at h
          cases hr : evalOperand f1 right with
          | error e => simp [hr, bind, Except.bind] at h
          | ok rpair =>
              rcases rpair with ⟨rv, f2⟩
              simp only [hr, bind, Except.bind] at h
              cases hc : evalCompare op lv rv with
              | error e => simp [hc, bind, Except.bind] at h
              | ok res =>
                  simp only [hc, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                  rcases h with ⟨_, rfl⟩
                  exact (evalOperand_preserves_world_fields frame left lv f1 hl).trans
                    (evalOperand_preserves_world_fields f1 right rv f2 hr)
  | logicalAnd left right =>
      unfold evalExpr at h
      cases hl : evalOperand frame left with
      | error e => simp [hl, bind, Except.bind] at h
      | ok lpair =>
          rcases lpair with ⟨lv, f1⟩
          simp only [hl, bind, Except.bind] at h
          cases hr : evalOperand f1 right with
          | error e => simp [hr, bind, Except.bind] at h
          | ok rpair =>
              rcases rpair with ⟨rv, f2⟩
              simp only [hr, bind, Except.bind] at h
              cases lv <;> cases rv <;>
                simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
              rcases h with ⟨_, rfl⟩
              exact (evalOperand_preserves_world_fields frame left _ f1 hl).trans
                (evalOperand_preserves_world_fields f1 right _ f2 hr)
  | logicalOr left right =>
      unfold evalExpr at h
      cases hl : evalOperand frame left with
      | error e => simp [hl, bind, Except.bind] at h
      | ok lpair =>
          rcases lpair with ⟨lv, f1⟩
          simp only [hl, bind, Except.bind] at h
          cases hr : evalOperand f1 right with
          | error e => simp [hr, bind, Except.bind] at h
          | ok rpair =>
              rcases rpair with ⟨rv, f2⟩
              simp only [hr, bind, Except.bind] at h
              cases lv <;> cases rv <;>
                simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
              rcases h with ⟨_, rfl⟩
              exact (evalOperand_preserves_world_fields frame left _ f1 hl).trans
                (evalOperand_preserves_world_fields f1 right _ f2 hr)
  | not operand =>
      unfold evalExpr at h
      cases ho : evalOperand frame operand with
      | error e => simp [ho, bind, Except.bind] at h
      | ok opair =>
          rcases opair with ⟨v1, f1⟩
          simp only [ho, bind, Except.bind] at h
          cases v1 <;> simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
          rcases h with ⟨_, rfl⟩
          exact evalOperand_preserves_world_fields frame operand _ f1 ho
  | hashSha256 input =>
      unfold evalExpr at h
      cases hi : evalOperand frame input with
      | error e => simp [hi, bind, Except.bind] at h
      | ok ipair =>
          rcases ipair with ⟨v1, f1⟩
          simp only [hi, bind, Except.bind] at h
          cases v1 <;> simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
          all_goals rcases h with ⟨_, rfl⟩
          all_goals exact evalOperand_preserves_world_fields frame input _ f1 hi
  | verifySignature message signature publicKey =>
      unfold evalExpr at h
      cases hm : evalOperand frame message with
      | error e => simp [hm, bind, Except.bind] at h
      | ok mpair =>
          rcases mpair with ⟨mv, f1⟩
          simp only [hm, bind, Except.bind] at h
          cases mv with
          | bytes raw =>
              simp only [pure, Except.pure] at h
              cases hs : evalOperand f1 signature with
              | error e => simp [hs, bind, Except.bind] at h
              | ok spair =>
                  rcases spair with ⟨sv, f2⟩
                  simp only [hs, bind, Except.bind] at h
                  cases sv with
                  | bytes raw2 =>
                      simp only [pure, Except.pure] at h
                      cases hp : evalOperand f2 publicKey with
                      | error e => simp [hp, bind, Except.bind] at h
                      | ok ppair =>
                          rcases ppair with ⟨pv, f3⟩
                          simp only [hp, bind, Except.bind] at h
                          cases pv with
                          | bytes raw3 =>
                              simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                              rcases h with ⟨_, rfl⟩
                              exact ((evalOperand_preserves_world_fields frame message _ f1 hm).trans
                                (evalOperand_preserves_world_fields f1 signature _ f2 hs)).trans
                                (evalOperand_preserves_world_fields f2 publicKey _ f3 hp)
                          | unit => simp at h
                          | bool _ => simp at h
                          | uint _ => simp at h
                          | int _ => simp at h
                          | text _ => simp at h
                  | unit => simp at h
                  | bool _ => simp at h
                  | uint _ => simp at h
                  | int _ => simp at h
                  | text _ => simp at h
          | text text =>
              simp only [pure, Except.pure] at h
              cases hs : evalOperand f1 signature with
              | error e => simp [hs, bind, Except.bind] at h
              | ok spair =>
                  rcases spair with ⟨sv, f2⟩
                  simp only [hs, bind, Except.bind] at h
                  cases sv with
                  | bytes raw2 =>
                      simp only [pure, Except.pure] at h
                      cases hp : evalOperand f2 publicKey with
                      | error e => simp [hp, bind, Except.bind] at h
                      | ok ppair =>
                          rcases ppair with ⟨pv, f3⟩
                          simp only [hp, bind, Except.bind] at h
                          cases pv with
                          | bytes raw3 =>
                              simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                              rcases h with ⟨_, rfl⟩
                              exact ((evalOperand_preserves_world_fields frame message _ f1 hm).trans
                                (evalOperand_preserves_world_fields f1 signature _ f2 hs)).trans
                                (evalOperand_preserves_world_fields f2 publicKey _ f3 hp)
                          | unit => simp at h
                          | bool _ => simp at h
                          | uint _ => simp at h
                          | int _ => simp at h
                          | text _ => simp at h
                  | unit => simp at h
                  | bool _ => simp at h
                  | uint _ => simp at h
                  | int _ => simp at h
                  | text _ => simp at h
          | unit => simp at h
          | bool _ => simp at h
          | uint _ => simp at h
          | int _ => simp at h
  | storageGet map key =>
      cases hmap : ensureMap frame.contract map with
      | error e => simp [evalExpr, hmap, bind, Except.bind] at h
      | ok _ =>
          simp only [evalExpr, hmap, bind, Except.bind] at h
          cases hk : evalOperand frame key with
          | error e => simp [hk, bind, Except.bind] at h
          | ok kpair =>
              rcases kpair with ⟨kv, f1⟩
              simp only [hk, bind, Except.bind] at h
              cases hkb : keyBytesOrError kv with
              | error e => simp [hkb, bind, Except.bind] at h
              | ok keyBytes =>
                  simp only [hkb, bind, Except.bind] at h
                  split at h
                  · simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                    rcases h with ⟨_, rfl⟩
                    exact evalOperand_preserves_world_fields frame key kv f1 hk
                  · split at h
                    · simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                      rcases h with ⟨_, rfl⟩
                      exact evalOperand_preserves_world_fields frame key kv f1 hk
                    · split at h
                      · simp [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind, Except.bind] at h
                        rcases h with ⟨_, rfl⟩
                        exact evalOperand_preserves_world_fields frame key kv f1 hk
                      · simp at h
  | storageTake map key amount =>
      cases hmap : ensureMap frame.contract map with
      | error e => simp [evalExpr, hmap, bind, Except.bind] at h
      | ok _ =>
          simp only [evalExpr, hmap, bind, Except.bind] at h
          cases hk : evalOperand frame key with
          | error e => simp [hk, bind, Except.bind] at h
          | ok kpair =>
              rcases kpair with ⟨kv, f1⟩
              simp only [hk, bind, Except.bind] at h
              cases hkb : keyBytesOrError kv with
              | error e => simp [hkb, bind, Except.bind] at h
              | ok keyBytes =>
                  simp only [hkb, bind, Except.bind] at h
                  cases ha : evalOperand f1 amount with
                  | error e => simp [ha, bind, Except.bind] at h
                  | ok apair =>
                      rcases apair with ⟨av, f2⟩
                      simp only [ha, bind, Except.bind] at h
                      cases av with
                      | uint requested =>
                          simp only [bind, Except.bind] at h
                          split at h
                          · simp at h
                          · split at h
                            · simp at h
                            · simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
                              rcases h with ⟨_, rfl⟩
                              exact (evalOperand_preserves_world_fields frame key kv f1 hk).trans
                                (evalOperand_preserves_world_fields f1 amount (.uint requested) f2 ha)
                      | unit => simp at h
                      | bool _ => simp at h
                      | int _ => simp at h
                      | text _ => simp at h
                      | bytes _ => simp at h
  | assetMint asset cap amount =>
      by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
      · by_cases hcap : frame.capabilities.contains cap = true
        · obtain ⟨n, f1, hval, _, hframe⟩ :=
            evalExpr_assetMint_result frame asset cap amount value frame' hdecl hcap h
          rw [hframe]
          exact evalOperand_preserves_world_fields frame amount (.uint n) f1 hval
        · have hcapMem : cap ∉ frame.capabilities := by simpa using hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
      · have hfalse : frame.contract.assets.any
            (fun declaration => declaration.name == asset) = false := by simpa using hdecl
        simp [evalExpr, hfalse, bind, Except.bind] at h
  | assetMerge asset left right =>
      by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
      · obtain ⟨a, b, lv, rv, f1, f2, sum, hleft, _, hright, _, _, _, hframe⟩ :=
          evalExpr_assetMerge_result frame asset left right value frame' hdecl h
        rw [hframe]
        exact (evalOperand_preserves_world_fields frame left lv f1 hleft).trans
          (evalOperand_preserves_world_fields f1 right rv f2 hright)
      · have hfalse : frame.contract.assets.any
            (fun declaration => declaration.name == asset) = false := by simpa using hdecl
        simp [evalExpr, hfalse, bind, Except.bind] at h
  | chronoQuery op inputs =>
      unfold evalExpr at h
      cases hi : evalOperands frame inputs with
      | error e => simp [hi, bind, Except.bind] at h
      | ok ipair =>
          rcases ipair with ⟨vs, f1⟩
          simp only [hi, bind, Except.bind] at h
          split at h
          · simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
            rcases h with ⟨_, rfl⟩
            exact evalOperands_preserves_world_fields frame inputs vs f1 hi
          · simp at h
          · simp at h
  | assetBurn asset cap burnValue =>
      by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
      · by_cases hcap : frame.capabilities.contains cap = true
        · have hcapMem : cap ∈ frame.capabilities := List.contains_iff_mem.mp hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
          cases hv : evalOperand frame burnValue with
          | error e => simp [hv, bind, Except.bind] at h
          | ok vpair =>
              rcases vpair with ⟨vv, f1⟩
              simp [hv, bind, Except.bind] at h
              cases vv with
              | uint n =>
                  simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
                  rw [← h.2]
                  exact evalOperand_preserves_world_fields frame burnValue (.uint n) f1 hv
              | unit => simp at h
              | bool _ => simp at h
              | int _ => simp at h
              | text _ => simp at h
              | bytes _ => simp at h
        · have hcapMem : cap ∉ frame.capabilities := by simpa using hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
      · have hfalse : frame.contract.assets.any
            (fun declaration => declaration.name == asset) = false := by simpa using hdecl
        simp [evalExpr, hfalse, bind, Except.bind] at h
  | contractView contract method args returns =>
      unfold evalExpr at h
      cases hc : evalOperand frame contract with
      | error e => simp [hc, bind, Except.bind] at h
      | ok cpair =>
          rcases cpair with ⟨cv, f1⟩
          simp only [hc, bind, Except.bind] at h
          cases ha : evalOperands f1 args with
          | error e => simp [ha] at h
          | ok apair =>
              rcases apair with ⟨vs, f2⟩
              simp only [ha] at h
              have hw := (evalOperand_preserves_world_fields frame contract cv f1 hc).trans
                (evalOperands_preserves_world_fields f1 args vs f2 ha)
              split at h
              · split at h
                · simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
                  rcases h with ⟨_, rfl⟩
                  exact hw
                · simp at h
              · simp at h
              · simp at h

/-! ## Bounded execution: loop-free statement evaluation terminates structurally -/

/-- The recursive `If` branch is strictly smaller than its `Stmt.ite` node,
the well-founded measure behind the total `execStmt`/`execStatements`
definitions. -/
theorem ite_branch_size_lt (condition : Operand) (thenBody elseBody : List Stmt)
    (taken : Bool) :
    sizeOf (if taken then thenBody else elseBody) <
      sizeOf (Stmt.ite condition thenBody elseBody) := by
  cases taken <;> simp <;> omega

theorem execStatements_nil (frame : Frame) : execStatements frame [] = .ok frame := by
  simp [execStatements]

/-- A successful statement-list execution splits into its first statement and
the remaining list, showing each top-level statement is evaluated once. -/
theorem execStatements_cons_ok (frame frame' : Frame) (stmt : Stmt) (rest : List Stmt)
    (h : execStatements frame (stmt :: rest) = .ok frame') :
    ∃ frame1, execStmt frame stmt = .ok frame1 ∧ execStatements frame1 rest = .ok frame' := by
  simp only [execStatements] at h
  cases hs : execStmt frame stmt with
  | error e => simp [hs, bind, Except.bind] at h
  | ok frame1 =>
      simp only [hs, bind, Except.bind] at h
      exact ⟨frame1, rfl, h⟩

/-- A successful run-time `If` evaluates its boolean condition and executes
exactly one branch body. -/
theorem execStmt_ite_ok (frame frame' : Frame) (condition : Operand)
    (thenBody elseBody : List Stmt)
    (h : execStmt frame (.ite condition thenBody elseBody) = .ok frame') :
    ∃ taken frame1, evalOperand frame condition = .ok (.bool taken, frame1) ∧
      execStatements frame1 (if taken then thenBody else elseBody) = .ok frame' := by
  simp only [execStmt] at h
  cases hc : evalOperand frame condition with
  | error e => simp [hc, bind, Except.bind] at h
  | ok pair =>
      rcases pair with ⟨cv, f1⟩
      simp only [hc, bind, Except.bind] at h
      cases cv with
      | bool taken => exact ⟨taken, f1, rfl, h⟩
      | unit => simp at h
      | uint _ => simp at h
      | int _ => simp at h
      | text _ => simp at h
      | bytes _ => simp at h

/-! ## Statement-level effects: statements preserve contract/capabilities/sends -/

/-- Fields of the frame that no statement ever changes (storage, typestate,
events, env and linear bookkeeping may change, but contract, granted
capabilities and the queued send list do not). -/
def Meta (frame frame' : Frame) : Prop :=
  frame'.contract = frame.contract ∧
  frame'.capabilities = frame.capabilities ∧
  frame'.sends = frame.sends

theorem PreservesWorld.toMeta {a b : Frame} (h : PreservesWorld a b) : Meta a b :=
  ⟨h.1, h.2.1, h.2.2.2.1⟩

theorem Meta.refl (frame : Frame) : Meta frame frame := ⟨rfl, rfl, rfl⟩

theorem Meta.trans {a b c : Frame} (hab : Meta a b) (hbc : Meta b c) : Meta a c :=
  ⟨hbc.1.trans hab.1, hbc.2.1.trans hab.2.1, hbc.2.2.trans hab.2.2⟩

mutual
/-- A successful statement never changes the contract, granted capabilities or
queued sends (only storage, typestate, events, env and linear bookkeeping). -/
theorem execStmt_preserves_meta (frame : Frame) (stmt : Stmt) (frame' : Frame)
    (h : execStmt frame stmt = .ok frame') : Meta frame frame' := by
  cases stmt with
  | bind result linear expr =>
      simp only [execStmt] at h
      split at h
      · simp at h
      · cases he : evalExpr frame expr with
        | error e => simp [he, bind, Except.bind] at h
        | ok pair =>
            rcases pair with ⟨v, f1⟩
            simp only [he, bind, Except.bind] at h
            simp only [Except.ok.injEq] at h
            rw [← h]
            exact PreservesWorld.toMeta (evalExpr_preserves_world_fields frame expr v f1 he)
  | putStorage map key value =>
      simp only [execStmt] at h
      cases hmap : ensureMap frame.contract map with
      | error e => simp [hmap, bind, Except.bind] at h
      | ok _ =>
          simp only [hmap, bind, Except.bind] at h
          cases hk : evalOperand frame key with
          | error e => simp [hk, bind, Except.bind] at h
          | ok kpair =>
              rcases kpair with ⟨kv, f1⟩
              simp only [hk, bind, Except.bind] at h
              cases hkb : keyBytesOrError kv with
              | error e => simp [hkb, bind, Except.bind] at h
              | ok keyBytes =>
                  simp only [hkb, bind, Except.bind] at h
                  cases hv : evalOperand f1 value with
                  | error e => simp [hv, bind, Except.bind] at h
                  | ok vpair =>
                      rcases vpair with ⟨vv, f2⟩
                      simp only [hv, bind, Except.bind] at h
                      have p : PreservesWorld frame f2 :=
                        (evalOperand_preserves_world_fields frame key kv f1 hk).trans
                          (evalOperand_preserves_world_fields f1 value vv f2 hv)
                      split at h
                      · split at h
                        · split at h
                          · simp at h
                          · split at h
                            · simp at h
                            · simp only [pure, Except.pure, Except.ok.injEq] at h
                              rw [← h]
                              exact PreservesWorld.toMeta p
                        · simp at h
                      · split at h
                        · split at h
                          · simp at h
                          · simp only [pure, Except.pure, Except.ok.injEq] at h
                            rw [← h]
                            exact PreservesWorld.toMeta p
                        · simp at h
  | setState state =>
      simp only [execStmt] at h
      split at h
      · simp only [Except.ok.injEq] at h
        rw [← h]
        exact Meta.refl frame
      · simp at h
  | emit event data =>
      simp only [execStmt] at h
      cases he : evalOperands frame data with
      | error e => simp [he, bind, Except.bind] at h
      | ok pair =>
          rcases pair with ⟨values, f1⟩
          simp only [he, bind, Except.bind] at h
          simp only [pure, Except.pure, Except.ok.injEq] at h
          rw [← h]
          have p := evalOperands_preserves_world_fields frame data values f1 he
          exact ⟨p.1, p.2.1, p.2.2.2.1⟩
  | revert reason =>
      simp [execStmt] at h
  | ite condition thenBody elseBody =>
      simp only [execStmt] at h
      cases hc : evalOperand frame condition with
      | error e => simp [hc, bind, Except.bind] at h
      | ok cpair =>
          rcases cpair with ⟨cv, f1⟩
          simp only [hc, bind, Except.bind] at h
          cases cv with
          | bool taken =>
              simp only [bind, Except.bind] at h
              exact (PreservesWorld.toMeta (evalOperand_preserves_world_fields frame condition _ f1 hc)).trans
                (execStatements_preserves_meta f1 _ frame' h)
          | unit => simp at h
          | uint _ => simp at h
          | int _ => simp at h
          | text _ => simp at h
          | bytes _ => simp at h
termination_by sizeOf stmt
decreasing_by
  cases taken <;> simp_all <;> omega

theorem execStatements_preserves_meta (frame : Frame) (statements : List Stmt) (frame' : Frame)
    (h : execStatements frame statements = .ok frame') : Meta frame frame' := by
  cases statements with
  | nil =>
      simp [execStatements] at h
      cases h
      exact Meta.refl frame
  | cons stmt rest =>
      simp only [execStatements] at h
      cases hs : execStmt frame stmt with
      | error e => simp [hs, bind, Except.bind] at h
      | ok f1 =>
          simp only [hs, bind, Except.bind] at h
          exact (execStmt_preserves_meta frame stmt f1 hs).trans
            (execStatements_preserves_meta f1 rest frame' h)
termination_by sizeOf statements
end

/-! ## Checker soundness/completeness: top-level contract checks -/

theorem mem_foldl_append_of_mem {α β : Type} (g : α → List β) (xs : List α)
    (acc : List β) (v : β)
    (h : v ∈ acc ∨ ∃ x ∈ xs, v ∈ g x) :
    v ∈ xs.foldl (fun acc x => acc ++ g x) acc := by
  induction xs generalizing acc with
  | nil => simpa using h
  | cons x rest ih =>
      simp only [List.foldl_cons]
      apply ih
      rcases h with hv | ⟨y, hy, hvy⟩
      · exact Or.inl (List.mem_append_left _ hv)
      · rcases List.mem_cons.mp hy with rfl | hmem
        · exact Or.inl (List.mem_append_right _ hvy)
        · exact Or.inr ⟨y, hmem, hvy⟩

theorem checkCoreType_undeclared_asset (contract : CoreContract) (field asset : String)
    (hdecl : isDeclaredAsset contract asset = false) :
    Violation.undeclaredStorageAsset field asset ∈
      checkCoreType contract field (.asset asset) := by
  simp [checkCoreType, hdecl]

theorem checkContract_rejects_unsupported_schema (contract : CoreContract)
    (hschema : contract.schema != "canvas.core.v1") :
    Violation.unsupportedSchema contract.schema ∈ checkContract contract := by
  have hbeq : (contract.schema == "canvas.core.v1") = false := by
    cases h : (contract.schema == "canvas.core.v1") with
    | false => rfl
    | true =>
        have hne : contract.schema ≠ "canvas.core.v1" := by
          simpa [bne_iff_ne] using hschema
        exact absurd (beq_iff_eq.mp h) hne
  have hA : Violation.unsupportedSchema contract.schema ∈
      (if (contract.schema == "canvas.core.v1") = true then []
        else [Violation.unsupportedSchema contract.schema]) := by
    simp [hbeq]
  unfold checkContract
  simp only [List.mem_append]
  exact Or.inl (Or.inl (Or.inl (Or.inl (Or.inl hA))))

theorem checkContract_rejects_undeclared_initial_state (contract : CoreContract)
    (state : String) (hinit : contract.initialState = some state)
    (hdecl : isDeclaredState contract state = false) :
    Violation.undeclaredInitialState state ∈ checkContract contract := by
  have hD : Violation.undeclaredInitialState state ∈
      (match contract.initialState with
        | some state => if isDeclaredState contract state = true then [] else [Violation.undeclaredInitialState state]
        | none => []) := by
    simp [hinit, hdecl]
  unfold checkContract
  simp only [List.mem_append]
  exact Or.inl (Or.inl (Or.inr hD))

theorem checkContract_rejects_storage_undeclared_asset (contract : CoreContract)
    (field : StorageField) (asset : String)
    (hmem : field ∈ contract.storage) (hty : field.ty = .asset asset)
    (hdecl : isDeclaredAsset contract asset = false) :
    Violation.undeclaredStorageAsset field.name asset ∈ checkContract contract := by
  have hfield : Violation.undeclaredStorageAsset field.name asset ∈
      checkCoreType contract field.name field.ty := by
    rw [hty]
    exact checkCoreType_undeclared_asset contract field.name asset hdecl
  have hfold : Violation.undeclaredStorageAsset field.name asset ∈
      contract.storage.foldl
        (fun acc (field : StorageField) => acc ++ checkCoreType contract field.name field.ty) [] := by
    apply mem_foldl_append_of_mem (acc := [])
    exact Or.inr ⟨field, hmem, hfield⟩
  unfold checkContract
  simp only [List.mem_append]
  exact Or.inl (Or.inr hfold)

/-! ## Handler-body checker effect and linear-violation lemmas -/

theorem foldl_useOperand_preserves_violations (operands : List Operand)
    (state : HandlerCheck) (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (operands.foldl useOperand state).violations := by
  induction operands generalizing state with
  | nil => exact hv
  | cons op rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (useOperand_preserves_violations state op v hv)

theorem checkStmt_putStorage_undeclared_map (state : HandlerCheck) (map : String)
    (key value : Operand) (hdecl : isDeclaredMap state.contract map = false) :
    Violation.undeclaredStorageMap state.handler.name map ∈
      (checkStmt state (.putStorage map key value)).violations := by
  simp only [checkStmt, hdecl, Bool.not_false, ite_true]
  apply useOperand_preserves_violations
  apply useOperand_preserves_violations
  simp [addViolation]

theorem checkStmt_putStorage_missing_write_effect (state : HandlerCheck) (map : String)
    (key value : Operand) (hdecl : isDeclaredMap state.contract map = true)
    (huse : usesWrite state.handler map = false) :
    Violation.missingEffect state.handler.name s!"write({map})" ∈
      (checkStmt state (.putStorage map key value)).violations := by
  simp only [checkStmt, hdecl, huse, Bool.not_false, Bool.not_true]
  apply useOperand_preserves_violations
  apply useOperand_preserves_violations
  simp [addViolation]

theorem checkStmt_setState_undeclared (state : HandlerCheck) (target : String)
    (hdecl : isDeclaredState state.contract target = false) :
    Violation.undeclaredState state.handler.name target ∈
      (checkStmt state (.setState target)).violations := by
  simp [checkStmt, hdecl, addViolation]

theorem checkStmt_emit_missing_effect (state : HandlerCheck) (event : String)
    (data : List Operand) (huse : usesEmit state.handler event = false) :
    Violation.missingEffect state.handler.name s!"emit({event})" ∈
      (checkStmt state (.emit event data)).violations := by
  simp only [checkStmt, huse]
  exact foldl_useOperand_preserves_violations data _ _ (by simp [addViolation])

/-! ## Checker soundness: violations are never lost -/

theorem mem_addViolation (state : HandlerCheck) (violation v : Violation)
    (hv : v ∈ state.violations) : v ∈ (addViolation state violation).violations := by
  simp [addViolation]
  exact Or.inr hv

theorem checkStorageRead_preserves_violations (state : HandlerCheck) (map : String)
    (operand : Operand) (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (checkStorageRead state map operand).violations := by
  unfold checkStorageRead
  split
  · exact useOperand_preserves_violations _ _ v (mem_addViolation _ _ v hv)
  · split
    · exact useOperand_preserves_violations _ _ v (mem_addViolation _ _ v hv)
    · exact useOperand_preserves_violations _ _ v hv

theorem checkExpr_preserves_violations (state : HandlerCheck) (expr : ExprKind)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (checkExpr state expr).violations := by
  cases expr with
  | const _ | callerAddress | contractId | blockHeight | payment => exact hv
  | param index =>
      by_cases hlt : index < state.handler.params.length <;>
        simp [checkExpr, hlt, mem_addViolation, hv]
  | now =>
      cases hnow : usesNow state.handler <;>
        simp [checkExpr, hnow, mem_addViolation, hv]
  | checkedBinOp _ left right | compare _ left right
  | logicalAnd left right | logicalOr left right =>
      exact useOperand_preserves_violations _ _ v
        (useOperand_preserves_violations _ _ v hv)
  | not operand | hashSha256 operand =>
      exact useOperand_preserves_violations state operand v hv
  | verifySignature message signature publicKey =>
      exact useOperand_preserves_violations _ _ v
        (useOperand_preserves_violations _ _ v
          (useOperand_preserves_violations _ _ v hv))
  | chronoQuery _ inputs =>
      exact foldl_useOperand_preserves_violations inputs state v hv
  | storageGet map key =>
      exact checkStorageRead_preserves_violations state map key v hv
  | storageTake map key amount =>
      exact useOperand_preserves_violations _ _ v
        (checkStorageRead_preserves_violations state map key v hv)
  | assetMint asset cap amount =>
      simp only [checkExpr]
      apply useOperand_preserves_violations
      by_cases hasset : isDeclaredAsset state.contract asset = true <;>
        by_cases hcap : cap ∈ state.capabilities <;>
          simp [hcap, hasset, mem_addViolation, hv]
  | assetMerge asset left right =>
      simp only [checkExpr]
      apply useOperand_preserves_violations
      apply useOperand_preserves_violations
      by_cases hasset : isDeclaredAsset state.contract asset = true <;>
        simp [hasset, mem_addViolation, hv]
  | assetBurn asset cap value =>
      simp only [checkExpr]
      apply useOperand_preserves_violations
      by_cases hasset : isDeclaredAsset state.contract asset = true <;>
        by_cases hcap : cap ∈ state.capabilities <;>
          simp [hcap, hasset, mem_addViolation, hv]
  | contractView contract _ args _ =>
      exact foldl_useOperand_preserves_violations args _ v
        (useOperand_preserves_violations state contract v hv)

theorem checkStmt_preserves_violations (state : HandlerCheck) (stmt : Stmt)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (checkStmt state stmt).violations := by
  cases stmt with
  | bind result linear expr =>
      have h1 := checkExpr_preserves_violations state expr v hv
      simp only [checkStmt]
      split
      · simp [addViolation]
        exact Or.inr h1
      · split <;> simpa using h1
  | putStorage map key value =>
      simp only [checkStmt]
      split
      · apply useOperand_preserves_violations
        apply useOperand_preserves_violations
        simp [addViolation]
        exact Or.inr hv
      · split
        · apply useOperand_preserves_violations
          apply useOperand_preserves_violations
          simp [addViolation]
          exact Or.inr hv
        · apply useOperand_preserves_violations
          apply useOperand_preserves_violations
          exact hv
  | setState target =>
      simp only [checkStmt]
      split
      · exact hv
      · simp [addViolation]
        exact Or.inr hv
  | emit event data =>
      simp only [checkStmt]
      split
      · apply foldl_useOperand_preserves_violations
        exact hv
      · apply foldl_useOperand_preserves_violations
        simp [addViolation]
        exact Or.inr hv
  | revert reason => simpa [checkStmt] using hv
  | ite condition thenBody elseBody =>
      simp only [checkStmt]
      have h1 := useOperand_preserves_violations state condition v hv
      simp only [List.mem_append]
      exact Or.inr h1

theorem checkStmts_preserves_violations (stmts : List Stmt) (state : HandlerCheck)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (checkStmts stmts state).violations := by
  induction stmts generalizing state with
  | nil => simpa [checkStmts] using hv
  | cons s rest ih =>
      simp only [checkStmts]
      exact ih _ (checkStmt_preserves_violations state s v hv)

theorem checkSend_preserves_violations (state : HandlerCheck) (send : SendMessage)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (checkSend state send).violations := by
  have hstate1 : v ∈ (if usesSend state.handler send.route then state
      else addViolation state (.missingEffect state.handler.name s!"send({send.route})")).violations := by
    cases hs : usesSend state.handler send.route <;>
      simp [hs, mem_addViolation, hv]
  have hstate2 : v ∈ (useOperand
      (if usesSend state.handler send.route then state
      else addViolation state (.missingEffect state.handler.name s!"send({send.route})"))
      send.recipient).violations :=
    useOperand_preserves_violations _ _ _ hstate1
  have hstate3 : v ∈ (match send.value with
      | none => useOperand
          (if usesSend state.handler send.route then state
          else addViolation state (.missingEffect state.handler.name s!"send({send.route})"))
          send.recipient
      | some transfer =>
          useOperand
            (if isDeclaredAsset state.contract transfer.asset then
              useOperand
                (if usesSend state.handler send.route then state
                else addViolation state (.missingEffect state.handler.name s!"send({send.route})"))
                send.recipient
            else
              addViolation
                (useOperand
                  (if usesSend state.handler send.route then state
                  else addViolation state (.missingEffect state.handler.name s!"send({send.route})"))
                  send.recipient)
                (.undeclaredAsset state.handler.name transfer.asset))
            transfer.amount).violations := by
    cases hval : send.value with
    | none => simpa [hval] using hstate2
    | some transfer =>
        cases ha : isDeclaredAsset state.contract transfer.asset <;>
          simp [hval, ha, useOperand_preserves_violations, mem_addViolation, hstate2]
  unfold checkSend
  exact foldl_useOperand_preserves_violations send.args _ _ hstate3

theorem foldl_checkStmt_preserves_violations (stmts : List Stmt) (state : HandlerCheck)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (stmts.foldl checkStmt state).violations := by
  induction stmts generalizing state with
  | nil => exact hv
  | cons s rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (checkStmt_preserves_violations state s v hv)

theorem foldl_checkSend_preserves_violations (sends : List SendMessage) (state : HandlerCheck)
    (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (sends.foldl checkSend state).violations := by
  induction sends generalizing state with
  | nil => exact hv
  | cons s rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (checkSend_preserves_violations state s v hv)

theorem foldl_addViolation_preserves_violations (ids : List Nat) (handlerName : String)
    (state : HandlerCheck) (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (ids.foldl (fun state id => addViolation state (.linearDropped handlerName id)) state).violations := by
  induction ids generalizing state with
  | nil => exact hv
  | cons id rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (mem_addViolation _ _ v hv)

theorem linearDropped_mem_foldl (ids : List Nat) (handlerName : String)
    (state : HandlerCheck) (id : Nat) (hid : id ∈ ids) :
    Violation.linearDropped handlerName id ∈
      (ids.foldl (fun state id => addViolation state (.linearDropped handlerName id)) state).violations := by
  induction ids generalizing state with
  | nil => simp at hid
  | cons a rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hid with rfl | hmem
      · exact foldl_addViolation_preserves_violations rest handlerName _
          _ (by simp [addViolation])
      · exact ih _ hmem

/-! ## Checker state invariants and handler-level completeness -/

theorem addViolation_contract (state : HandlerCheck) (violation : Violation) :
    (addViolation state violation).contract = state.contract := rfl

theorem addViolation_handler (state : HandlerCheck) (violation : Violation) :
    (addViolation state violation).handler = state.handler := rfl

theorem useOperand_contract (state : HandlerCheck) (operand : Operand) :
    (useOperand state operand).contract = state.contract := by
  cases operand with
  | lit _ => rfl
  | param index =>
      simp only [useOperand]
      split <;> rfl
  | var id =>
      simp only [useOperand]
      split
      · rfl
      · split
        · rfl
        · split
          · rfl
          · split <;> rfl

theorem useOperand_handler (state : HandlerCheck) (operand : Operand) :
    (useOperand state operand).handler = state.handler := by
  cases operand with
  | lit _ => rfl
  | param index =>
      simp only [useOperand]
      split <;> rfl
  | var id =>
      simp only [useOperand]
      split
      · rfl
      · split
        · rfl
        · split
          · rfl
          · split <;> rfl

theorem checkStorageRead_contract (state : HandlerCheck) (map : String)
    (operand : Operand) :
    (checkStorageRead state map operand).contract = state.contract := by
  unfold checkStorageRead
  split
  · simp [useOperand_contract, addViolation_contract]
  · split <;> simp [useOperand_contract, addViolation_contract]

theorem checkStorageRead_handler (state : HandlerCheck) (map : String)
    (operand : Operand) :
    (checkStorageRead state map operand).handler = state.handler := by
  unfold checkStorageRead
  split
  · simp [useOperand_handler, addViolation_handler]
  · split <;> simp [useOperand_handler, addViolation_handler]

theorem checkExpr_contract (state : HandlerCheck) (expr : ExprKind) :
    (checkExpr state expr).contract = state.contract := by
  cases expr with
  | const _ | callerAddress | contractId | blockHeight | payment => rfl
  | param index =>
      simp only [checkExpr]
      split <;> simp [addViolation_contract]
  | now =>
      simp only [checkExpr]
      split <;> simp [addViolation_contract]
  | checkedBinOp _ left right | compare _ left right
  | logicalAnd left right | logicalOr left right =>
      simp only [checkExpr]
      rw [useOperand_contract, useOperand_contract]
  | not operand | hashSha256 operand =>
      simp only [checkExpr]
      exact useOperand_contract state operand
  | verifySignature message signature publicKey =>
      simp only [checkExpr]
      rw [useOperand_contract, useOperand_contract, useOperand_contract]
  | chronoQuery _ inputs =>
      simp only [checkExpr]
      induction inputs generalizing state with
      | nil => rfl
      | cons operand rest ih =>
          simp only [List.foldl]
          rw [ih, useOperand_contract]
  | storageGet map key =>
      simp only [checkExpr]
      exact checkStorageRead_contract state map key
  | storageTake map key amount =>
      simp only [checkExpr]
      rw [useOperand_contract, checkStorageRead_contract]
  | assetMint asset cap amount =>
      simp only [checkExpr]
      split <;> split <;>
        simp [useOperand_contract, addViolation_contract]
  | assetMerge asset left right =>
      simp only [checkExpr]
      split <;> simp [useOperand_contract, addViolation_contract]
  | assetBurn asset cap value =>
      simp only [checkExpr]
      split <;> split <;>
        simp [useOperand_contract, addViolation_contract]
  | contractView contract _ args _ =>
      simp only [checkExpr]
      suffices ∀ s : HandlerCheck, (args.foldl useOperand s).contract = s.contract by
        rw [this, useOperand_contract]
      intro s
      induction args generalizing s with
      | nil => rfl
      | cons operand rest ih =>
          simp only [List.foldl]
          rw [ih, useOperand_contract]

theorem checkExpr_handler (state : HandlerCheck) (expr : ExprKind) :
    (checkExpr state expr).handler = state.handler := by
  cases expr with
  | const _ | callerAddress | contractId | blockHeight | payment => rfl
  | param index =>
      simp only [checkExpr]
      split <;> simp [addViolation_handler]
  | now =>
      simp only [checkExpr]
      split <;> simp [addViolation_handler]
  | checkedBinOp _ left right | compare _ left right
  | logicalAnd left right | logicalOr left right =>
      simp only [checkExpr]
      rw [useOperand_handler, useOperand_handler]
  | not operand | hashSha256 operand =>
      simp only [checkExpr]
      exact useOperand_handler state operand
  | verifySignature message signature publicKey =>
      simp only [checkExpr]
      rw [useOperand_handler, useOperand_handler, useOperand_handler]
  | chronoQuery _ inputs =>
      simp only [checkExpr]
      induction inputs generalizing state with
      | nil => rfl
      | cons operand rest ih =>
          simp only [List.foldl]
          rw [ih, useOperand_handler]
  | storageGet map key =>
      simp only [checkExpr]
      exact checkStorageRead_handler state map key
  | storageTake map key amount =>
      simp only [checkExpr]
      rw [useOperand_handler, checkStorageRead_handler]
  | assetMint asset cap amount =>
      simp only [checkExpr]
      split <;> split <;>
        simp [useOperand_handler, addViolation_handler]
  | assetMerge asset left right =>
      simp only [checkExpr]
      split <;> simp [useOperand_handler, addViolation_handler]
  | assetBurn asset cap value =>
      simp only [checkExpr]
      split <;> split <;>
        simp [useOperand_handler, addViolation_handler]
  | contractView contract _ args _ =>
      simp only [checkExpr]
      suffices ∀ s : HandlerCheck, (args.foldl useOperand s).handler = s.handler by
        rw [this, useOperand_handler]
      intro s
      induction args generalizing s with
      | nil => rfl
      | cons operand rest ih =>
          simp only [List.foldl]
          rw [ih, useOperand_handler]

theorem foldl_useOperand_contract (operands : List Operand) (state : HandlerCheck) :
    (operands.foldl useOperand state).contract = state.contract := by
  induction operands generalizing state with
  | nil => rfl
  | cons op rest ih =>
      simp only [List.foldl_cons]
      rw [ih, useOperand_contract]

theorem foldl_useOperand_handler (operands : List Operand) (state : HandlerCheck) :
    (operands.foldl useOperand state).handler = state.handler := by
  induction operands generalizing state with
  | nil => rfl
  | cons op rest ih =>
      simp only [List.foldl_cons]
      rw [ih, useOperand_handler]

theorem checkStmt_contract (state : HandlerCheck) (stmt : Stmt) :
    (checkStmt state stmt).contract = state.contract := by
  cases stmt with
  | bind result linear expr =>
      simp only [checkStmt]
      split
      · simp [addViolation_contract, checkExpr_contract]
      · split <;> simp [checkExpr_contract]
  | putStorage map key value =>
      simp only [checkStmt]
      split
      · simp [useOperand_contract, addViolation_contract]
      · split <;> simp [useOperand_contract, addViolation_contract]
  | setState target =>
      simp only [checkStmt]
      split <;> simp [addViolation_contract]
  | emit event data =>
      simp only [checkStmt]
      split
      · simp [foldl_useOperand_contract]
      · simp [foldl_useOperand_contract, addViolation_contract]
  | revert reason => simp [checkStmt]
  | ite condition thenBody elseBody =>
      simp only [checkStmt]
      exact useOperand_contract state condition

theorem checkStmt_handler (state : HandlerCheck) (stmt : Stmt) :
    (checkStmt state stmt).handler = state.handler := by
  cases stmt with
  | bind result linear expr =>
      simp only [checkStmt]
      split
      · simp [addViolation_handler, checkExpr_handler]
      · split <;> simp [checkExpr_handler]
  | putStorage map key value =>
      simp only [checkStmt]
      split
      · simp [useOperand_handler, addViolation_handler]
      · split <;> simp [useOperand_handler, addViolation_handler]
  | setState target =>
      simp only [checkStmt]
      split <;> simp [addViolation_handler]
  | emit event data =>
      simp only [checkStmt]
      split
      · simp [foldl_useOperand_handler]
      · simp [foldl_useOperand_handler, addViolation_handler]
  | revert reason => simp [checkStmt]
  | ite condition thenBody elseBody =>
      simp only [checkStmt]
      exact useOperand_handler state condition

theorem checkStmts_contract (stmts : List Stmt) (state : HandlerCheck) :
    (checkStmts stmts state).contract = state.contract := by
  induction stmts generalizing state with
  | nil => simp [checkStmts]
  | cons stmt rest ih =>
      simp only [checkStmts]
      rw [ih, checkStmt_contract]

theorem checkStmts_handler (stmts : List Stmt) (state : HandlerCheck) :
    (checkStmts stmts state).handler = state.handler := by
  induction stmts generalizing state with
  | nil => simp [checkStmts]
  | cons stmt rest ih =>
      simp only [checkStmts]
      rw [ih, checkStmt_handler]

theorem foldl_checkStmt_contract (stmts : List Stmt) (state : HandlerCheck) :
    (stmts.foldl checkStmt state).contract = state.contract := by
  induction stmts generalizing state with
  | nil => rfl
  | cons stmt rest ih =>
      simp only [List.foldl_cons]
      rw [ih, checkStmt_contract]

theorem foldl_checkStmt_handler (stmts : List Stmt) (state : HandlerCheck) :
    (stmts.foldl checkStmt state).handler = state.handler := by
  induction stmts generalizing state with
  | nil => rfl
  | cons stmt rest ih =>
      simp only [List.foldl_cons]
      rw [ih, checkStmt_handler]

theorem checkSend_contract (state : HandlerCheck) (send : SendMessage) :
    (checkSend state send).contract = state.contract := by
  unfold checkSend
  rw [foldl_useOperand_contract]
  cases hval : send.value with
  | none =>
      simp only [useOperand_contract]
      split <;> simp [addViolation_contract]
  | some transfer =>
      simp only [useOperand_contract]
      split
      · split <;> simp [useOperand_contract, addViolation_contract]
      · split <;> simp [useOperand_contract, addViolation_contract]

theorem checkSend_handler (state : HandlerCheck) (send : SendMessage) :
    (checkSend state send).handler = state.handler := by
  unfold checkSend
  rw [foldl_useOperand_handler]
  cases hval : send.value with
  | none =>
      simp only [useOperand_handler]
      split <;> simp [addViolation_handler]
  | some transfer =>
      simp only [useOperand_handler]
      split
      · split <;> simp [useOperand_handler, addViolation_handler]
      · split <;> simp [useOperand_handler, addViolation_handler]

theorem foldl_checkSend_contract (sends : List SendMessage) (state : HandlerCheck) :
    (sends.foldl checkSend state).contract = state.contract := by
  induction sends generalizing state with
  | nil => rfl
  | cons send rest ih =>
      simp only [List.foldl_cons]
      rw [ih, checkSend_contract]

theorem foldl_checkSend_handler (sends : List SendMessage) (state : HandlerCheck) :
    (sends.foldl checkSend state).handler = state.handler := by
  induction sends generalizing state with
  | nil => rfl
  | cons send rest ih =>
      simp only [List.foldl_cons]
      rw [ih, checkSend_handler]

theorem checkSend_missing_effect (state : HandlerCheck) (send : SendMessage)
    (huse : usesSend state.handler send.route = false) :
    Violation.missingEffect state.handler.name s!"send({send.route})" ∈
      (checkSend state send).violations := by
  have hadded : Violation.missingEffect state.handler.name s!"send({send.route})" ∈
      (if usesSend state.handler send.route then state
        else addViolation state
          (.missingEffect state.handler.name s!"send({send.route})")).violations := by
    simp [huse, addViolation]
  have hrec := useOperand_preserves_violations _ send.recipient _ hadded
  have hval : Violation.missingEffect state.handler.name s!"send({send.route})" ∈
      (match send.value with
        | none => useOperand
            (if usesSend state.handler send.route then state
            else addViolation state
              (.missingEffect state.handler.name s!"send({send.route})"))
            send.recipient
        | some transfer =>
            useOperand
              (if isDeclaredAsset state.contract transfer.asset then
                useOperand
                  (if usesSend state.handler send.route then state
                  else addViolation state
                    (.missingEffect state.handler.name s!"send({send.route})"))
                  send.recipient
              else
                addViolation
                  (useOperand
                    (if usesSend state.handler send.route then state
                    else addViolation state
                      (.missingEffect state.handler.name s!"send({send.route})"))
                    send.recipient)
                  (.undeclaredAsset state.handler.name transfer.asset))
              transfer.amount).violations := by
    cases hv : send.value with
    | none => simpa [hv] using hrec
    | some transfer =>
        cases ha : isDeclaredAsset state.contract transfer.asset <;>
          simp [hv, ha, useOperand_preserves_violations, mem_addViolation, hrec]
  unfold checkSend
  exact foldl_useOperand_preserves_violations send.args _ _ hval

theorem checkSend_undeclared_asset (state : HandlerCheck) (send : SendMessage)
    (transfer : AssetTransfer) (hval : send.value = some transfer)
    (hdecl : isDeclaredAsset state.contract transfer.asset = false) :
    Violation.undeclaredAsset state.handler.name transfer.asset ∈
      (checkSend state send).violations := by
  have huse : Violation.undeclaredAsset state.handler.name transfer.asset ∈
      (useOperand
        (if isDeclaredAsset state.contract transfer.asset then
          useOperand
            (if usesSend state.handler send.route then state
            else addViolation state
              (.missingEffect state.handler.name s!"send({send.route})"))
            send.recipient
        else
          addViolation
            (useOperand
              (if usesSend state.handler send.route then state
              else addViolation state
                (.missingEffect state.handler.name s!"send({send.route})"))
              send.recipient)
            (.undeclaredAsset state.handler.name transfer.asset))
        transfer.amount).violations := by
    simp only [hdecl, Bool.false_eq_true, ite_false]
    cases hs : usesSend state.handler send.route <;>
      (apply useOperand_preserves_violations; simp [hs, addViolation])
  have hval' : Violation.undeclaredAsset state.handler.name transfer.asset ∈
      (match send.value with
        | none => useOperand
            (if usesSend state.handler send.route then state
            else addViolation state
              (.missingEffect state.handler.name s!"send({send.route})"))
            send.recipient
        | some transfer =>
            useOperand
              (if isDeclaredAsset state.contract transfer.asset then
                useOperand
                  (if usesSend state.handler send.route then state
                  else addViolation state
                    (.missingEffect state.handler.name s!"send({send.route})"))
                  send.recipient
              else
                addViolation
                  (useOperand
                    (if usesSend state.handler send.route then state
                    else addViolation state
                      (.missingEffect state.handler.name s!"send({send.route})"))
                    send.recipient)
                  (.undeclaredAsset state.handler.name transfer.asset))
              transfer.amount).violations := by
    simpa [hval] using huse
  unfold checkSend
  exact foldl_useOperand_preserves_violations send.args _ _ hval'

theorem foldl_checkSend_missing_effect (sends : List SendMessage) (state : HandlerCheck)
    (send : SendMessage) (hmem : send ∈ sends)
    (huse : usesSend state.handler send.route = false) :
    Violation.missingEffect state.handler.name s!"send({send.route})" ∈
      (sends.foldl checkSend state).violations := by
  induction sends generalizing state with
  | nil => simp at hmem
  | cons head rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hmem with rfl | htail
      · exact foldl_checkSend_preserves_violations rest _ _
          (checkSend_missing_effect state send huse)
      · have huse' : usesSend (checkSend state head).handler send.route = false := by
          rw [checkSend_handler]; exact huse
        simpa [checkSend_handler] using ih (checkSend state head) htail huse'

theorem foldl_checkSend_undeclared_asset (sends : List SendMessage) (state : HandlerCheck)
    (send : SendMessage) (transfer : AssetTransfer) (hmem : send ∈ sends)
    (hval : send.value = some transfer)
    (hdecl : isDeclaredAsset state.contract transfer.asset = false) :
    Violation.undeclaredAsset state.handler.name transfer.asset ∈
      (sends.foldl checkSend state).violations := by
  induction sends generalizing state with
  | nil => simp at hmem
  | cons head rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hmem with rfl | htail
      · exact foldl_checkSend_preserves_violations rest _ _
          (checkSend_undeclared_asset state send transfer hval hdecl)
      · have hdecl' : isDeclaredAsset (checkSend state head).contract transfer.asset = false := by
          rw [checkSend_contract]; exact hdecl
        simpa [checkSend_handler, checkSend_contract] using
          ih (checkSend state head) htail hdecl'

theorem foldl_addDuplicateBinding_preserves_violations (ids : List Nat) (handlerName : String)
    (state : HandlerCheck) (v : Violation) (hv : v ∈ state.violations) :
    v ∈ (ids.foldl (fun state id => addViolation state (.duplicateBinding handlerName id))
      state).violations := by
  induction ids generalizing state with
  | nil => exact hv
  | cons id rest ih =>
      simp only [List.foldl_cons]
      exact ih _ (mem_addViolation state _ v hv)

theorem finalizeHandlerCheck_preserves_violations (handler : Handler)
    (afterSends : HandlerCheck) (v : Violation)
    (hv : v ∈ afterSends.violations) :
    v ∈ (finalizeHandlerCheck handler afterSends).violations := by
  unfold finalizeHandlerCheck
  dsimp only
  apply foldl_addDuplicateBinding_preserves_violations
  apply foldl_addViolation_preserves_violations
  exact hv

theorem checkHandler_of_finalize_mem (contract : CoreContract) (handler : Handler)
    (v : Violation)
    (hv : v ∈ (finalizeHandlerCheck handler (handlerAfterSends contract handler)).violations) :
    v ∈ checkHandler contract handler := by
  simpa [checkHandler, List.mem_reverse] using hv

theorem checkHandler_of_start_violation (contract : CoreContract) (handler : Handler)
    (v : Violation) (hv : v ∈ (handlerStart contract handler).violations) :
    v ∈ checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  apply finalizeHandlerCheck_preserves_violations
  simp only [handlerAfterSends, handlerAfterBody]
  exact foldl_checkSend_preserves_violations _ _ _
    (foldl_checkStmt_preserves_violations _ _ _ hv)

theorem handlerAfterBody_contract (contract : CoreContract) (handler : Handler) :
    (handlerAfterBody contract handler).contract = contract := by
  unfold handlerAfterBody
  rw [foldl_checkStmt_contract]
  simp [handlerStart]

theorem handlerAfterBody_handler (contract : CoreContract) (handler : Handler) :
    (handlerAfterBody contract handler).handler = handler := by
  unfold handlerAfterBody
  rw [foldl_checkStmt_handler]
  simp [handlerStart]

theorem handlerStart_unknown_role (contract : CoreContract) (handler : Handler)
    (role : String) (hby : handler.«by» = .role role)
    (hdecl : isDeclaredRole contract role = false) :
    Violation.unknownRole handler.name role ∈ (handlerStart contract handler).violations := by
  unfold handlerStart
  simp [hby, hdecl]

theorem handlerStart_undeclared_in_state (contract : CoreContract) (handler : Handler)
    (state : String) (hin : handler.inState = some state)
    (hdecl : isDeclaredState contract state = false) :
    Violation.undeclaredState handler.name state ∈
      (handlerStart contract handler).violations := by
  unfold handlerStart
  simp [hin, hdecl]

theorem handlerStart_undeclared_next_state (contract : CoreContract) (handler : Handler)
    (state : String) (hnext : handler.nextState = some state)
    (hdecl : isDeclaredState contract state = false) :
    Violation.undeclaredState handler.name state ∈
      (handlerStart contract handler).violations := by
  unfold handlerStart
  simp [hnext, hdecl]

theorem checkHandler_unknown_role (contract : CoreContract) (handler : Handler)
    (role : String) (hby : handler.«by» = .role role)
    (hdecl : isDeclaredRole contract role = false) :
    Violation.unknownRole handler.name role ∈ checkHandler contract handler :=
  checkHandler_of_start_violation contract handler _
    (handlerStart_unknown_role contract handler role hby hdecl)

theorem checkHandler_undeclared_in_state (contract : CoreContract) (handler : Handler)
    (state : String) (hin : handler.inState = some state)
    (hdecl : isDeclaredState contract state = false) :
    Violation.undeclaredState handler.name state ∈ checkHandler contract handler :=
  checkHandler_of_start_violation contract handler _
    (handlerStart_undeclared_in_state contract handler state hin hdecl)

theorem checkHandler_undeclared_next_state (contract : CoreContract) (handler : Handler)
    (state : String) (hnext : handler.nextState = some state)
    (hdecl : isDeclaredState contract state = false) :
    Violation.undeclaredState handler.name state ∈ checkHandler contract handler :=
  checkHandler_of_start_violation contract handler _
    (handlerStart_undeclared_next_state contract handler state hnext hdecl)

theorem checkHandler_linear_dropped (contract : CoreContract) (handler : Handler) (id : Nat)
    (hlive : id ∈ (handlerAfterSends contract handler).linearLive) :
    Violation.linearDropped handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  unfold finalizeHandlerCheck
  dsimp only
  apply foldl_addDuplicateBinding_preserves_violations
  exact linearDropped_mem_foldl _ _ _ _ hlive

theorem checkHandler_send_missing_effect (contract : CoreContract) (handler : Handler)
    (send : SendMessage) (hmem : send ∈ handler.sends)
    (huse : usesSend handler send.route = false) :
    Violation.missingEffect handler.name s!"send({send.route})" ∈
      checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  apply finalizeHandlerCheck_preserves_violations
  have huse' : usesSend (handlerAfterBody contract handler).handler send.route = false := by
    rw [handlerAfterBody_handler]; exact huse
  have hfold := foldl_checkSend_missing_effect handler.sends
    (handlerAfterBody contract handler) send hmem huse'
  unfold handlerAfterSends
  simpa [handlerAfterBody_handler] using hfold

theorem checkHandler_send_undeclared_asset (contract : CoreContract) (handler : Handler)
    (send : SendMessage) (transfer : AssetTransfer) (hmem : send ∈ handler.sends)
    (hval : send.value = some transfer)
    (hdecl : isDeclaredAsset contract transfer.asset = false) :
    Violation.undeclaredAsset handler.name transfer.asset ∈ checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  apply finalizeHandlerCheck_preserves_violations
  have hdecl' : isDeclaredAsset (handlerAfterBody contract handler).contract transfer.asset = false := by
    rw [handlerAfterBody_contract]; exact hdecl
  have hfold := foldl_checkSend_undeclared_asset handler.sends
    (handlerAfterBody contract handler) send transfer hmem hval hdecl'
  unfold handlerAfterSends
  simpa [handlerAfterBody_handler] using hfold

theorem checkContract_rejects_handler_violation (contract : CoreContract) (handler : Handler)
    (v : Violation) (hmem : handler ∈ contract.handlers)
    (hv : v ∈ checkHandler contract handler) :
    v ∈ checkContract contract := by
  have hfold : v ∈ contract.handlers.foldl
      (fun acc handler => acc ++ checkHandler contract handler) [] := by
    apply mem_foldl_append_of_mem (acc := [])
    exact Or.inr ⟨handler, hmem, hv⟩
  unfold checkContract
  simp only [List.mem_append]
  exact Or.inr hfold

theorem checkContract_rejects_handler_unknown_role (contract : CoreContract)
    (handler : Handler) (role : String) (hmem : handler ∈ contract.handlers)
    (hby : handler.«by» = .role role) (hdecl : isDeclaredRole contract role = false) :
    Violation.unknownRole handler.name role ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_unknown_role contract handler role hby hdecl)

theorem checkContract_rejects_handler_linear_dropped (contract : CoreContract)
    (handler : Handler) (id : Nat) (hmem : handler ∈ contract.handlers)
    (hlive : id ∈ (handlerAfterSends contract handler).linearLive) :
    Violation.linearDropped handler.name id ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_linear_dropped contract handler id hlive)

theorem checkContract_rejects_handler_send_missing_effect (contract : CoreContract)
    (handler : Handler) (send : SendMessage) (hmem : handler ∈ contract.handlers)
    (hsend : send ∈ handler.sends) (huse : usesSend handler send.route = false) :
    Violation.missingEffect handler.name s!"send({send.route})" ∈
      checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_send_missing_effect contract handler send hsend huse)

/-! ## Duplicate-binding completeness -/

theorem mem_stmtBindIds_bind (result : Nat) (linear : Bool) (expr : ExprKind) :
    result ∈ stmtBindIds (.bind result linear expr) := by
  simp [stmtBindIds]

theorem mem_stmtBindIds_ite_then (condition : Operand) (thenBody elseBody : List Stmt)
    (id : Nat) (hid : id ∈ stmtBindIdsList thenBody) :
    id ∈ stmtBindIds (.ite condition thenBody elseBody) := by
  simp [stmtBindIds, hid]

theorem mem_stmtBindIds_ite_else (condition : Operand) (thenBody elseBody : List Stmt)
    (id : Nat) (hid : id ∈ stmtBindIdsList elseBody) :
    id ∈ stmtBindIds (.ite condition thenBody elseBody) := by
  simp [stmtBindIds, hid]

theorem stmtBindIdsList_append (left right : List Stmt) :
    stmtBindIdsList (left ++ right) =
      stmtBindIdsList left ++ stmtBindIdsList right := by
  induction left with
  | nil => simp [stmtBindIdsList]
  | cons stmt rest ih =>
      simp [stmtBindIdsList, ih, List.append_assoc]

theorem stmtBindIdsList_cons (stmt : Stmt) (rest : List Stmt) :
    stmtBindIdsList (stmt :: rest) =
      stmtBindIds stmt ++ stmtBindIdsList rest := by
  simp [stmtBindIdsList]

theorem stmtBindIdsList_foldl (stmts : List Stmt) (acc : List Nat) :
    stmts.foldl (fun acc stmt => acc ++ stmtBindIds stmt) acc =
      acc ++ stmtBindIdsList stmts := by
  induction stmts generalizing acc with
  | nil => simp [stmtBindIdsList]
  | cons stmt rest ih =>
      simp only [List.foldl_cons]
      rw [ih]
      simp [stmtBindIdsList, List.append_assoc]

theorem mem_stmtBindIdsList_of_mem_stmt (stmts : List Stmt) (stmt : Stmt)
    (hstmt : stmt ∈ stmts) (id : Nat) (hid : id ∈ stmtBindIds stmt) :
    id ∈ stmtBindIdsList stmts := by
  induction stmts with
  | nil => cases hstmt
  | cons head tail ih =>
      rw [stmtBindIdsList_cons]
      rcases List.mem_cons.mp hstmt with rfl | htail
      · exact List.mem_append.mpr (Or.inl hid)
      · exact List.mem_append.mpr (Or.inr (ih htail))

private def dupStep (seenAndDups : List Nat × List Nat) (id : Nat) :
    List Nat × List Nat :=
  let (seen, dups) := seenAndDups
  if seen.contains id then (seen, id :: dups) else (id :: seen, dups)

private theorem dupStep_seen_subset (acc : List Nat × List Nat) (id x : Nat)
    (hx : x ∈ acc.1) : x ∈ (dupStep acc id).1 := by
  rcases acc with ⟨seen, dups⟩
  simp only [dupStep]
  split
  · exact hx
  · exact List.mem_cons.mpr (Or.inr hx)

private theorem fold_dupStep_seen_subset (ids : List Nat) (acc : List Nat × List Nat)
    (x : Nat) (hx : x ∈ acc.1) : x ∈ (ids.foldl dupStep acc).1 := by
  induction ids generalizing acc with
  | nil => exact hx
  | cons id rest ih =>
      simp only [List.foldl_cons]
      exact ih (dupStep acc id) (dupStep_seen_subset acc id x hx)

private theorem dupStep_seen_self (acc : List Nat × List Nat) (id : Nat) :
    id ∈ (dupStep acc id).1 := by
  rcases acc with ⟨seen, dups⟩
  simp only [dupStep]
  split
  · rename_i h
    exact List.contains_iff_mem.mp h
  · exact List.mem_cons.mpr (Or.inl rfl)

private theorem fold_dupStep_dups_subset (ids : List Nat) (acc : List Nat × List Nat)
    (x : Nat) (hx : x ∈ acc.2) : x ∈ (ids.foldl dupStep acc).2 := by
  induction ids generalizing acc with
  | nil => exact hx
  | cons id rest ih =>
      simp only [List.foldl_cons]
      apply ih
      rcases acc with ⟨seen, dups⟩
      simp only [dupStep]
      split
      · exact List.mem_cons.mpr (Or.inr hx)
      · exact hx

private theorem fold_dupStep_dups_of_mem_seen (ids : List Nat) (acc : List Nat × List Nat)
    (x : Nat) (hseen : x ∈ acc.1) (hmem : x ∈ ids) :
    x ∈ (ids.foldl dupStep acc).2 := by
  induction ids generalizing acc with
  | nil => simp at hmem
  | cons id rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hmem with rfl | htail
      · rcases acc with ⟨seen, dups⟩
        have hcont : seen.contains x = true := List.contains_iff_mem.mpr hseen
        simp only [dupStep, hcont]
        apply fold_dupStep_dups_subset
        exact List.mem_cons.mpr (Or.inl rfl)
      · exact ih (dupStep acc id) (dupStep_seen_subset acc id x hseen) htail

theorem duplicateNatIds_mem_of_occurs_twice (pre mid post : List Nat) (id : Nat) :
    id ∈ duplicateNatIds (pre ++ id :: (mid ++ id :: post)) := by
  let acc0 := pre.foldl dupStep ([], [])
  have hfold :
      (pre ++ id :: (mid ++ id :: post)).foldl dupStep ([], []) =
        (id :: (mid ++ id :: post)).foldl dupStep acc0 := by
    rw [List.foldl_append]
  have htail : id ∈ mid ++ id :: post := by
    simp
  have hdups : id ∈ ((mid ++ id :: post).foldl dupStep (dupStep acc0 id)).2 :=
    fold_dupStep_dups_of_mem_seen (mid ++ id :: post) (dupStep acc0 id) id
      (dupStep_seen_self acc0 id) htail
  change id ∈ (((pre ++ id :: (mid ++ id :: post)).foldl dupStep ([], [])).2.reverse)
  rw [hfold]
  simp only [List.foldl_cons]
  rw [List.mem_reverse]
  exact hdups

theorem duplicateBinding_mem_foldl (ids : List Nat) (handlerName : String)
    (state : HandlerCheck) (id : Nat) (hid : id ∈ ids) :
    Violation.duplicateBinding handlerName id ∈
      (ids.foldl (fun state id => addViolation state (.duplicateBinding handlerName id))
        state).violations := by
  induction ids generalizing state with
  | nil => simp at hid
  | cons a rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hid with rfl | htail
      · exact foldl_addDuplicateBinding_preserves_violations rest handlerName _ _
          (by simp [addViolation])
      · exact ih _ htail

theorem finalizeHandlerCheck_duplicateBinding (handler : Handler)
    (afterSends : HandlerCheck) (id : Nat)
    (hid : id ∈ duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) [])) :
    Violation.duplicateBinding handler.name id ∈
      (finalizeHandlerCheck handler afterSends).violations := by
  unfold finalizeHandlerCheck
  dsimp only
  exact duplicateBinding_mem_foldl _ handler.name _ id hid

theorem checkHandler_duplicate_binding_of_allBindIds (contract : CoreContract)
    (handler : Handler) (id : Nat)
    (hdup : id ∈ duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) [])) :
    Violation.duplicateBinding handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  exact finalizeHandlerCheck_duplicateBinding handler (handlerAfterSends contract handler) id hdup

theorem checkHandler_duplicate_binding_of_two_stmts (contract : CoreContract)
    (handler : Handler) (id : Nat) (pre mid post : List Stmt) (first second : Stmt)
    (hbody : handler.body = pre ++ first :: (mid ++ second :: post))
    (hfirst : id ∈ stmtBindIds first) (hsecond : id ∈ stmtBindIds second) :
    Violation.duplicateBinding handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_duplicate_binding_of_allBindIds
  obtain ⟨a1, b1, hfirstEq⟩ := List.append_of_mem hfirst
  obtain ⟨a2, b2, hsecondEq⟩ := List.append_of_mem hsecond
  have hfold : handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) [] =
      stmtBindIdsList handler.body := by
    simpa using stmtBindIdsList_foldl handler.body []
  rw [hfold, hbody]
  rw [stmtBindIdsList_append, stmtBindIdsList_cons]
  rw [stmtBindIdsList_append, stmtBindIdsList_cons]
  rw [hfirstEq, hsecondEq]
  let pre' := stmtBindIdsList pre ++ a1
  let mid' := (b1 ++ stmtBindIdsList mid) ++ a2
  let post' := b2 ++ stmtBindIdsList post
  have heq :
      stmtBindIdsList pre ++
        ((a1 ++ id :: b1) ++ (stmtBindIdsList mid ++
          ((a2 ++ id :: b2) ++ stmtBindIdsList post))) =
        pre' ++ id :: (mid' ++ id :: post') := by
    simp only [pre', mid', post', List.append_assoc, List.cons_append]
  rw [heq]
  exact duplicateNatIds_mem_of_occurs_twice pre' mid' post' id

theorem checkHandler_duplicate_binding_of_two_binds (contract : CoreContract)
    (handler : Handler) (id result1 result2 : Nat) (linear1 linear2 : Bool)
    (expr1 expr2 : ExprKind) (pre mid post : List Stmt)
    (hbody : handler.body =
      pre ++ .bind result1 linear1 expr1 :: (mid ++ .bind result2 linear2 expr2 :: post))
    (hres1 : result1 = id) (hres2 : result2 = id) :
    Violation.duplicateBinding handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_duplicate_binding_of_two_stmts contract handler id pre mid post _ _ hbody
  · simpa [hres1] using mem_stmtBindIds_bind result1 linear1 expr1
  · simpa [hres2] using mem_stmtBindIds_bind result2 linear2 expr2

theorem checkContract_rejects_handler_duplicate_binding (contract : CoreContract)
    (handler : Handler) (id : Nat) (hmem : handler ∈ contract.handlers)
    (hdup : id ∈ duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) [])) :
    Violation.duplicateBinding handler.name id ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_duplicate_binding_of_allBindIds contract handler id hdup)

/-! ## Branch linear-balance completeness -/

theorem branchOuterBalanced_eq_false_of_live (state1 branch : HandlerCheck)
    (h : listEqNat (branchOuterLinearLive state1 branch) state1.linearLive = false) :
    branchOuterBalanced state1 branch = false := by
  simp [branchOuterBalanced, h]

theorem branchOuterBalanced_eq_false_of_consumed (state1 branch : HandlerCheck)
    (h : listEqNat (branchOuterLinearConsumed state1 branch) state1.linearConsumed = false) :
    branchOuterBalanced state1 branch = false := by
  simp [branchOuterBalanced, h]

theorem mem_branchLinearViolations_unbalanced (state1 branch : HandlerCheck)
    (label : String) (h : branchOuterBalanced state1 branch = false) :
    Violation.unbalancedBranchLinear state1.handler.name label ∈
      branchLinearViolations state1 branch label := by
  unfold branchLinearViolations
  dsimp only
  apply List.mem_append.mpr
  apply Or.inr
  simp [h]

theorem mem_checkStmt_ite_thenExtra (state1 : HandlerCheck)
    (thenExtra elseExtra : List Violation) (v : Violation)
    (hv : v ∈ thenExtra) :
    v ∈ (elseExtra ++ thenExtra).reverse ++ state1.violations := by
  simp [List.mem_append, List.mem_reverse, hv]

theorem mem_checkStmt_ite_elseExtra (state1 : HandlerCheck)
    (thenExtra elseExtra : List Violation) (v : Violation)
    (hv : v ∈ elseExtra) :
    v ∈ (elseExtra ++ thenExtra).reverse ++ state1.violations := by
  simp [List.mem_append, List.mem_reverse, hv]

theorem checkStmt_ite_unbalanced_then (state : HandlerCheck) (condition : Operand)
    (thenBody elseBody : List Stmt)
    (h : branchOuterBalanced (useOperand state condition)
      (checkStmts thenBody (useOperand state condition)) = false) :
    Violation.unbalancedBranchLinear state.handler.name "then" ∈
      (checkStmt state (.ite condition thenBody elseBody)).violations := by
  have hviol := mem_branchLinearViolations_unbalanced
    (useOperand state condition)
    (checkStmts thenBody (useOperand state condition)) "then" h
  have hname : (useOperand state condition).handler.name = state.handler.name := by
    rw [useOperand_handler]
  rw [hname] at hviol
  simp only [checkStmt]
  exact mem_checkStmt_ite_thenExtra (useOperand state condition) _ _ _ hviol

theorem checkStmt_ite_unbalanced_else (state : HandlerCheck) (condition : Operand)
    (thenBody elseBody : List Stmt)
    (h : branchOuterBalanced (useOperand state condition)
      (checkStmts elseBody (useOperand state condition)) = false) :
    Violation.unbalancedBranchLinear state.handler.name "else" ∈
      (checkStmt state (.ite condition thenBody elseBody)).violations := by
  have hviol := mem_branchLinearViolations_unbalanced
    (useOperand state condition)
    (checkStmts elseBody (useOperand state condition)) "else" h
  have hname : (useOperand state condition).handler.name = state.handler.name := by
    rw [useOperand_handler]
  rw [hname] at hviol
  simp only [checkStmt]
  exact mem_checkStmt_ite_elseExtra (useOperand state condition) _ _ _ hviol

theorem checkHandler_of_body_step_violation (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (stmt : Stmt) (v : Violation)
    (hbody : handler.body = pre ++ stmt :: post)
    (hv : v ∈ (checkStmt (pre.foldl checkStmt (handlerStart contract handler)) stmt).violations) :
    v ∈ checkHandler contract handler := by
  apply checkHandler_of_finalize_mem
  apply finalizeHandlerCheck_preserves_violations
  unfold handlerAfterSends
  apply foldl_checkSend_preserves_violations
  unfold handlerAfterBody
  rw [hbody]
  rw [List.foldl_append]
  simp only [List.foldl_cons]
  exact foldl_checkStmt_preserves_violations post _ v hv

theorem checkHandler_ite_unbalanced_then (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (h : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = false) :
    Violation.unbalancedBranchLinear handler.name "then" ∈ checkHandler contract handler := by
  apply checkHandler_of_body_step_violation contract handler pre post
    (.ite condition thenBody elseBody) _ hbody
  have hstateHandler : (pre.foldl checkStmt (handlerStart contract handler)).handler = handler := by
    rw [foldl_checkStmt_handler]
    simp [handlerStart]
  have hv := checkStmt_ite_unbalanced_then
    (pre.foldl checkStmt (handlerStart contract handler)) condition thenBody elseBody h
  simpa [hstateHandler] using hv

theorem checkHandler_ite_unbalanced_else (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (h : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = false) :
    Violation.unbalancedBranchLinear handler.name "else" ∈ checkHandler contract handler := by
  apply checkHandler_of_body_step_violation contract handler pre post
    (.ite condition thenBody elseBody) _ hbody
  have hstateHandler : (pre.foldl checkStmt (handlerStart contract handler)).handler = handler := by
    rw [foldl_checkStmt_handler]
    simp [handlerStart]
  have hv := checkStmt_ite_unbalanced_else
    (pre.foldl checkStmt (handlerStart contract handler)) condition thenBody elseBody h
  simpa [hstateHandler] using hv

theorem checkContract_rejects_ite_unbalanced_then (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt)
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (h : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = false) :
    Violation.unbalancedBranchLinear handler.name "then" ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_ite_unbalanced_then contract handler pre post condition thenBody elseBody hbody h)

theorem checkContract_rejects_ite_unbalanced_else (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt)
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (h : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = false) :
    Violation.unbalancedBranchLinear handler.name "else" ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_ite_unbalanced_else contract handler pre post condition thenBody elseBody hbody h)

/-! ## Branch-local linear-drop completeness -/

theorem mem_branchLinearViolations_dropped (state1 branch : HandlerCheck)
    (label : String) (id : Nat)
    (hlocal : id ∈ branchLocalIds state1 branch)
    (hlive : id ∈ branch.linearLive) :
    Violation.linearDropped state1.handler.name id ∈
      branchLinearViolations state1 branch label := by
  unfold branchLinearViolations
  dsimp only
  have hcont : branch.linearLive.contains id = true := List.contains_iff_mem.mpr hlive
  have hfilter : id ∈ (branchLocalIds state1 branch).filter
      (fun id => branch.linearLive.contains id) := by
    simp [List.mem_filter, hlocal, hcont, hlive]
  have hmap : Violation.linearDropped state1.handler.name id ∈
      ((branchLocalIds state1 branch).filter
        (fun id => branch.linearLive.contains id)).map
          (fun id => Violation.linearDropped state1.handler.name id) := by
    exact List.mem_map.mpr ⟨id, hfilter, rfl⟩
  apply List.mem_append.mpr
  apply Or.inl
  exact List.mem_append.mpr (Or.inr hmap)

theorem checkStmt_ite_local_linear_dropped_then (state : HandlerCheck) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hlocal : id ∈ branchLocalIds (useOperand state condition)
      (checkStmts thenBody (useOperand state condition)))
    (hlive : id ∈ (checkStmts thenBody (useOperand state condition)).linearLive) :
    Violation.linearDropped state.handler.name id ∈
      (checkStmt state (.ite condition thenBody elseBody)).violations := by
  have hviol := mem_branchLinearViolations_dropped
    (useOperand state condition)
    (checkStmts thenBody (useOperand state condition)) "then" id hlocal hlive
  have hname : (useOperand state condition).handler.name = state.handler.name := by
    rw [useOperand_handler]
  rw [hname] at hviol
  simp only [checkStmt]
  exact mem_checkStmt_ite_thenExtra (useOperand state condition) _ _ _ hviol

theorem checkStmt_ite_local_linear_dropped_else (state : HandlerCheck) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hlocal : id ∈ branchLocalIds (useOperand state condition)
      (checkStmts elseBody (useOperand state condition)))
    (hlive : id ∈ (checkStmts elseBody (useOperand state condition)).linearLive) :
    Violation.linearDropped state.handler.name id ∈
      (checkStmt state (.ite condition thenBody elseBody)).violations := by
  have hviol := mem_branchLinearViolations_dropped
    (useOperand state condition)
    (checkStmts elseBody (useOperand state condition)) "else" id hlocal hlive
  have hname : (useOperand state condition).handler.name = state.handler.name := by
    rw [useOperand_handler]
  rw [hname] at hviol
  simp only [checkStmt]
  exact mem_checkStmt_ite_elseExtra (useOperand state condition) _ _ _ hviol

theorem checkHandler_ite_local_linear_dropped_then (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt) (id : Nat)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)))
    (hlive : id ∈ (checkStmts thenBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive) :
    Violation.linearDropped handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_of_body_step_violation contract handler pre post
    (.ite condition thenBody elseBody) _ hbody
  have hstateHandler : (pre.foldl checkStmt (handlerStart contract handler)).handler = handler := by
    rw [foldl_checkStmt_handler]
    simp [handlerStart]
  have hv := checkStmt_ite_local_linear_dropped_then
    (pre.foldl checkStmt (handlerStart contract handler)) condition thenBody elseBody id hlocal hlive
  simpa [hstateHandler] using hv

theorem checkHandler_ite_local_linear_dropped_else (contract : CoreContract) (handler : Handler)
    (pre post : List Stmt) (condition : Operand) (thenBody elseBody : List Stmt) (id : Nat)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)))
    (hlive : id ∈ (checkStmts elseBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive) :
    Violation.linearDropped handler.name id ∈ checkHandler contract handler := by
  apply checkHandler_of_body_step_violation contract handler pre post
    (.ite condition thenBody elseBody) _ hbody
  have hstateHandler : (pre.foldl checkStmt (handlerStart contract handler)).handler = handler := by
    rw [foldl_checkStmt_handler]
    simp [handlerStart]
  have hv := checkStmt_ite_local_linear_dropped_else
    (pre.foldl checkStmt (handlerStart contract handler)) condition thenBody elseBody id hlocal hlive
  simpa [hstateHandler] using hv

theorem checkContract_rejects_ite_local_linear_dropped_then (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)))
    (hlive : id ∈ (checkStmts thenBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive) :
    Violation.linearDropped handler.name id ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_ite_local_linear_dropped_then contract handler pre post condition
      thenBody elseBody id hbody hlocal hlive)

theorem checkContract_rejects_ite_local_linear_dropped_else (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)))
    (hlive : id ∈ (checkStmts elseBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive) :
    Violation.linearDropped handler.name id ∈ checkContract contract :=
  checkContract_rejects_handler_violation contract handler _ hmem
    (checkHandler_ite_local_linear_dropped_else contract handler pre post condition
      thenBody elseBody id hbody hlocal hlive)

/-! ## Checker acceptance soundness -/

theorem checkContract_accepts_schema (contract : CoreContract)
    (h : checkContract contract = []) : contract.schema = "canvas.core.v1" := by
  by_cases hschema : contract.schema = "canvas.core.v1"
  · exact hschema
  · exfalso
    have hbne : (contract.schema != "canvas.core.v1") = true := by
      simpa [bne_iff_ne] using hschema
    have hmem := checkContract_rejects_unsupported_schema contract hbne
    rw [h] at hmem
    exact absurd hmem (by simp)

theorem checkContract_accepts_initial_state (contract : CoreContract)
    (h : checkContract contract = []) (state : String)
    (hinit : contract.initialState = some state) :
    isDeclaredState contract state = true := by
  cases hdecl : isDeclaredState contract state with
  | true => rfl
  | false =>
      have hmem := checkContract_rejects_undeclared_initial_state contract state hinit hdecl
      rw [h] at hmem
      exact absurd hmem (by simp)

theorem checkContract_accepts_storage_asset (contract : CoreContract)
    (h : checkContract contract = []) (field : StorageField) (asset : String)
    (hmem : field ∈ contract.storage) (hty : field.ty = .asset asset) :
    isDeclaredAsset contract asset = true := by
  cases hdecl : isDeclaredAsset contract asset with
  | true => rfl
  | false =>
      have hviol := checkContract_rejects_storage_undeclared_asset contract field asset hmem hty hdecl
      rw [h] at hviol
      exact absurd hviol (by simp)

theorem checkContract_accepts_no_handler_violation (contract : CoreContract)
    (handler : Handler) (v : Violation)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    v ∉ checkHandler contract handler := by
  intro hv
  have hc := checkContract_rejects_handler_violation contract handler v hmem hv
  rw [hcontract] at hc
  exact absurd hc (by simp)

theorem checkContract_accepts_handler (contract : CoreContract) (handler : Handler)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    checkHandler contract handler = [] := by
  rw [List.eq_nil_iff_forall_not_mem]
  intro v hv
  exact checkContract_accepts_no_handler_violation contract handler v hcontract hmem hv

theorem checkContract_accepts_handler_role (contract : CoreContract) (handler : Handler)
    (role : String) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) (hby : handler.«by» = .role role) :
    isDeclaredRole contract role = true := by
  cases hdecl : isDeclaredRole contract role with
  | true => rfl
  | false =>
      exact absurd (checkHandler_unknown_role contract handler role hby hdecl)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_handler_in_state (contract : CoreContract) (handler : Handler)
    (state : String) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) (hin : handler.inState = some state) :
    isDeclaredState contract state = true := by
  cases hdecl : isDeclaredState contract state with
  | true => rfl
  | false =>
      exact absurd (checkHandler_undeclared_in_state contract handler state hin hdecl)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_handler_next_state (contract : CoreContract) (handler : Handler)
    (state : String) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) (hnext : handler.nextState = some state) :
    isDeclaredState contract state = true := by
  cases hdecl : isDeclaredState contract state with
  | true => rfl
  | false =>
      exact absurd (checkHandler_undeclared_next_state contract handler state hnext hdecl)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_no_linear_dropped (contract : CoreContract) (handler : Handler)
    (id : Nat) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    id ∉ (handlerAfterSends contract handler).linearLive := by
  intro hlive
  exact absurd (checkHandler_linear_dropped contract handler id hlive)
    (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_handler_no_linear_live (contract : CoreContract)
    (handler : Handler) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    (handlerAfterSends contract handler).linearLive = [] := by
  rw [List.eq_nil_iff_forall_not_mem]
  intro id hid
  exact checkContract_accepts_no_linear_dropped contract handler id hcontract hmem hid

theorem checkContract_accepts_handler_send_effect (contract : CoreContract)
    (handler : Handler) (send : SendMessage)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) (hsend : send ∈ handler.sends) :
    usesSend handler send.route = true := by
  cases huse : usesSend handler send.route with
  | true => rfl
  | false =>
      exact absurd (checkHandler_send_missing_effect contract handler send hsend huse)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_handler_send_asset (contract : CoreContract)
    (handler : Handler) (send : SendMessage) (transfer : AssetTransfer)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) (hsend : send ∈ handler.sends)
    (hval : send.value = some transfer) :
    isDeclaredAsset contract transfer.asset = true := by
  cases hdecl : isDeclaredAsset contract transfer.asset with
  | true => rfl
  | false =>
      exact absurd
        (checkHandler_send_undeclared_asset contract handler send transfer hsend hval hdecl)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_no_duplicate_binding_ids (contract : CoreContract)
    (handler : Handler) (id : Nat) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    id ∉ duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) []) := by
  intro hdup
  exact absurd (checkHandler_duplicate_binding_of_allBindIds contract handler id hdup)
    (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_handler_no_duplicate_bindings (contract : CoreContract)
    (handler : Handler) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) []) = [] := by
  rw [List.eq_nil_iff_forall_not_mem]
  intro id hid
  exact checkContract_accepts_no_duplicate_binding_ids contract handler id hcontract hmem hid

theorem checkContract_accepts_ite_balanced_then (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post) :
    branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = true := by
  cases hbal : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) with
  | true => rfl
  | false =>
      exact absurd
        (checkHandler_ite_unbalanced_then contract handler pre post condition
          thenBody elseBody hbody hbal)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_ite_balanced_else (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post) :
    branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) = true := by
  cases hbal : branchOuterBalanced
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)) with
  | true => rfl
  | false =>
      exact absurd
        (checkHandler_ite_unbalanced_else contract handler pre post condition
          thenBody elseBody hbody hbal)
        (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_ite_no_local_linear_dropped_then (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts thenBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition))) :
    id ∉ (checkStmts thenBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive := by
  intro hlive
  exact absurd
    (checkHandler_ite_local_linear_dropped_then contract handler pre post condition
      thenBody elseBody id hbody hlocal hlive)
    (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_ite_no_local_linear_dropped_else (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (condition : Operand)
    (thenBody elseBody : List Stmt) (id : Nat)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ .ite condition thenBody elseBody :: post)
    (hlocal : id ∈ branchLocalIds
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)
      (checkStmts elseBody
        (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition))) :
    id ∉ (checkStmts elseBody
      (useOperand (pre.foldl checkStmt (handlerStart contract handler)) condition)).linearLive := by
  intro hlive
  exact absurd
    (checkHandler_ite_local_linear_dropped_else contract handler pre post condition
      thenBody elseBody id hbody hlocal hlive)
    (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_no_body_step_violation (contract : CoreContract)
    (handler : Handler) (pre post : List Stmt) (stmt : Stmt) (v : Violation)
    (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers)
    (hbody : handler.body = pre ++ stmt :: post) :
    v ∉ (checkStmt (pre.foldl checkStmt (handlerStart contract handler)) stmt).violations := by
  intro hv
  exact absurd
    (checkHandler_of_body_step_violation contract handler pre post stmt v hbody hv)
    (checkContract_accepts_no_handler_violation contract handler _ hcontract hmem)

theorem checkContract_accepts_core_invariants (contract : CoreContract)
    (h : checkContract contract = []) :
    contract.schema = "canvas.core.v1" ∧
    (∀ state, contract.initialState = some state → isDeclaredState contract state = true) ∧
    (∀ (field : StorageField) (asset : String), field ∈ contract.storage →
      field.ty = .asset asset → isDeclaredAsset contract asset = true) ∧
    (∀ handler ∈ contract.handlers, checkHandler contract handler = []) := by
  exact ⟨checkContract_accepts_schema contract h,
    fun state hinit => checkContract_accepts_initial_state contract h state hinit,
    fun field asset hmem hty => checkContract_accepts_storage_asset contract h field asset hmem hty,
    fun handler hmem => checkContract_accepts_handler contract handler h hmem⟩

theorem checkContract_accepts_handler_invariants (contract : CoreContract)
    (handler : Handler) (hcontract : checkContract contract = [])
    (hmem : handler ∈ contract.handlers) :
    (∀ (role : String), handler.«by» = .role role → isDeclaredRole contract role = true) ∧
    (∀ state, handler.inState = some state → isDeclaredState contract state = true) ∧
    (∀ state, handler.nextState = some state → isDeclaredState contract state = true) ∧
    (handlerAfterSends contract handler).linearLive = [] ∧
    (∀ send ∈ handler.sends, usesSend handler send.route = true) ∧
    (∀ (send : SendMessage) (transfer : AssetTransfer), send ∈ handler.sends →
      send.value = some transfer → isDeclaredAsset contract transfer.asset = true) ∧
    duplicateNatIds
      (handler.body.foldl (fun acc stmt => acc ++ stmtBindIds stmt) []) = [] := by
  exact ⟨fun role hby => checkContract_accepts_handler_role contract handler role hcontract hmem hby,
    fun state hin => checkContract_accepts_handler_in_state contract handler state hcontract hmem hin,
    fun state hnext => checkContract_accepts_handler_next_state contract handler state hcontract hmem hnext,
    checkContract_accepts_handler_no_linear_live contract handler hcontract hmem,
    fun send hsend => checkContract_accepts_handler_send_effect contract handler send hcontract hmem hsend,
    fun send transfer hsend hval =>
      checkContract_accepts_handler_send_asset contract handler send transfer hcontract hmem hsend hval,
    checkContract_accepts_handler_no_duplicate_bindings contract handler hcontract hmem⟩

/-! ## Duplicate handler/storage-name completeness and soundness -/

private def dupNameStep (seenAndDups : List String × List String) (name : String) :
    List String × List String :=
  let (seen, dups) := seenAndDups
  if seen.contains name then (seen, name :: dups) else (name :: seen, dups)

private theorem dupNameStep_seen_subset (acc : List String × List String)
    (name x : String) (hx : x ∈ acc.1) : x ∈ (dupNameStep acc name).1 := by
  rcases acc with ⟨seen, dups⟩
  simp only [dupNameStep]
  split
  · exact hx
  · exact List.mem_cons.mpr (Or.inr hx)

private theorem fold_dupNameStep_seen_subset (names : List String)
    (acc : List String × List String) (x : String) (hx : x ∈ acc.1) :
    x ∈ (names.foldl dupNameStep acc).1 := by
  induction names generalizing acc with
  | nil => exact hx
  | cons name rest ih =>
      simp only [List.foldl_cons]
      exact ih (dupNameStep acc name) (dupNameStep_seen_subset acc name x hx)

private theorem dupNameStep_seen_self (acc : List String × List String) (name : String) :
    name ∈ (dupNameStep acc name).1 := by
  rcases acc with ⟨seen, dups⟩
  simp only [dupNameStep]
  split
  · rename_i h
    exact List.contains_iff_mem.mp h
  · exact List.mem_cons.mpr (Or.inl rfl)

private theorem fold_dupNameStep_dups_subset (names : List String)
    (acc : List String × List String) (x : String) (hx : x ∈ acc.2) :
    x ∈ (names.foldl dupNameStep acc).2 := by
  induction names generalizing acc with
  | nil => exact hx
  | cons name rest ih =>
      simp only [List.foldl_cons]
      apply ih
      rcases acc with ⟨seen, dups⟩
      simp only [dupNameStep]
      split
      · exact List.mem_cons.mpr (Or.inr hx)
      · exact hx

private theorem fold_dupNameStep_dups_of_mem_seen (names : List String)
    (acc : List String × List String) (x : String)
    (hseen : x ∈ acc.1) (hmem : x ∈ names) :
    x ∈ (names.foldl dupNameStep acc).2 := by
  induction names generalizing acc with
  | nil => simp at hmem
  | cons name rest ih =>
      simp only [List.foldl_cons]
      rcases List.mem_cons.mp hmem with rfl | htail
      · rcases acc with ⟨seen, dups⟩
        have hcont : seen.contains x = true := List.contains_iff_mem.mpr hseen
        simp only [dupNameStep, hcont]
        apply fold_dupNameStep_dups_subset
        exact List.mem_cons.mpr (Or.inl rfl)
      · exact ih (dupNameStep acc name) (dupNameStep_seen_subset acc name x hseen) htail

theorem duplicateNames_mem_of_occurs_twice (pre mid post : List String) (name : String) :
    name ∈ duplicateNames (pre ++ name :: (mid ++ name :: post)) := by
  let acc0 := pre.foldl dupNameStep ([], [])
  have hfold :
      (pre ++ name :: (mid ++ name :: post)).foldl dupNameStep ([], []) =
        (name :: (mid ++ name :: post)).foldl dupNameStep acc0 := by
    rw [List.foldl_append]
  have htail : name ∈ mid ++ name :: post := by
    simp
  have hdups : name ∈ ((mid ++ name :: post).foldl dupNameStep (dupNameStep acc0 name)).2 :=
    fold_dupNameStep_dups_of_mem_seen (mid ++ name :: post) (dupNameStep acc0 name) name
      (dupNameStep_seen_self acc0 name) htail
  change name ∈ (((pre ++ name :: (mid ++ name :: post)).foldl dupNameStep ([], [])).2.reverse)
  rw [hfold]
  simp only [List.foldl_cons]
  rw [List.mem_reverse]
  exact hdups

private def OccursTwice (name : String) (names : List String) : Prop :=
  ∃ pre mid post, names = pre ++ name :: (mid ++ name :: post)

private theorem fold_dupNameStep_sound (suffix : List String)
    (pref seen dups : List String)
    (hseen : ∀ x, x ∈ seen → x ∈ pref)
    (hdups : ∀ x, x ∈ dups → OccursTwice x (pref ++ suffix)) :
    ∀ x, x ∈ (suffix.foldl dupNameStep (seen, dups)).2 →
      OccursTwice x (pref ++ suffix) := by
  induction suffix generalizing pref seen dups with
  | nil =>
      intro x hx
      exact hdups x (by simpa using hx)
  | cons head tail ih =>
      intro x hx
      simp only [List.foldl_cons] at hx
      have hseen' : ∀ y, y ∈ (dupNameStep (seen, dups) head).1 →
          y ∈ pref ++ [head] := by
        intro y hy
        simp only [dupNameStep] at hy
        split at hy
        · exact List.mem_append.mpr (Or.inl (hseen y hy))
        · rcases List.mem_cons.mp hy with rfl | hmem
          · exact List.mem_append.mpr (Or.inr (by simp))
          · exact List.mem_append.mpr (Or.inl (hseen y hmem))
      have hdups' : ∀ y, y ∈ (dupNameStep (seen, dups) head).2 →
          OccursTwice y ((pref ++ [head]) ++ tail) := by
        intro y hy
        simp only [dupNameStep] at hy
        split at hy
        · rename_i hcont
          rcases List.mem_cons.mp hy with rfl | hmem
          · have hheadSeen : y ∈ seen := List.contains_iff_mem.mp hcont
            have hheadPrefix : y ∈ pref := hseen y hheadSeen
            rcases List.append_of_mem hheadPrefix with ⟨pre, post, hpre⟩
            refine ⟨pre, post, tail, ?_⟩
            simp [hpre, List.append_assoc]
          · rcases hdups y hmem with ⟨pre, mid, post, heq⟩
            refine ⟨pre, mid, post, ?_⟩
            rw [← heq]
            simp [List.append_assoc]
        · rcases hdups y hy with ⟨pre, mid, post, heq⟩
          refine ⟨pre, mid, post, ?_⟩
          rw [← heq]
          simp [List.append_assoc]
      have hx' := ih (pref ++ [head])
        (dupNameStep (seen, dups) head).1
        (dupNameStep (seen, dups) head).2 hseen' hdups' x hx
      simpa [List.append_assoc] using hx'

theorem duplicateNames_sound (names : List String) (name : String)
    (h : name ∈ duplicateNames names) :
    ∃ pre mid post, names = pre ++ name :: (mid ++ name :: post) := by
  change name ∈ ((names.foldl dupNameStep ([], [])).2.reverse) at h
  rw [List.mem_reverse] at h
  have hfold := fold_dupNameStep_sound names [] [] []
    (by intro x hx; simp at hx)
    (by intro x hx; simp at hx)
    name h
  simpa [OccursTwice] using hfold

theorem checkContract_rejects_duplicate_handler_name_in_names (contract : CoreContract)
    (name : String)
    (hdup : name ∈ duplicateNames (contract.handlers.map (fun handler => handler.name))) :
    Violation.duplicateHandler name ∈ checkContract contract := by
  have hmap : Violation.duplicateHandler name ∈
      (duplicateNames (contract.handlers.map (fun handler => handler.name))).map
        (fun name => Violation.duplicateHandler name) :=
    List.mem_map.mpr ⟨name, hdup, rfl⟩
  unfold checkContract
  simp only [List.mem_append]
  simp [hmap]

theorem checkContract_rejects_duplicate_handler_names (contract : CoreContract)
    (pre mid post : List Handler) (first second : Handler)
    (hhandlers : contract.handlers = pre ++ first :: (mid ++ second :: post))
    (hname : first.name = second.name) :
    Violation.duplicateHandler first.name ∈ checkContract contract := by
  apply checkContract_rejects_duplicate_handler_name_in_names
  have hnames : contract.handlers.map (fun handler => handler.name) =
      pre.map (fun handler => handler.name) ++ first.name ::
        (mid.map (fun handler => handler.name) ++ first.name ::
          post.map (fun handler => handler.name)) := by
    rw [hhandlers]
    simp only [List.map_append, List.map_cons]
    rw [← hname]
  rw [hnames]
  exact duplicateNames_mem_of_occurs_twice _ _ _ first.name

theorem checkContract_rejects_duplicate_storage_name_in_names (contract : CoreContract)
    (name : String)
    (hdup : name ∈ duplicateNames (contract.storage.map (fun field => field.name))) :
    Violation.duplicateStorageField name ∈ checkContract contract := by
  have hmap : Violation.duplicateStorageField name ∈
      (duplicateNames (contract.storage.map (fun field => field.name))).map
        (fun name => Violation.duplicateStorageField name) :=
    List.mem_map.mpr ⟨name, hdup, rfl⟩
  unfold checkContract
  simp only [List.mem_append]
  simp [hmap]

theorem checkContract_rejects_duplicate_storage_field_names (contract : CoreContract)
    (pre mid post : List StorageField) (first second : StorageField)
    (hstorage : contract.storage = pre ++ first :: (mid ++ second :: post))
    (hname : first.name = second.name) :
    Violation.duplicateStorageField first.name ∈ checkContract contract := by
  apply checkContract_rejects_duplicate_storage_name_in_names
  have hnames : contract.storage.map (fun field => field.name) =
      pre.map (fun field => field.name) ++ first.name ::
        (mid.map (fun field => field.name) ++ first.name ::
          post.map (fun field => field.name)) := by
    rw [hstorage]
    simp only [List.map_append, List.map_cons]
    rw [← hname]
  rw [hnames]
  exact duplicateNames_mem_of_occurs_twice _ _ _ first.name

theorem checkContract_accepts_no_duplicate_handler_names (contract : CoreContract)
    (h : checkContract contract = []) :
    duplicateNames (contract.handlers.map (fun handler => handler.name)) = [] := by
  rw [List.eq_nil_iff_forall_not_mem]
  intro name hdup
  have hv := checkContract_rejects_duplicate_handler_name_in_names contract name hdup
  rw [h] at hv
  exact absurd hv (by simp)

theorem checkContract_accepts_no_duplicate_storage_names (contract : CoreContract)
    (h : checkContract contract = []) :
    duplicateNames (contract.storage.map (fun field => field.name)) = [] := by
  rw [List.eq_nil_iff_forall_not_mem]
  intro name hdup
  have hv := checkContract_rejects_duplicate_storage_name_in_names contract name hdup
  rw [h] at hv
  exact absurd hv (by simp)

theorem checkContract_accepts_handler_names_distinct (contract : CoreContract)
    (h : checkContract contract = []) (pre mid post : List Handler)
    (first second : Handler)
    (hhandlers : contract.handlers = pre ++ first :: (mid ++ second :: post))
    (hname : first.name = second.name) : False := by
  have hv := checkContract_rejects_duplicate_handler_names contract pre mid post first second hhandlers hname
  rw [h] at hv
  exact absurd hv (by simp)

theorem checkContract_accepts_storage_names_distinct (contract : CoreContract)
    (h : checkContract contract = []) (pre mid post : List StorageField)
    (first second : StorageField)
    (hstorage : contract.storage = pre ++ first :: (mid ++ second :: post))
    (hname : first.name = second.name) : False := by
  have hv := checkContract_rejects_duplicate_storage_field_names contract pre mid post first second hstorage hname
  rw [h] at hv
  exact absurd hv (by simp)

/-! ## Expression/operand checker completeness -/

theorem useOperand_param_out_of_range (state : HandlerCheck) (index : Nat)
    (h : ¬ index < state.handler.params.length) :
    Violation.paramOutOfRange state.handler.name index ∈
      (useOperand state (.param index)).violations := by
  simp [useOperand, h, addViolation]

theorem useOperand_missing_value (state : HandlerCheck) (id : Nat)
    (hfind : state.bound.find? (fun entry => entry.1 == id) = none) :
    Violation.missingValue state.handler.name id ∈
      (useOperand state (.var id)).violations := by
  simp [useOperand, hfind, addViolation]

theorem useOperand_missing_value_linear (state : HandlerCheck) (id bid : Nat)
    (hfind : state.bound.find? (fun entry => entry.1 == id) = some (bid, true))
    (hnotlive : id ∉ state.linearLive) (hnotcons : id ∉ state.linearConsumed) :
    Violation.missingValue state.handler.name id ∈
      (useOperand state (.var id)).violations := by
  simp [useOperand, hfind, hnotlive, hnotcons, addViolation]

theorem checkExpr_param_out_of_range (state : HandlerCheck) (index : Nat)
    (h : ¬ index < state.handler.params.length) :
    Violation.paramOutOfRange state.handler.name index ∈
      (checkExpr state (.param index)).violations := by
  simp [checkExpr, h, addViolation]

theorem checkExpr_assetMint_undeclared_asset (state : HandlerCheck)
    (asset cap : String) (amount : Operand)
    (hdecl : isDeclaredAsset state.contract asset = false) :
    Violation.undeclaredAsset state.handler.name asset ∈
      (checkExpr state (.assetMint asset cap amount)).violations := by
  simp only [checkExpr]
  apply useOperand_preserves_violations
  by_cases hcap : cap ∈ state.capabilities <;>
    simp [hcap, hdecl, addViolation]

theorem checkExpr_assetMint_capability_not_granted (state : HandlerCheck)
    (asset cap : String) (amount : Operand)
    (hcap : state.capabilities.contains cap = false) :
    Violation.capabilityNotGranted state.handler.name cap ∈
      (checkExpr state (.assetMint asset cap amount)).violations := by
  have hcapNot : ¬ cap ∈ state.capabilities := by
    intro hm
    have hcont : state.capabilities.contains cap = true := List.contains_iff_mem.mpr hm
    rw [hcap] at hcont
    cases hcont
  simp only [checkExpr]
  apply useOperand_preserves_violations
  by_cases hasset : isDeclaredAsset state.contract asset = true <;>
    simp [hasset, hcapNot, addViolation]

theorem checkExpr_assetMerge_undeclared_asset (state : HandlerCheck)
    (asset : String) (left right : Operand)
    (hdecl : isDeclaredAsset state.contract asset = false) :
    Violation.undeclaredAsset state.handler.name asset ∈
      (checkExpr state (.assetMerge asset left right)).violations := by
  simp only [checkExpr]
  apply useOperand_preserves_violations
  apply useOperand_preserves_violations
  simp [hdecl, addViolation]

theorem checkExpr_assetBurn_undeclared_asset (state : HandlerCheck)
    (asset cap : String) (value : Operand)
    (hdecl : isDeclaredAsset state.contract asset = false) :
    Violation.undeclaredAsset state.handler.name asset ∈
      (checkExpr state (.assetBurn asset cap value)).violations := by
  simp only [checkExpr]
  apply useOperand_preserves_violations
  by_cases hcap : cap ∈ state.capabilities <;>
    simp [hcap, hdecl, addViolation]

theorem checkExpr_assetBurn_capability_not_granted (state : HandlerCheck)
    (asset cap : String) (value : Operand)
    (hcap : state.capabilities.contains cap = false) :
    Violation.capabilityNotGranted state.handler.name cap ∈
      (checkExpr state (.assetBurn asset cap value)).violations := by
  have hcapNot : ¬ cap ∈ state.capabilities := by
    intro hm
    have hcont : state.capabilities.contains cap = true := List.contains_iff_mem.mpr hm
    rw [hcap] at hcont
    cases hcont
  simp only [checkExpr]
  apply useOperand_preserves_violations
  by_cases hasset : isDeclaredAsset state.contract asset = true <;>
    simp [hasset, hcapNot, addViolation]

end CanvasCore
