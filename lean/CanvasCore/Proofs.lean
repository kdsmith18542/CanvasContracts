import CanvasCore.Semantics

/-!
# Core rule proofs

Checked facts about the executable CoreIR semantics in `CanvasCore.Semantics`.
The full type-soundness / asset-conservation / effect-honesty development is
still future work; these lemmas prove the access-control and capability core
rules that back `by` guards, `Asset.mint` and `Asset.burn`, plus the fact that
message evaluation (`execSend`/`execSends`) cannot touch storage or typestate.
-/

namespace CanvasCore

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

end CanvasCore
