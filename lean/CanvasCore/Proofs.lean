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
              change Except.ok (Value.unit, f) = Except.ok (value, frame') at h
              cases h
              rfl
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
      simp [hrecip, bind, Except.bind] at h
      cases hsvalue : send.value with
      | none =>
          simp [hsvalue] at h
          cases h
          simp [p1.1, p1.2.1, p1.2.2.1, p1.2.2.2.1, p1.2.2.2.2.1]
      | some transfer =>
          simp [hsvalue] at h
          cases hval : evalOperand frame1 transfer.amount with
          | error e => simp [hval] at h
          | ok vpair =>
              rcases vpair with ⟨amountValue, frame2⟩
              have p2 := evalOperand_preserves_world frame1 transfer.amount amountValue frame2 hval
              simp [hval] at h
              cases amountValue with
              | uint amount =>
                  cases h
                  simp [p2.1, p1.1, p2.2.1, p1.2.1, p2.2.2.1, p1.2.2.1,
                        p2.2.2.2.1, p1.2.2.2.1, p2.2.2.2.2.1, p1.2.2.2.2.1]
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
      value = .uint n ∧ frame' = frame1 := by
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
          dsimp at h
          change Except.ok (Value.uint n, frame1) = Except.ok (value, frame') at h
          simp only [Except.ok.injEq, Prod.mk.injEq] at h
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
      simp [hrec, bind, Except.bind] at h
      have p1 := evalOperand_preserves_world frame send.recipient recipient frame1 hrec
      cases hsvalue : send.value with
      | none =>
          simp [hsvalue] at h
          cases h
          exact ⟨[{ route := send.route, recipient := recipient, asset := none, amount := none }],
            by simp [p1.2.2.2.2.2]⟩
      | some transfer =>
          simp [hsvalue] at h
          cases hamount : evalOperand frame1 transfer.amount with
          | error e => simp [hamount] at h
          | ok apair =>
              rcases apair with ⟨amountValue, frame2⟩
              simp [hamount] at h
              cases amountValue with
              | uint amount =>
                  simp at h
                  cases h
                  have p2 := evalOperand_preserves_world frame1 transfer.amount
                    (.uint amount) frame2 hamount
                  refine ⟨[{ route := send.route, recipient := recipient, asset := some transfer.asset, amount := some amount }], ?_⟩
                  simp [p2.2.2.2.2.2, p1.2.2.2.2.2]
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

end CanvasCore
