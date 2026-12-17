import CanvasCore.Conservation
import CanvasCore.Proofs

/-!
# Asset conservation for whole handlers

Builds on `CanvasCore.Conservation` to prove that a handler accepted by the
asset check (`handlerAssetCheck`) conserves every asset: after the body and the
sends run, for each asset

  storage total + queued send amounts + burned = storage total before + minted

where `minted`/`burned` record the capability-gated `assetMint`/`assetBurn`
expressions that ran. Storage must start with unique keys per map and the
contract's storage field names must be unique.
-/

namespace CanvasCore

/-! ## Storage well-formedness -/

def StorageWf (storage : Storage) : Prop :=
  ∀ map, UniqueEntryKeys (getMapEntries storage map)

theorem uniqueEntryKeys_of_forall_ne (key : List UInt8) (value : Value)
    (rest : StorageEntries) (habsent : ∀ entry ∈ rest, entry.1 ≠ key)
    (hrest : UniqueEntryKeys rest) : UniqueEntryKeys ((key, value) :: rest) :=
  ⟨habsent, hrest⟩

theorem uniqueEntryKeys_filter (entries : StorageEntries) (p : List UInt8 × Value → Bool)
    (h : UniqueEntryKeys entries) : UniqueEntryKeys (entries.filter p) := by
  induction entries with
  | nil => simp [UniqueEntryKeys]
  | cons head rest ih =>
      rcases head with ⟨key, value⟩
      have hrest := ih h.2
      by_cases hp : p (key, value) = true
      · rw [List.filter_cons_of_pos hp]
        refine ⟨?_, hrest⟩
        intro entry hmem
        exact h.1 entry (List.mem_filter.mp hmem).1
      · rw [List.filter_cons_of_neg hp]
        exact hrest

theorem uniqueEntryKeys_removeStored (entries : StorageEntries) (key : List UInt8)
    (h : UniqueEntryKeys entries) : UniqueEntryKeys (removeStored entries key) :=
  uniqueEntryKeys_filter entries _ h

theorem uniqueEntryKeys_append_new (entries : StorageEntries) (key : List UInt8)
    (value : Value) (h : UniqueEntryKeys entries)
    (habsent : ∀ entry ∈ entries, entry.1 ≠ key) :
    UniqueEntryKeys (entries ++ [(key, value)]) := by
  induction entries with
  | nil => simp [UniqueEntryKeys]
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      have hhead : headKey ≠ key := habsent (headKey, headValue) (by simp)
      refine ⟨?_, ih h.2 (fun entry hmem => habsent entry (List.mem_cons_of_mem _ hmem))⟩
      intro entry hmem
      rcases List.mem_append.mp hmem with hin | hin
      · exact h.1 entry hin
      · simp at hin
        subst hin
        exact fun heq => hhead heq.symm

theorem uniqueEntryKeys_map_keys (entries : StorageEntries)
    (f : List UInt8 × Value → List UInt8 × Value) (hf : ∀ entry, (f entry).1 = entry.1)
    (h : UniqueEntryKeys entries) : UniqueEntryKeys (entries.map f) := by
  induction entries with
  | nil => simp [UniqueEntryKeys]
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      simp only [List.map_cons]
      have hhead := hf (headKey, headValue)
      revert hhead
      generalize f (headKey, headValue) = image
      rcases image with ⟨imageKey, imageValue⟩
      intro hhead
      simp only at hhead
      subst hhead
      refine ⟨?_, ih h.2⟩
      intro entry hmem
      rcases List.mem_map.mp hmem with ⟨orig, horig, hentry⟩
      rw [← hentry, hf orig]
      exact h.1 orig horig

theorem uniqueEntryKeys_map_same_keys (entries : StorageEntries) (key : List UInt8)
    (value : Value) (h : UniqueEntryKeys entries) :
    UniqueEntryKeys
      (entries.map (fun entry => if entry.1 == key then (key, value) else entry)) := by
  apply uniqueEntryKeys_map_keys entries _ _ h
  intro entry
  by_cases hk : entry.1 = key
  · have htrue : (entry.1 == key) = true := beq_iff_eq.mpr hk
    simp only [htrue, ite_true]
    exact hk.symm
  · have hfalse : (entry.1 == key) = false := beq_eq_false_iff_ne.mpr hk
    simp only [hfalse]
    rfl

theorem uniqueEntryKeys_putStored (entries : StorageEntries) (key : List UInt8)
    (value : Value) (h : UniqueEntryKeys entries) :
    UniqueEntryKeys (putStored entries key value) := by
  unfold putStored
  by_cases hany : entries.any (fun entry => entry.1 == key) = true
  · rw [if_pos hany]
    exact uniqueEntryKeys_map_same_keys entries key value h
  · rw [if_neg hany]
    apply uniqueEntryKeys_append_new entries key value h
    intro entry hmem heq
    apply hany
    exact List.any_eq_true.mpr ⟨entry, hmem, beq_iff_eq.mpr heq⟩

theorem storageWf_setMapEntries (storage : Storage) (map : String)
    (entries : StorageEntries) (hwf : StorageWf storage)
    (hentries : UniqueEntryKeys entries) :
    StorageWf (setMapEntries storage map entries) := by
  intro other
  by_cases hother : other = map
  · subst hother
    rw [getMapEntries_setMapEntries_same]
    exact hentries
  · rw [getMapEntries_setMapEntries_ne storage map other entries hother]
    exact hwf other

/-! ## Asset maps -/

theorem find?_name_none_any_false (fields : List StorageField) (map asset : String)
    (h : fields.find? (fun field => field.name == map) = none) :
    fields.any (fun field => field.name == map && fieldIsAsset field asset) = false := by
  induction fields with
  | nil => rfl
  | cons field rest ih =>
      by_cases hname : (field.name == map) = true
      · simp [List.find?, hname] at h
      · have hfalse : (field.name == map) = false := by simpa using hname
        simp only [List.find?, hfalse] at h
        simp [List.any, hfalse, ih h]

theorem any_asset_rest_false (rest : List StorageField) (map asset : String)
    (hname : ∀ other ∈ rest, other.name ≠ map) :
    rest.any (fun field => field.name == map && fieldIsAsset field asset) = false := by
  apply List.any_eq_false.mpr
  intro other hmem
  have hne := hname other hmem
  have hfalse : (other.name == map) = false := beq_eq_false_iff_ne.mpr hne
  simp [hfalse]

/-- The asset maps that hold `asset` are exactly the one `contractMapAsset?`
names, when field names are unique. -/
theorem any_asset_eq_contractMapAsset (contract : CoreContract) (map asset : String)
    (huniq : UniqueFieldNames contract.storage) :
    contract.storage.any (fun field => field.name == map && fieldIsAsset field asset)
      = (contractMapAsset? contract map == some asset) := by
  unfold contractMapAsset?
  generalize contract.storage = fields at huniq ⊢
  induction fields with
  | nil => simp
  | cons field rest ih =>
      by_cases hname : (field.name == map) = true
      · have hnameEq : field.name = map := beq_iff_eq.mp hname
        have hrestFalse := any_asset_rest_false rest map asset
          (fun other hmem => by rw [← hnameEq]; exact huniq.1 other hmem)
        simp only [List.any_cons, List.find?, hname, Bool.true_and, hrestFalse,
          Bool.or_false]
        unfold fieldIsAsset
        cases hty : field.ty with
        | map key value bound =>
            cases value <;> simp
        | _ => simp
      · have hfalse : (field.name == map) = false := by simpa using hname
        simp only [List.any_cons, List.find?, hfalse, Bool.false_and, Bool.false_or]
        exact ih huniq.2

theorem contractMapAsset_mapValueType (contract : CoreContract) (map asset : String)
    (h : contractMapAsset? contract map = some asset) :
    mapValueType contract map = some (.asset asset) := by
  unfold contractMapAsset? at h
  unfold mapValueType
  cases hfind : contract.storage.find? (fun field => field.name == map) with
  | none => rw [hfind] at h; cases h
  | some field =>
      rw [hfind] at h
      simp only at h ⊢
      cases hty : field.ty with
      | map key value bound =>
          rw [hty] at h
          cases value <;> simp at h
          subst h
          rfl
      | _ => rw [hty] at h; cases h

/-- Storage asset totals after replacing one map's entries. -/
theorem storageAssetTotal_set (contract : CoreContract) (asset map : String)
    (storage : Storage) (entries : StorageEntries)
    (huniq : UniqueFieldNames contract.storage) :
    storageAssetTotal contract asset (setMapEntries storage map entries)
      + (if contractMapAsset? contract map == some asset then
          mapAssetTotal (getMapEntries storage map) else 0)
    = storageAssetTotal contract asset storage
      + (if contractMapAsset? contract map == some asset then mapAssetTotal entries else 0) := by
  have hany := any_asset_eq_contractMapAsset contract map asset huniq
  by_cases hsome : (contractMapAsset? contract map == some asset) = true
  · rw [hsome] at hany
    simp only [hsome, ite_true]
    exact storageAssetTotal_setMapEntries_same_asset contract asset map storage entries huniq hany
  · have hfalse : (contractMapAsset? contract map == some asset) = false := by
      simpa using hsome
    rw [hfalse] at hany
    simp only [hfalse]
    simp only [Bool.false_eq_true, ite_false, Nat.add_zero]
    exact storageAssetTotal_setMapEntries_absent contract asset map storage entries huniq hany

/-! ## Operand evaluation only drops live ids -/

theorem evalOperand_shape (frame frame' : Frame) (op : Operand) (value : Value)
    (h : evalOperand frame op = .ok (value, frame')) :
    frame'.contract = frame.contract ∧ frame'.handler = frame.handler ∧
    frame'.storage = frame.storage ∧ frame'.minted = frame.minted ∧
    frame'.burned = frame.burned ∧
    (∀ id ∈ frame'.linearLive, id ∈ frame.linearLive) := by
  cases op with
  | lit literal =>
      obtain ⟨_, hframe⟩ := evalOperand_lit_frame frame literal value frame' h
      subst hframe
      exact ⟨rfl, rfl, rfl, rfl, rfl, fun _ hid => hid⟩
  | param index =>
      obtain ⟨_, _, _, hframe⟩ := evalOperand_param_frame frame index value frame' h
      subst hframe
      exact ⟨rfl, rfl, rfl, rfl, rfl, fun _ hid => hid⟩
  | var id =>
      by_cases hlive : id ∈ frame.linearLive
      · obtain ⟨_, _, _, hframe⟩ := evalOperand_var_live_frame frame id value frame' hlive h
        subst hframe
        exact ⟨rfl, rfl, rfl, rfl, rfl, fun _ hid => (List.mem_filter.mp hid).1⟩
      · obtain ⟨_, _, _, hframe⟩ := evalOperand_var_not_live_ok frame id value frame' hlive h
        subst hframe
        exact ⟨rfl, rfl, rfl, rfl, rfl, fun _ hid => hid⟩

/-- A step that only reads untagged operands. -/
def ClearStep (st : AssetState) (frame frame' : Frame) : Prop :=
  AssetStep st frame frame' ∧ frame'.handler = frame.handler ∧
  (∀ id ∈ frame'.linearLive, id ∈ frame.linearLive)

theorem ClearStep.refl (st : AssetState) (frame : Frame) (hmatch : LiveMatch st frame) :
    ClearStep st frame frame :=
  ⟨⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hmatch.1, fun _ => rfl, hmatch⟩,
    rfl, fun _ hid => hid⟩

theorem ClearStep.trans {st : AssetState} {a b c : Frame}
    (hab : ClearStep st a b) (hbc : ClearStep st b c) : ClearStep st a c :=
  ⟨hab.1.trans hbc.1, hbc.2.1.trans hab.2.1, fun id hid => hab.2.2 id (hbc.2.2 id hid)⟩

theorem ClearStep.matches {st : AssetState} {a b : Frame} (h : ClearStep st a b) :
    LiveMatch st b :=
  h.1.2.2.2.2.2.2.2.2.2.2.2

theorem clearTag_none {tags : AssetTags} {op : Operand} (h : clearTag tags op = true) :
    operandTag tags op = none := by
  unfold clearTag at h
  exact Option.isNone_iff_eq_none.mp h

theorem evalOperand_clearStep (st : AssetState) (frame frame' : Frame) (op : Operand)
    (value : Value) (hclear : clearTag st.tags op = true) (hmatch : LiveMatch st frame)
    (h : evalOperand frame op = .ok (value, frame')) : ClearStep st frame frame' := by
  have shape := evalOperand_shape frame frame' op value h
  exact ⟨evalOperand_clear_step st frame frame' op value (clearTag_none hclear) hmatch h,
    shape.2.1, shape.2.2.2.2.2⟩

theorem allClear_cons {tags : AssetTags} {op : Operand} {rest : List Operand}
    (h : allClear tags (op :: rest) = true) :
    clearTag tags op = true ∧ allClear tags rest = true := by
  unfold allClear at h ⊢
  simpa [List.all_cons] using h

theorem evalOperands_clearStep (st : AssetState) (ops : List Operand) :
    ∀ (frame frame' : Frame) (values : List Value),
      allClear st.tags ops = true → LiveMatch st frame →
      evalOperands frame ops = .ok (values, frame') → ClearStep st frame frame' := by
  induction ops with
  | nil =>
      intro frame frame' values _ hmatch h
      simp [evalOperands] at h
      rcases h with ⟨_, rfl⟩
      exact ClearStep.refl st frame hmatch
  | cons op rest ih =>
      intro frame frame' values hclear hmatch h
      obtain ⟨hop, hrest⟩ := allClear_cons hclear
      simp only [evalOperands, bind, Except.bind] at h
      cases h1 : evalOperand frame op with
      | error e => simp [h1] at h
      | ok pair =>
          rcases pair with ⟨v1, f1⟩
          simp only [h1] at h
          cases h2 : evalOperands f1 rest with
          | error e => simp [h2] at h
          | ok pair2 =>
              rcases pair2 with ⟨vs, f2⟩
              simp only [h2, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
              rcases h with ⟨_, rfl⟩
              have s1 := evalOperand_clearStep st frame f1 op v1 hop hmatch h1
              exact s1.trans (ih f1 f2 vs hrest s1.matches h2)

/-! ## Handler invariant and conservation -/

/-- Live bookkeeping matches the asset state, storage keys are unique per
map, and every live id is bound. -/
def Inv (st : AssetState) (frame : Frame) : Prop :=
  LiveMatch st frame ∧ StorageWf frame.storage ∧
  (∀ id ∈ frame.linearLive, ∃ value, lookupEnv frame.env id = some value)

def Balance (frame : Frame) (asset : String) : Nat :=
  frameAssetTotal frame asset + ledgerAssetTotal frame.burned asset

/-- Going from `frame` to `frame'`, every asset's balance (storage, live
values, queued sends, burned) changes exactly by what was minted. -/
def Conserves (frame frame' : Frame) : Prop :=
  ∀ asset, Balance frame' asset + ledgerAssetTotal frame.minted asset
    = Balance frame asset + ledgerAssetTotal frame'.minted asset

theorem Conserves.refl (frame : Frame) : Conserves frame frame := fun _ => rfl

theorem Conserves.trans {a b c : Frame} (hab : Conserves a b) (hbc : Conserves b c) :
    Conserves a c := by
  intro asset
  have h1 := hab asset
  have h2 := hbc asset
  omega

def boundAmount (tag : Option String) (value : Value) (asset : String) : Nat :=
  match tag with
  | some name =>
      if name == asset then
        match value with
        | .uint amount => amount
        | _ => 0
      else 0
  | none => 0

/-- What evaluating an asset-checked expression does to a frame. -/
def ExprOk (st st1 : AssetState) (frame frame1 : Frame) (tag : Option String)
    (value : Value) : Prop :=
  frame1.contract = frame.contract ∧ frame1.handler = frame.handler ∧
  frame1.state = frame.state ∧ frame1.events = frame.events ∧
  frame1.sends = frame.sends ∧ frame1.linearAssets = frame.linearAssets ∧
  frame1.env = frame.env ∧ (∀ id ∈ frame1.linearLive, id ∈ frame.linearLive) ∧
  LiveMatch st1 frame1 ∧ StorageWf frame1.storage ∧
  st1.tags = st.tags ∧ st1.used = st.used ∧
  (∀ asset,
    storageAssetTotal frame1.contract asset frame1.storage + liveAssetTotal frame1 asset
      + ledgerAssetTotal frame1.burned asset + ledgerAssetTotal frame.minted asset
      + boundAmount tag value asset
    = storageAssetTotal frame.contract asset frame.storage + liveAssetTotal frame asset
      + ledgerAssetTotal frame.burned asset + ledgerAssetTotal frame1.minted asset) ∧
  (∀ name, tag = some name → ∃ amount, value = .uint amount)

theorem exprOk_of_clearStep (st : AssetState) (frame frame1 : Frame) (value : Value)
    (hstep : ClearStep st frame frame1) (hwf : StorageWf frame.storage) :
    ExprOk st st frame frame1 none value := by
  rcases hstep with ⟨⟨hc, hs, hst, hev, hse, hmi, hbu, hla, henv, _, hlive, hmatch⟩,
    hh, hsub⟩
  refine ⟨hc, hh, hst, hev, hse, hla, henv, hsub, hmatch, hs ▸ hwf, rfl, rfl, ?_, ?_⟩
  · intro asset
    rw [hc, hs, hmi, hbu, hlive asset]
    simp [boundAmount]
  · intro name hname
    cases hname

theorem check_if_some {c : Bool} {st st1 : AssetState}
    (h : (if c = true then some st else none) = some st1) : c = true ∧ st1 = st := by
  by_cases hc : c = true
  · simp [hc] at h
    exact ⟨hc, h.symm⟩
  · simp [hc] at h

theorem and_true_split {a b : Bool} (h : (a && b) = true) : a = true ∧ b = true := by
  simpa using h

theorem consumeLive_some {st st1 : AssetState} {op : Operand} {asset : String}
    (h : consumeLiveOperand st op asset = some st1) :
    ∃ id, op = .var id ∧ (id, asset) ∈ st.live ∧
      st1 = { st with live := liveRemove st.live id } := by
  cases op with
  | var id =>
      simp only [consumeLiveOperand] at h
      split at h
      · next hc =>
        obtain ⟨_, hmem⟩ := and_true_split hc
        exact ⟨id, rfl, List.contains_iff_mem.mp hmem, (Option.some.inj h).symm⟩
      · cases h
  | lit _ => simp [consumeLiveOperand] at h
  | param _ => simp [consumeLiveOperand] at h

theorem ledgerContribution_pair (asset name : String) (amount : Nat) :
    ledgerContribution (asset, amount) name = if asset == name then amount else 0 := rfl

/-- Consuming a live tagged value: frame changes and live totals drop. -/
theorem consume_step (st : AssetState) (frame frame1 : Frame) (id : Nat) (asset : String)
    (value : Value) (hmatch : LiveMatch st frame) (hlive : (id, asset) ∈ st.live)
    (h : evalOperand frame (.var id) = .ok (value, frame1)) :
    ∃ amount, value = .uint amount ∧
      frame1.contract = frame.contract ∧ frame1.handler = frame.handler ∧
      frame1.storage = frame.storage ∧ frame1.state = frame.state ∧
      frame1.events = frame.events ∧ frame1.sends = frame.sends ∧
      frame1.minted = frame.minted ∧ frame1.burned = frame.burned ∧
      frame1.linearAssets = frame.linearAssets ∧ frame1.env = frame.env ∧
      (∀ x ∈ frame1.linearLive, x ∈ frame.linearLive) ∧
      (∀ asset', liveAssetTotal frame asset' =
        liveAssetTotal frame1 asset' + (if asset == asset' then amount else 0)) ∧
      LiveMatch { st with live := liveRemove st.live id } frame1 := by
  obtain ⟨⟨amount, hval, hframe, htot⟩, hmatch'⟩ :=
    evalOperand_consume_asset st frame id asset value frame1 hmatch hlive h
  refine ⟨amount, hval, ?_⟩
  subst hframe
  exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl,
    fun x hx => (List.mem_filter.mp hx).1, htot, hmatch'⟩

theorem liveAssetTotal_with_minted (frame : Frame) (minted : List (String × Nat))
    (asset : String) : liveAssetTotal { frame with minted := minted } asset
      = liveAssetTotal frame asset := rfl

theorem liveAssetTotal_with_burned (frame : Frame) (burned : List (String × Nat))
    (asset : String) : liveAssetTotal { frame with burned := burned } asset
      = liveAssetTotal frame asset := rfl

theorem liveAssetTotal_with_sends (frame : Frame) (sends : List OutgoingMessage)
    (asset : String) : liveAssetTotal { frame with sends := sends } asset
      = liveAssetTotal frame asset := rfl

theorem liveAssetTotal_with_storage (frame : Frame) (storage : Storage)
    (asset : String) : liveAssetTotal { frame with storage := storage } asset
      = liveAssetTotal frame asset := rfl

theorem checkedAddU_ok {a b sum : Nat} (h : checkedAddU a b = .ok sum) : sum = a + b := by
  unfold checkedAddU at h
  by_cases hr : a + b ≤ maxU128
  · simp [hr] at h
    exact h.symm
  · simp [hr] at h

theorem ite_beq_split (asset name : String) (n : Nat) :
    (if (asset == name) = true then n else 0) = if asset = name then n else 0 := by
  by_cases h : asset = name
  · subst h; simp
  · have : (asset == name) = false := beq_eq_false_iff_ne.mpr h
    simp [this, h]

theorem mapAssetTotal_take (entries : StorageEntries) (key : List UInt8) (requested : Nat)
    (huniq : UniqueEntryKeys entries) (hge : requested ≤ storedAmount entries key) :
    mapAssetTotal
        (if (storedAmount entries key - requested == 0) = true then removeStored entries key
         else putStored entries key (.uint (storedAmount entries key - requested)))
      + requested = mapAssetTotal entries := by
  by_cases hz : storedAmount entries key - requested = 0
  · have htrue : (storedAmount entries key - requested == 0) = true := beq_iff_eq.mpr hz
    rw [if_pos htrue]
    have hrem := mapAssetTotal_removeStored entries key huniq
    omega
  · have hfalse : (storedAmount entries key - requested == 0) = false :=
      beq_eq_false_iff_ne.mpr hz
    rw [if_neg (by simp [hfalse])]
    have hput := mapAssetTotal_putStored_uint entries key
      (storedAmount entries key - requested) huniq
    omega

theorem uniqueEntryKeys_take (entries : StorageEntries) (key : List UInt8) (n : Nat)
    (c : Bool) (huniq : UniqueEntryKeys entries) :
    UniqueEntryKeys
      (if c = true then removeStored entries key else putStored entries key (.uint n)) := by
  by_cases hc : c = true
  · rw [if_pos hc]; exact uniqueEntryKeys_removeStored entries key huniq
  · rw [if_neg hc]; exact uniqueEntryKeys_putStored entries key _ huniq

theorem boundAmount_uint (tag : Option String) (n : Nat) (asset : String) :
    boundAmount tag (.uint n) asset = if (tag == some asset) = true then n else 0 := by
  cases tag with
  | none => simp [boundAmount]
  | some name =>
      by_cases h : name = asset
      · subst h; simp [boundAmount]
      · have : (name == asset) = false := beq_eq_false_iff_ne.mpr h
        simp [boundAmount, this, h]

theorem evalExpr_exprOk (st st1 : AssetState) (frame frame1 : Frame) (expr : ExprKind)
    (value : Value)
    (huniq : UniqueFieldNames frame.contract.storage)
    (hmatch : LiveMatch st frame) (hwf : StorageWf frame.storage)
    (hcheck : checkExprAssets frame.contract st expr = some st1)
    (h : evalExpr frame expr = .ok (value, frame1)) :
    ExprOk st st1 frame frame1 (exprAssetTag frame.contract frame.handler expr) value := by
  cases expr with
  | const _ =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h; cases h
      exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | param index =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases harg : frame.args[index]? with
      | none => simp [harg] at h
      | some arg =>
          simp [harg] at h
          rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | callerAddress =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases hc : frame.caller.address with
      | none => simp [hc] at h
      | some _ =>
          simp [hc] at h; rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | contractId =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases hc : frame.caller.contract_id with
      | none => simp [hc] at h
      | some _ =>
          simp [hc] at h; rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | blockHeight =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases hc : frame.caller.block_height with
      | none => simp [hc] at h
      | some _ =>
          simp [hc] at h; rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | now =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases hc : frame.caller.block_timestamp with
      | none => simp [hc] at h
      | some _ =>
          simp [hc] at h; rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | payment =>
      simp [checkExprAssets] at hcheck; subst hcheck
      unfold evalExpr at h
      cases hc : frame.caller.payment with
      | none => simp [hc] at h
      | some _ =>
          simp [hc] at h; rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame frame _ (ClearStep.refl st frame hmatch) hwf
  | checkedBinOp op left right =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hcl, hcr⟩ := and_true_split hc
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
                  simp only [hb, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind,
                    Except.bind] at h
                  rcases h with ⟨_, rfl⟩
                  have s1 := evalOperand_clearStep st frame f1 left lv hcl hmatch hl
                  exact exprOk_of_clearStep st frame f2 _
                    (s1.trans (evalOperand_clearStep st f1 f2 right rv hcr s1.matches hr)) hwf
  | compare op left right =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hcl, hcr⟩ := and_true_split hc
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
              cases hb : evalCompare op lv rv with
              | error e => simp [hb, bind, Except.bind] at h
              | ok res =>
                  simp only [hb, pure, Except.pure, Except.ok.injEq, Prod.mk.injEq, bind,
                    Except.bind] at h
                  rcases h with ⟨_, rfl⟩
                  have s1 := evalOperand_clearStep st frame f1 left lv hcl hmatch hl
                  exact exprOk_of_clearStep st frame f2 _
                    (s1.trans (evalOperand_clearStep st f1 f2 right rv hcr s1.matches hr)) hwf
  | logicalAnd left right =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hcl, hcr⟩ := and_true_split hc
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
              have s1 := evalOperand_clearStep st frame f1 left lv hcl hmatch hl
              have s := s1.trans (evalOperand_clearStep st f1 f2 right rv hcr s1.matches hr)
              cases lv <;> cases rv <;> simp [pure, Except.pure] at h
              all_goals (rcases h with ⟨_, rfl⟩; exact exprOk_of_clearStep st frame _ _ s hwf)
  | logicalOr left right =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hcl, hcr⟩ := and_true_split hc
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
              have s1 := evalOperand_clearStep st frame f1 left lv hcl hmatch hl
              have s := s1.trans (evalOperand_clearStep st f1 f2 right rv hcr s1.matches hr)
              cases lv <;> cases rv <;> simp [pure, Except.pure] at h
              all_goals (rcases h with ⟨_, rfl⟩; exact exprOk_of_clearStep st frame _ _ s hwf)
  | not operand =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      unfold evalExpr at h
      cases ho : evalOperand frame operand with
      | error e => simp [ho, bind, Except.bind] at h
      | ok opair =>
          rcases opair with ⟨ov, f1⟩
          simp only [ho, bind, Except.bind] at h
          have s := evalOperand_clearStep st frame f1 operand ov hc hmatch ho
          cases ov <;> simp [pure, Except.pure] at h
          rcases h with ⟨_, rfl⟩
          exact exprOk_of_clearStep st frame _ _ s hwf
  | hashSha256 operand =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      unfold evalExpr at h
      cases ho : evalOperand frame operand with
      | error e => simp [ho, bind, Except.bind] at h
      | ok opair =>
          rcases opair with ⟨ov, f1⟩
          simp only [ho, bind, Except.bind] at h
          have s := evalOperand_clearStep st frame f1 operand ov hc hmatch ho
          cases ov <;> simp [pure, Except.pure] at h
          all_goals (rcases h with ⟨_, rfl⟩; exact exprOk_of_clearStep st frame _ _ s hwf)
  | verifySignature message signature publicKey =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hc12, hc3⟩ := and_true_split hc
      obtain ⟨hc1, hc2⟩ := and_true_split hc12
      unfold evalExpr at h
      cases hm : evalOperand frame message with
      | error e => simp [hm, bind, Except.bind] at h
      | ok mpair =>
          rcases mpair with ⟨mv, f1⟩
          simp only [hm, bind, Except.bind] at h
          have s1 := evalOperand_clearStep st frame f1 message mv hc1 hmatch hm
          cases hs : evalOperand f1 signature with
          | error e => cases mv <;> simp [hs, pure, Except.pure, bind, Except.bind] at h
          | ok spair =>
              rcases spair with ⟨sv, f2⟩
              have s2 := s1.trans (evalOperand_clearStep st f1 f2 signature sv hc2 s1.matches hs)
              cases hp : evalOperand f2 publicKey with
              | error e =>
                  cases mv <;> cases sv <;> simp [hs, hp, pure, Except.pure, bind, Except.bind] at h
              | ok ppair =>
                  rcases ppair with ⟨pv, f3⟩
                  have s3 := s2.trans
                    (evalOperand_clearStep st f2 f3 publicKey pv hc3 s2.matches hp)
                  cases mv <;> cases sv <;> cases pv <;>
                    simp [hs, hp, pure, Except.pure, bind, Except.bind] at h
                  all_goals (rcases h with ⟨_, rfl⟩; exact exprOk_of_clearStep st frame _ _ s3 hwf)
  | chronoQuery op inputs =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      unfold evalExpr at h
      cases hi : evalOperands frame inputs with
      | error e => simp [hi, bind, Except.bind] at h
      | ok ipair =>
          rcases ipair with ⟨vs, f1⟩
          simp only [hi, bind, Except.bind] at h
          have s := evalOperands_clearStep st inputs frame f1 vs hc hmatch hi
          split at h
          · simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
            rcases h with ⟨_, rfl⟩
            exact exprOk_of_clearStep st frame _ _ s hwf
          · simp at h
          · simp at h
  | storageGet map key =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      cases hmap : ensureMap frame.contract map with
      | error e => simp [evalExpr, hmap, bind, Except.bind] at h
      | ok _ =>
          simp only [evalExpr, hmap, bind, Except.bind] at h
          cases hk : evalOperand frame key with
          | error e => simp [hk, bind, Except.bind] at h
          | ok kpair =>
              rcases kpair with ⟨kv, f1⟩
              simp only [hk, bind, Except.bind] at h
              have s := evalOperand_clearStep st frame f1 key kv hc hmatch hk
              cases hkb : keyBytesOrError kv with
              | error e => simp [hkb, bind, Except.bind] at h
              | ok keyBytes =>
                  simp only [hkb, bind, Except.bind] at h
                  split at h
                  · simp [pure, Except.pure] at h
                    rcases h with ⟨_, rfl⟩
                    exact exprOk_of_clearStep st frame _ _ s hwf
                  · split at h
                    · simp [pure, Except.pure] at h
                      rcases h with ⟨_, rfl⟩
                      exact exprOk_of_clearStep st frame _ _ s hwf
                    · split at h
                      · simp [pure, Except.pure] at h
                        rcases h with ⟨_, rfl⟩
                        exact exprOk_of_clearStep st frame _ _ s hwf
                      · simp at h
  | storageTake map key amount =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hck, hca⟩ := and_true_split hc
      cases hmap : ensureMap frame.contract map with
      | error e => simp [evalExpr, hmap, bind, Except.bind] at h
      | ok _ =>
          simp only [evalExpr, hmap, bind, Except.bind] at h
          cases hk : evalOperand frame key with
          | error e => simp [hk, bind, Except.bind] at h
          | ok kpair =>
              rcases kpair with ⟨kv, f1⟩
              simp only [hk, bind, Except.bind] at h
              have s1 := evalOperand_clearStep st frame f1 key kv hck hmatch hk
              cases hkb : keyBytesOrError kv with
              | error e => simp [hkb, bind, Except.bind] at h
              | ok keyBytes =>
                  simp only [hkb, bind, Except.bind] at h
                  cases ha : evalOperand f1 amount with
                  | error e => simp [ha, bind, Except.bind] at h
                  | ok apair =>
                      rcases apair with ⟨av, f2⟩
                      simp only [ha, bind, Except.bind] at h
                      have s := s1.trans
                        (evalOperand_clearStep st f1 f2 amount av hca s1.matches ha)
                      rcases s with ⟨⟨hcon, hs, hstt, hev, hse, hmi, hbu, hla, henv, _, hlive,
                        hm⟩, hh, hsub⟩
                      have hwf2 : StorageWf f2.storage := hs ▸ hwf
                      cases av with
                      | uint requested =>
                          simp only [bind, Except.bind] at h
                          split at h
                          · simp at h
                          · split at h
                            · simp at h
                            · rename_i hge
                              simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
                              rcases h with ⟨hval, hframe⟩
                              subst hval; subst hframe
                              have hge' := Nat.le_of_not_lt hge
                              refine ⟨hcon, hh, hstt, hev, hse, hla, henv, hsub, hm,
                                storageWf_setMapEntries _ _ _ hwf2
                                  (uniqueEntryKeys_take _ _ _ _ (hwf2 map)),
                                rfl, rfl, ?_, ?_⟩
                              · intro a
                                have hset := storageAssetTotal_set f2.contract a map f2.storage
                                  (if (storedAmount (getMapEntries f2.storage map) keyBytes
                                        - requested == 0) = true then
                                      removeStored (getMapEntries f2.storage map) keyBytes
                                    else putStored (getMapEntries f2.storage map) keyBytes
                                      (.uint (storedAmount (getMapEntries f2.storage map) keyBytes
                                        - requested)))
                                  (hcon ▸ huniq)
                                have htake := mapAssetTotal_take (getMapEntries f2.storage map)
                                  keyBytes requested (hwf2 map) hge'
                                simp only [exprAssetTag, liveAssetTotal_with_storage,
                                  boundAmount_uint]
                                rw [hcon] at hset ⊢
                                rw [hlive a, hs, hbu, hmi]
                                rw [hs] at hset htake
                                by_cases hT : (contractMapAsset? frame.contract map == some a) = true
                                  <;> simp only [hT, ite_true, ite_false, Bool.false_eq_true]
                                    at hset ⊢ <;> omega
                              · intro name hname
                                exact ⟨requested, rfl⟩
                      | unit => simp at h
                      | bool _ => simp at h
                      | int _ => simp at h
                      | text _ => simp at h
                      | bytes _ => simp at h
  | assetMint asset cap amount =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
      · by_cases hcap : frame.capabilities.contains cap = true
        · obtain ⟨n, f1, hval, hv, hframe⟩ :=
            evalExpr_assetMint_result frame asset cap amount value frame1 hdecl hcap h
          subst hv; subst hframe
          have s := evalOperand_clearStep st frame f1 amount (.uint n) hc hmatch hval
          rcases s with ⟨⟨hcon, hs, hstt, hev, hse, hmi, hbu, hla, henv, _, hlive, hm⟩, hh, hsub⟩
          refine ⟨hcon, hh, hstt, hev, hse, hla, henv, hsub, hm, hs ▸ hwf, rfl, rfl, ?_, ?_⟩
          · intro a
            have e1 := ledgerAssetTotal_snoc f1.minted (asset, n) a
            rw [ledgerContribution_pair, ite_beq_split] at e1
            have e2 := hlive a
            simp only [exprAssetTag, boundAmount, liveAssetTotal_with_minted, ite_beq_split]
            rw [e1, e2, hcon, hs, hbu, hmi]
            by_cases ha : asset = a <;> simp [ha] <;> omega
          · intro name _
            exact ⟨n, rfl⟩
        · have hcapMem : cap ∉ frame.capabilities := by simpa using hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
      · have hfalse : frame.contract.assets.any
            (fun declaration => declaration.name == asset) = false := by simpa using hdecl
        simp [evalExpr, hfalse, bind, Except.bind] at h
  | assetMerge asset left right =>
      simp only [checkExprAssets] at hcheck
      cases h1 : consumeLiveOperand st left asset with
      | none => rw [h1] at hcheck; cases hcheck
      | some sta =>
        rw [h1] at hcheck
        obtain ⟨idl, hleftEq, hlivel, hsta⟩ := consumeLive_some h1
        obtain ⟨idr, hrightEq, hliver, hst1⟩ := consumeLive_some hcheck
        subst hleftEq; subst hrightEq; subst hsta; subst hst1
        by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
        · obtain ⟨a, b, lv, rv, f1, f2, sum, hleft, hlv, hright, hrv, hsum, hv, hframe⟩ :=
            evalExpr_assetMerge_result frame asset (.var idl) (.var idr) value frame1 hdecl h
          subst hframe; subst hv
          obtain ⟨amtA, hA, c1, h1', s1, st1', ev1, se1, mi1, bu1, la1, en1, sub1, tot1, m1⟩ :=
            consume_step st frame f1 idl asset lv hmatch hlivel hleft
          obtain ⟨amtB, hB, c2, h2', s2, st2', ev2, se2, mi2, bu2, la2, en2, sub2, tot2, m2⟩ :=
            consume_step _ f1 frame1 idr asset rv m1 hliver hright
          rw [hlv] at hA; injection hA with hA
          rw [hrv] at hB; injection hB with hB
          have hsumEq := checkedAddU_ok hsum
          refine ⟨c2.trans c1, h2'.trans h1', st2'.trans st1', ev2.trans ev1, se2.trans se1,
            la2.trans la1, en2.trans en1, fun x hx => sub1 x (sub2 x hx), m2,
            s2.trans s1 ▸ hwf, rfl, rfl, ?_, ?_⟩
          · intro a'
            have t1 := tot1 a'
            have t2 := tot2 a'
            rw [ite_beq_split] at t1 t2
            simp only [exprAssetTag, boundAmount, ite_beq_split]
            rw [c2, c1, s2, s1, bu2, bu1, mi2, mi1]
            by_cases ha : asset = a' <;> simp [ha] at t1 t2 ⊢ <;> omega
          · intro name _
            exact ⟨sum, rfl⟩
        · have hfalse : frame.contract.assets.any
              (fun declaration => declaration.name == asset) = false := by simpa using hdecl
          simp [evalExpr, hfalse, bind, Except.bind] at h
  | assetBurn asset cap burnValue =>
      simp only [checkExprAssets] at hcheck
      obtain ⟨idv, hvEq, hlivev, hst1⟩ := consumeLive_some hcheck
      subst hvEq; subst hst1
      by_cases hdecl : frame.contract.assets.any (fun declaration => declaration.name == asset) = true
      · by_cases hcap : frame.capabilities.contains cap = true
        · have hcapMem : cap ∈ frame.capabilities := List.contains_iff_mem.mp hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
          cases hv : evalOperand frame (.var idv) with
          | error e => simp [hv, bind, Except.bind] at h
          | ok vpair =>
              rcases vpair with ⟨vv, f1⟩
              simp [hv, bind, Except.bind] at h
              obtain ⟨amt, hA, c1, h1', s1, st1', ev1, se1, mi1, bu1, la1, en1, sub1, tot1, m1⟩ :=
                consume_step st frame f1 idv asset vv hmatch hlivev hv
              subst hA
              simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
              rcases h with ⟨hval, hframe⟩
              subst hval; subst hframe
              refine ⟨c1, h1', st1', ev1, se1, la1, en1, sub1, m1, s1 ▸ hwf, rfl, rfl, ?_, ?_⟩
              · intro a'
                have t1 := tot1 a'
                have e1 := ledgerAssetTotal_snoc f1.burned (asset, amt) a'
                rw [ledgerContribution_pair, ite_beq_split] at e1
                rw [ite_beq_split] at t1
                simp only [exprAssetTag, boundAmount, liveAssetTotal_with_burned]
                rw [e1, c1, s1, bu1, mi1]
                by_cases ha : asset = a' <;> simp [ha] at t1 ⊢ <;> omega
              · intro name hname
                cases hname
        · have hcapMem : cap ∉ frame.capabilities := by simpa using hcap
          simp [evalExpr, hdecl, hcapMem, bind, Except.bind] at h
      · have hfalse : frame.contract.assets.any
            (fun declaration => declaration.name == asset) = false := by simpa using hdecl
        simp [evalExpr, hfalse, bind, Except.bind] at h
  | contractView contract method args returns =>
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      obtain ⟨hcc, hca⟩ := and_true_split hc
      unfold evalExpr at h
      cases hcv : evalOperand frame contract with
      | error e => simp [hcv, bind, Except.bind] at h
      | ok cpair =>
          rcases cpair with ⟨cv, f1⟩
          simp only [hcv, bind, Except.bind] at h
          have s1 := evalOperand_clearStep st frame f1 contract cv hcc hmatch hcv
          cases ha : evalOperands f1 args with
          | error e => simp [ha] at h
          | ok apair =>
              rcases apair with ⟨vs, f2⟩
              simp only [ha] at h
              have s := s1.trans (evalOperands_clearStep st args f1 f2 vs hca s1.matches ha)
              split at h
              · split at h
                · simp only [pure, Except.pure, Except.ok.injEq, Prod.mk.injEq] at h
                  rcases h with ⟨_, rfl⟩
                  exact exprOk_of_clearStep st frame _ _ s hwf
                · simp at h
              · simp at h
              · simp at h

/-! ## Binding a value -/

theorem lookupEnv_cons_same (id : Nat) (value : Value) (env : List (Nat × Value)) :
    lookupEnv ((id, value) :: env) id = some value := by
  simp [lookupEnv, List.find?]

theorem lookupEnv_none_of_any_false (env : List (Nat × Value)) (id : Nat)
    (h : env.any (fun entry => entry.1 == id) = false) : lookupEnv env id = none := by
  unfold lookupEnv
  rw [find?_eq_none_of_any_false h]

theorem exprAssetTag_handler (contract : CoreContract) (h1 h2 : Handler) (expr : ExprKind) :
    exprAssetTag contract h1 expr = exprAssetTag contract h2 expr := by
  cases expr <;> rfl

theorem liveContribution_env_cons (frame : Frame) (result x : Nat) (value : Value)
    (live : List Nat) (asset : String) (hne : x ≠ result) :
    liveContribution { frame with env := (result, value) :: frame.env, linearLive := live } x asset
      = liveContribution frame x asset := by
  unfold liveContribution
  simp only
  rw [lookupEnv_cons_ne result x value frame.env hne]

theorem liveAssetTotal_bind_untagged (frame : Frame) (result : Nat) (value : Value)
    (linear : Bool) (asset : String) (hnot : result ∉ frame.linearLive)
    (htag : tagLookup frame.linearAssets result = none) :
    liveAssetTotal { frame with
        env := (result, value) :: frame.env
        linearLive := if linear then result :: frame.linearLive else frame.linearLive } asset
      = liveAssetTotal frame asset := by
  have hcongr : ∀ live : List Nat,
      frame.linearLive.foldl (fun acc x => acc + liveContribution
        { frame with env := (result, value) :: frame.env, linearLive := live } x asset) 0
      = frame.linearLive.foldl (fun acc x => acc + liveContribution frame x asset) 0 := by
    intro live
    apply foldl_nat_congr
    intro x hx
    exact liveContribution_env_cons frame result x value live asset
      (fun heq => hnot (heq ▸ hx))
  unfold liveAssetTotal
  cases linear with
  | false =>
      simp only [Bool.false_eq_true, ite_false]
      exact hcongr _
  | true =>
      simp only [ite_true]
      rw [foldl_add_cons_zero, hcongr]
      have hzero : liveContribution
          { frame with env := (result, value) :: frame.env, linearLive := result :: frame.linearLive }
          result asset = 0 := by
        unfold liveContribution
        simp only
        rw [htag]
      rw [hzero, Nat.zero_add]

theorem execBind_ok (st st' : AssetState) (frame frame' : Frame) (result : Nat)
    (linear : Bool) (expr : ExprKind)
    (huniq : UniqueFieldNames frame.contract.storage) (hinv : Inv st frame)
    (hcheck : checkBindAssets frame.contract frame.handler st result linear expr = some st')
    (h : execStmt frame (.bind result linear expr) = .ok frame') :
    Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = frame.contract ∧
      frame'.handler = frame.handler := by
  rcases hinv with ⟨hmatch, hwf, henvLive⟩
  unfold execStmt at h
  by_cases hdup : frame.env.any (fun entry => entry.1 == result) = true
  · rw [if_pos hdup] at h; cases h
  · rw [if_neg hdup] at h
    have hdupF : frame.env.any (fun entry => entry.1 == result) = false := by
      simpa only [Bool.not_eq_true] using hdup
    cases hev : evalExpr frame expr with
    | error e => rw [hev] at h; cases h
    | ok pair =>
      rcases pair with ⟨value, f1⟩
      rw [hev] at h
      simp only [Except.ok.injEq] at h
      unfold checkBindAssets at hcheck
      cases hce : checkExprAssets frame.contract st expr with
      | none => rw [hce] at hcheck; cases hcheck
      | some st1 =>
        rw [hce] at hcheck
        simp only at hcheck
        have hok := evalExpr_exprOk st st1 frame f1 expr value huniq hmatch hwf hce hev
        rcases hok with ⟨hcon, hh, hstt, hev', hse, hla, henv, hsub, hm1, hwf1, htags, hused,
          hbal, hnum⟩
        by_cases hu : st.used.contains result = true
        · rw [if_pos hu] at hcheck; cases hcheck
        · rw [if_neg hu] at hcheck
          have huF : st.used.contains result = false := by
            simpa only [Bool.not_eq_true] using hu
          -- `result` is fresh everywhere.
          have hnone : lookupEnv frame.env result = none :=
            lookupEnv_none_of_any_false frame.env result hdupF
          have hnotLive : result ∉ f1.linearLive := by
            intro hmem
            obtain ⟨v, hv⟩ := henvLive result (hsub result hmem)
            rw [hnone] at hv; cases hv
          have htagF : tagLookup f1.linearAssets result = none := by
            cases ht : tagLookup f1.linearAssets result with
            | none => rfl
            | some a =>
                rw [hla] at ht
                have := hmatch.2.2.2.1 result a ht
                rw [huF] at this; cases this
          have htagSt : tagLookup st1.tags result = none := by
            cases ht : tagLookup st1.tags result with
            | none => rfl
            | some a =>
                have := hm1.2.2.1 result a ht
                rw [htagF] at this; cases this
          have hnotS : ∀ a, (result, a) ∉ st1.live := by
            intro a hmem
            exact hnotLive (hm1.2.1 result a hmem).1
          have hcontr : f1.contract = frame.contract := hcon
          rw [exprAssetTag_handler frame.contract frame.handler f1.handler,
            ← hcontr] at hcheck
          rw [← hcontr, exprAssetTag_handler f1.contract frame.handler f1.handler] at hbal hnum
          cases htag : exprAssetTag f1.contract f1.handler expr with
          | some asset =>
              rw [htag] at hcheck hbal hnum h
              cases linear with
              | false => simp at hcheck
              | true =>
                simp only [ite_true, Option.some.injEq] at hcheck
                obtain ⟨n, hn⟩ := hnum asset rfl
                subst hn; subst hcheck
                have hframe : frame' = { f1 with
                    env := (result, .uint n) :: f1.env
                    linearLive := result :: f1.linearLive
                    linearAssets := (result, asset) :: f1.linearAssets } := by
                  rw [← h]; rfl
                subst hframe
                refine ⟨⟨?_, hwf1, ?_⟩, ?_, hcon, hh⟩
                · -- LiveMatch for the new tagged binding
                  refine ⟨List.nodup_cons.mpr ⟨hnotLive, hm1.1⟩, ?_, ?_, ?_, ?_, ?_⟩
                  · intro id a hmem
                    rcases List.mem_cons.mp hmem with heq | hmem
                    · cases heq
                      exact ⟨List.mem_cons_self .., tagLookup_cons_same .., n,
                        lookupEnv_cons_same ..⟩
                    · have hne : id ≠ result := fun heq => hnotS a (heq ▸ hmem)
                      obtain ⟨hl, ht, amt, he⟩ := hm1.2.1 id a hmem
                      exact ⟨List.mem_cons_of_mem _ hl,
                        by rw [tagLookup_cons_ne result id asset _ hne]; exact ht,
                        amt, by rw [lookupEnv_cons_ne result id _ _ hne]; exact he⟩
                  · intro id a ht
                    by_cases hid : id = result
                    · subst hid
                      rw [tagLookup_cons_same] at ht ⊢
                      exact ht
                    · rw [tagLookup_cons_ne result id asset _ hid] at ht ⊢
                      exact hm1.2.2.1 id a ht
                  · intro id a ht
                    by_cases hid : id = result
                    · subst hid; simp
                    · rw [tagLookup_cons_ne result id asset _ hid] at ht
                      have := List.contains_iff_mem.mp (hm1.2.2.2.1 id a ht)
                      simp [this]
                  · intro id a hl ht
                    by_cases hid : id = result
                    · subst hid
                      rw [tagLookup_cons_same] at ht ⊢
                      exact ht
                    · rw [tagLookup_cons_ne result id asset _ hid] at ht ⊢
                      have hl' : id ∈ f1.linearLive := by
                        rcases List.mem_cons.mp hl with heq | hl
                        · exact absurd heq hid
                        · exact hl
                      exact hm1.2.2.2.2.1 id a hl' ht
                  · intro id a hl ht
                    by_cases hid : id = result
                    · subst hid
                      rw [tagLookup_cons_same] at ht
                      cases ht
                      exact List.mem_cons_self ..
                    · rw [tagLookup_cons_ne result id asset _ hid] at ht
                      have hl' : id ∈ f1.linearLive := by
                        rcases List.mem_cons.mp hl with heq | hl
                        · exact absurd heq hid
                        · exact hl
                      exact List.mem_cons_of_mem _ (hm1.2.2.2.2.2 id a hl' ht)
                · intro id hl
                  by_cases hid : id = result
                  · subst hid; exact ⟨_, lookupEnv_cons_same ..⟩
                  · have hl' : id ∈ f1.linearLive := by
                      rcases List.mem_cons.mp hl with heq | hl
                      · exact absurd heq hid
                      · exact hl
                    rw [lookupEnv_cons_ne result id _ _ hid, henv]
                    exact henvLive id (hsub id hl')
                · intro a
                  have hb := hbal a
                  have hl := liveAssetTotal_add_bind f1 result asset n a hnotLive
                  simp only [boundAmount, ite_beq_split] at hb
                  unfold Balance frameAssetTotal
                  simp only
                  rw [hl, hcon, hse]
                  rw [hcon] at hb
                  rw [ite_beq_split] at hl
                  by_cases ha : asset = a <;> simp [ha] at hb ⊢ <;> omega
          | none =>
              rw [htag] at hcheck hbal h
              simp only [Option.some.injEq] at hcheck
              subst hcheck
              have hframe : frame' = { f1 with
                  env := (result, value) :: f1.env
                  linearLive := if linear then result :: f1.linearLive else f1.linearLive } := by
                rw [← h]
                cases linear <;> rfl
              subst hframe
              refine ⟨⟨?_, hwf1, ?_⟩, ?_, hcon, hh⟩
              · have hsubL : ∀ id, id ∈ (if linear then result :: f1.linearLive
                    else f1.linearLive) → id ≠ result → id ∈ f1.linearLive := by
                  intro id hl hid
                  cases linear with
                  | false => exact hl
                  | true =>
                      rcases List.mem_cons.mp hl with heq | hl
                      · exact absurd heq hid
                      · exact hl
                refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
                · cases linear with
                  | false => exact hm1.1
                  | true => exact List.nodup_cons.mpr ⟨hnotLive, hm1.1⟩
                · intro id a hmem
                  have hne : id ≠ result := fun heq => hnotS a (heq ▸ hmem)
                  obtain ⟨hl, ht, amt, he⟩ := hm1.2.1 id a hmem
                  refine ⟨?_, ht, amt, by
                    show lookupEnv ((result, value) :: f1.env) id = _
                    rw [lookupEnv_cons_ne result id _ _ hne]; exact he⟩
                  cases linear with
                  | false => exact hl
                  | true => exact List.mem_cons_of_mem _ hl
                · exact hm1.2.2.1
                · intro id a ht
                  have := List.contains_iff_mem.mp (hm1.2.2.2.1 id a ht)
                  simp [this]
                · intro id a hl ht
                  have hid : id ≠ result := by
                    intro heq; subst heq
                    have : tagLookup f1.linearAssets id = some a := ht
                    rw [htagF] at this; cases this
                  exact hm1.2.2.2.2.1 id a (hsubL id hl hid) ht
                · intro id a hl ht
                  have hid : id ≠ result := by
                    intro heq; subst heq
                    have : tagLookup f1.linearAssets id = some a := ht
                    rw [htagF] at this; cases this
                  exact hm1.2.2.2.2.2 id a (hsubL id hl hid) ht
              · intro id hl
                by_cases hid : id = result
                · subst hid; exact ⟨_, lookupEnv_cons_same ..⟩
                · have hl' : id ∈ f1.linearLive := by
                    cases linear with
                    | false => exact hl
                    | true =>
                        rcases List.mem_cons.mp hl with heq | hl
                        · exact absurd heq hid
                        · exact hl
                  show ∃ v, lookupEnv ((result, value) :: f1.env) id = some v
                  rw [lookupEnv_cons_ne result id _ _ hid, henv]
                  exact henvLive id (hsub id hl')
              · intro a
                have hb := hbal a
                have hl := liveAssetTotal_bind_untagged f1 result value linear a hnotLive htagF
                simp only [boundAmount, Nat.add_zero] at hb
                unfold Balance frameAssetTotal
                simp only
                rw [hl, hcon, hse]
                rw [hcon] at hb
                omega

/-! ## Other statements -/

theorem inv_of_clearStep {st : AssetState} {frame f : Frame} (hinv : Inv st frame)
    (hstep : ClearStep st frame f) : Inv st f := by
  rcases hstep with ⟨⟨_, hs, _, _, _, _, _, _, henv, _, _, hm⟩, _, hsub⟩
  refine ⟨hm, hs ▸ hinv.2.1, ?_⟩
  intro id hl
  rw [henv]
  exact hinv.2.2 id (hsub id hl)

theorem conserves_of_clearStep {st : AssetState} {frame f : Frame}
    (hstep : ClearStep st frame f) : Conserves frame f := by
  rcases hstep with ⟨⟨hc, hs, _, _, hse, hmi, hbu, _, _, _, hlive, _⟩, _, _⟩
  intro a
  unfold Balance frameAssetTotal
  rw [hc, hs, hse, hmi, hbu, hlive a]

/-- A write that changes one map's entries, after a clear step, to a map that
holds no asset. -/
theorem write_nonasset (st : AssetState) (frame f2 : Frame) (map : String)
    (entries : StorageEntries) (huniq : UniqueFieldNames frame.contract.storage)
    (hT : contractMapAsset? frame.contract map = none) (hinv : Inv st frame)
    (hstep : ClearStep st frame f2) (hE : UniqueEntryKeys entries) :
    Inv st { f2 with storage := setMapEntries f2.storage map entries } ∧
      Conserves frame { f2 with storage := setMapEntries f2.storage map entries } ∧
      f2.contract = frame.contract ∧ f2.handler = frame.handler := by
  have hinv2 := inv_of_clearStep hinv hstep
  have hcons := conserves_of_clearStep hstep
  have hcon : f2.contract = frame.contract := hstep.1.1
  refine ⟨⟨hinv2.1, storageWf_setMapEntries _ _ _ hinv2.2.1 hE, hinv2.2.2⟩, ?_, hcon,
    hstep.2.1⟩
  intro a
  have hset := storageAssetTotal_set f2.contract a map f2.storage entries (hcon ▸ huniq)
  rw [hcon, hT] at hset
  simp at hset
  have h2 := hcons a
  unfold Balance frameAssetTotal at h2 ⊢
  simp only [liveAssetTotal_with_storage]
  rw [hcon] at h2 ⊢
  rw [hset]
  exact h2

theorem execPut_ok (st st' : AssetState) (frame frame' : Frame) (map : String)
    (key value : Operand) (huniq : UniqueFieldNames frame.contract.storage)
    (hinv : Inv st frame)
    (hcheck : checkPutAssets frame.contract st map key value = some st')
    (h : execStmt frame (.putStorage map key value) = .ok frame') :
    Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = frame.contract ∧
      frame'.handler = frame.handler := by
  simp only [checkPutAssets] at hcheck
  by_cases hkc : clearTag st.tags key = true
  case neg => simp [hkc] at hcheck
  simp only [hkc, Bool.not_true, Bool.false_eq_true, ite_false] at hcheck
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
  have s1 := evalOperand_clearStep st frame f1 key kv hkc hinv.1 hk
  cases hkb : keyBytesOrError kv with
  | error e => simp [hkb, bind, Except.bind] at h
  | ok keyBytes =>
  simp only [hkb, bind, Except.bind] at h
  cases hT : contractMapAsset? frame.contract map with
  | none =>
      rw [hT] at hcheck
      obtain ⟨hvc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      cases hv : evalOperand f1 value with
      | error e => simp [hv, bind, Except.bind] at h
      | ok vpair =>
      rcases vpair with ⟨vv, f2⟩
      simp only [hv, bind, Except.bind] at h
      have s := s1.trans (evalOperand_clearStep st f1 f2 value vv hvc s1.matches hv)
      have hwf2 : StorageWf f2.storage := (inv_of_clearStep hinv s).2.1
      split at h
      · split at h
        · split at h
          · simp at h
          · split at h
            · simp at h
            · simp only [pure, Except.pure, Except.ok.injEq] at h
              subst h
              obtain ⟨i, c, hc, hh⟩ := write_nonasset st frame f2 map _ huniq hT hinv s
                (uniqueEntryKeys_putStored _ _ _ (hwf2 map))
              exact ⟨i, c, hc, hh⟩
        · simp at h
      · split at h
        · split at h
          · simp at h
          · simp only [pure, Except.pure, Except.ok.injEq] at h
            subst h
            obtain ⟨i, c, hc, hh⟩ := write_nonasset st frame f2 map _ huniq hT hinv s
              (uniqueEntryKeys_putStored _ _ _ (hwf2 map))
            exact ⟨i, c, hc, hh⟩
        · simp at h
  | some asset =>
      rw [hT] at hcheck
      cases value with
      | lit _ => simp at hcheck
      | param _ => simp at hcheck
      | var id =>
      simp only at hcheck
      by_cases hcond :
          ((tagLookup st.tags id == some asset) && st.live.contains (id, asset)) = true
      case neg =>
        rw [if_neg hcond] at hcheck
        cases hcheck
      simp only [hcond, ite_true] at hcheck
      obtain ⟨_, hmem⟩ := and_true_split hcond
      have hlive : (id, asset) ∈ st.live := List.contains_iff_mem.mp hmem
      simp only [Option.some.injEq] at hcheck
      subst hcheck
      cases hv : evalOperand f1 (.var id) with
      | error e => simp [hv, bind, Except.bind] at h
      | ok vpair =>
      rcases vpair with ⟨vv, f2⟩
      simp only [hv, bind, Except.bind] at h
      obtain ⟨amount, hA, c2, h2', s2, st2', ev2, se2, mi2, bu2, la2, en2, sub2, tot2, m2⟩ :=
        consume_step st f1 f2 id asset vv s1.matches hlive hv
      subst hA
      rcases s1 with ⟨⟨c1, s1', st1', ev1, se1, mi1, bu1, la1, en1, _, tot1, _⟩, h1', sub1⟩
      have hvt : mapValueType f2.contract map = some (.asset asset) := by
        rw [c2, c1]; exact contractMapAsset_mapValueType _ _ _ hT
      simp only [hvt, Option.getD, isAmountType, ite_true] at h
      cases hadd : checkedAddU (storedAmount (getMapEntries f2.storage map) keyBytes) amount with
      | error e => simp [hadd] at h
      | ok next =>
      simp only [hadd] at h
      cases hcap : checkMapCapacity f2.contract map (getMapEntries f2.storage map) keyBytes with
      | error e => simp [hcap] at h
      | ok _ =>
      simp only [hcap, pure, Except.pure, Except.ok.injEq] at h
      subst h
      have hnext := checkedAddU_ok hadd
      have hwf2 : StorageWf f2.storage := by rw [s2, s1']; exact hinv.2.1
      have hcon : f2.contract = frame.contract := c2.trans c1
      refine ⟨⟨m2, storageWf_setMapEntries _ _ _ hwf2
          (uniqueEntryKeys_putStored _ _ _ (hwf2 map)), ?_⟩, ?_, hcon, h2'.trans h1'⟩
      · intro x hx
        show ∃ v, lookupEnv f2.env x = some v
        rw [en2, en1]
        exact hinv.2.2 x (sub1 x (sub2 x hx))
      · intro a
        have hset := storageAssetTotal_set f2.contract a map f2.storage
          (putStored (getMapEntries f2.storage map) keyBytes (.uint next)) (hcon ▸ huniq)
        have hput := mapAssetTotal_putStored_uint (getMapEntries f2.storage map) keyBytes next
          (hwf2 map)
        have t2 := tot2 a
        have t1 := tot1 a
        rw [ite_beq_split] at t2
        rw [hcon, hT] at hset
        unfold Balance frameAssetTotal
        simp only [liveAssetTotal_with_storage]
        rw [hcon, se2, se1, bu2, bu1, mi2, mi1]
        have hS : frame.storage = f2.storage := (s2.trans s1').symm
        rw [hS]
        by_cases ha : asset = a
        · subst ha
          simp at hset t2
          omega
        · have hne : (some asset == some a) = false := by simp [ha]
          simp only [hne, Bool.false_eq_true, ite_false, Nat.add_zero] at hset
          simp [ha] at t2
          omega

theorem execStmt_ok (st st' : AssetState) (frame frame' : Frame) (stmt : Stmt)
    (huniq : UniqueFieldNames frame.contract.storage) (hinv : Inv st frame)
    (hcheck : checkStmtAssets frame.contract frame.handler st stmt = some st')
    (h : execStmt frame stmt = .ok frame') :
    Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = frame.contract ∧
      frame'.handler = frame.handler := by
  cases stmt with
  | bind result linear expr =>
      exact execBind_ok st st' frame frame' result linear expr huniq hinv hcheck h
  | putStorage map key value =>
      exact execPut_ok st st' frame frame' map key value huniq hinv hcheck h
  | setState state =>
      simp only [checkStmtAssets, Option.some.injEq] at hcheck
      subst hcheck
      simp only [execStmt] at h
      split at h
      · simp only [Except.ok.injEq] at h
        subst h
        exact ⟨hinv, fun _ => rfl, rfl, rfl⟩
      · simp at h
  | emit event data =>
      simp only [checkStmtAssets] at hcheck
      obtain ⟨hc, hst⟩ := check_if_some hcheck
      have hst' := hst.symm; subst hst'
      simp only [execStmt] at h
      cases he : evalOperands frame data with
      | error e => simp [he, bind, Except.bind] at h
      | ok pair =>
          rcases pair with ⟨values, f1⟩
          simp only [he, bind, Except.bind, pure, Except.pure, Except.ok.injEq] at h
          subst h
          have s := evalOperands_clearStep st data frame f1 values hc hinv.1 he
          have i1 := inv_of_clearStep hinv s
          have c := conserves_of_clearStep s
          exact ⟨i1, fun a => c a, s.1.1, s.2.1⟩
  | revert reason => simp [execStmt] at h
  | ite condition thenBody elseBody => simp [checkStmtAssets] at hcheck

theorem execStatements_ok (contract : CoreContract) (handler : Handler)
    (huniq : UniqueFieldNames contract.storage) :
    ∀ (stmts : List Stmt) (st st' : AssetState) (frame frame' : Frame),
      frame.contract = contract → frame.handler = handler → Inv st frame →
      checkStmtsAssets contract handler st stmts = some st' →
      execStatements frame stmts = .ok frame' →
      Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = contract ∧
        frame'.handler = handler := by
  intro stmts
  induction stmts with
  | nil =>
      intro st st' frame frame' hc hh hinv hcheck h
      simp [checkStmtsAssets] at hcheck
      simp [execStatements] at h
      subst hcheck; subst h
      exact ⟨hinv, Conserves.refl _, hc, hh⟩
  | cons stmt rest ih =>
      intro st st' frame frame' hc hh hinv hcheck h
      simp only [checkStmtsAssets] at hcheck
      cases hs : checkStmtAssets contract handler st stmt with
      | none => rw [hs] at hcheck; cases hcheck
      | some st1 =>
          rw [hs] at hcheck
          simp only [execStatements] at h
          cases he : execStmt frame stmt with
          | error e => simp [he, bind, Except.bind] at h
          | ok f1 =>
              simp only [he, bind, Except.bind] at h
              rw [← hc, ← hh] at hs
              obtain ⟨i1, c1, hc1, hh1⟩ :=
                execStmt_ok st st1 frame f1 stmt (hc ▸ huniq) hinv hs he
              obtain ⟨i2, c2, hc2, hh2⟩ :=
                ih st1 st' f1 frame' (hc1.trans hc) (hh1.trans hh) i1 hcheck h
              exact ⟨i2, c1.trans c2, hc2, hh2⟩

/-! ## Sends -/

theorem sendContribution_msg (route : String) (recipient : Value) (asset : Option String)
    (amount : Option Nat) (args : List Value) (name : String) :
    sendContribution
        { route := route
          recipient := recipient
          asset := asset
          amount := amount
          args := args } name
      = match asset with
        | some tag => if tag == name then amount.getD 0 else 0
        | none => 0 := rfl

theorem execSend_ok (st st' : AssetState) (frame frame' : Frame) (send : SendMessage)
    (hinv : Inv st frame)
    (hcheck : checkSendAssets frame.contract st send = some st')
    (h : execSend frame send = .ok frame') :
    Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = frame.contract ∧
      frame'.handler = frame.handler := by
  simp only [checkSendAssets] at hcheck
  cases hr : clearTag st.tags send.recipient with
  | false => simp [hr] at hcheck
  | true =>
  cases ha : allClear st.tags send.args with
  | false => simp [hr, ha] at hcheck
  | true =>
  simp only [hr, ha, Bool.not_true, Bool.or_self, Bool.false_eq_true, ite_false] at hcheck
  unfold execSend at h
  cases hrecip : evalOperand frame send.recipient with
  | error e => simp [hrecip, bind, Except.bind] at h
  | ok pair =>
  rcases pair with ⟨recipient, f1⟩
  have s1 := evalOperand_clearStep st frame f1 send.recipient recipient hr hinv.1 hrecip
  simp only [hrecip, bind, Except.bind] at h
  cases hsvalue : send.value with
  | none =>
      rw [hsvalue] at hcheck
      simp only [Option.some.injEq] at hcheck
      subst hcheck
      simp only [hsvalue, pure, Except.pure] at h
      cases hargs : evalOperands f1 send.args with
      | error e => simp [hargs] at h
      | ok apair =>
      rcases apair with ⟨argsValues, f3⟩
      simp only [hargs, Except.ok.injEq] at h
      subst h
      have s := s1.trans (evalOperands_clearStep st send.args f1 f3 argsValues ha s1.matches hargs)
      have i3 := inv_of_clearStep hinv s
      have c3 := conserves_of_clearStep s
      refine ⟨i3, ?_, s.1.1, s.2.1⟩
      intro a
      have hc := c3 a
      unfold Balance frameAssetTotal at hc ⊢
      simp only [liveAssetTotal_with_sends]
      rw [sendAssetTotal_snoc, sendContribution_msg]
      simp only [Nat.add_zero]
      exact hc
  | some transfer =>
      rw [hsvalue] at hcheck
      simp only at hcheck
      cases hamt : transfer.amount with
      | lit _ => rw [hamt] at hcheck; cases hcheck
      | param _ => rw [hamt] at hcheck; cases hcheck
      | var id =>
      rw [hamt] at hcheck
      simp only at hcheck
      by_cases hcond : ((tagLookup st.tags id == some transfer.asset) &&
          st.live.contains (id, transfer.asset)) = true
      case neg =>
        rw [if_neg hcond] at hcheck
        cases hcheck
      rw [if_pos hcond] at hcheck
      simp only [Option.some.injEq] at hcheck
      subst hcheck
      obtain ⟨_, hmem⟩ := and_true_split hcond
      have hlive : (id, transfer.asset) ∈ st.live := List.contains_iff_mem.mp hmem
      simp only [hsvalue] at h
      rw [hamt] at h
      cases hval : evalOperand f1 (.var id) with
      | error e => simp [hval] at h
      | ok vpair =>
      rcases vpair with ⟨amountValue, f2⟩
      obtain ⟨amount, hA, c2, h2', s2, st2', ev2, se2, mi2, bu2, la2, en2, sub2, tot2, m2⟩ :=
        consume_step st f1 f2 id transfer.asset amountValue s1.matches hlive hval
      subst hA
      simp only [hval, pure, Except.pure] at h
      cases hargs : evalOperands f2 send.args with
      | error e => simp [hargs] at h
      | ok apair =>
      rcases apair with ⟨argsValues, f3⟩
      simp only [hargs, Except.ok.injEq] at h
      subst h
      have s3 := evalOperands_clearStep { st with live := liveRemove st.live id } send.args
        f2 f3 argsValues ha m2 hargs
      rcases s1 with ⟨⟨c1, s1', st1', ev1, se1, mi1, bu1, la1, en1, _, tot1, _⟩, h1', sub1⟩
      rcases s3 with ⟨⟨c3, s3', st3', ev3, se3, mi3, bu3, la3, en3, _, tot3, m3⟩, h3', sub3⟩
      refine ⟨⟨m3, by rw [s3', s2, s1']; exact hinv.2.1, ?_⟩, ?_, c3.trans (c2.trans c1),
        h3'.trans (h2'.trans h1')⟩
      · intro x hx
        show ∃ v, lookupEnv f3.env x = some v
        rw [en3, en2, en1]
        exact hinv.2.2 x (sub1 x (sub2 x (sub3 x hx)))
      · intro a
        have t2 := tot2 a
        rw [ite_beq_split] at t2
        unfold Balance frameAssetTotal
        simp only [liveAssetTotal_with_sends]
        rw [sendAssetTotal_snoc, sendContribution_msg]
        simp only [Option.getD]
        rw [c3, c2, c1, s3', s2, s1', se3, se2, se1, bu3, bu2, bu1, mi3, mi2, mi1,
          tot3 a, ← tot1 a]
        rw [ite_beq_split]
        by_cases hx : transfer.asset = a <;> simp [hx] at t2 ⊢ <;> omega

theorem execSends_ok (contract : CoreContract) :
    ∀ (sends : List SendMessage) (st st' : AssetState) (frame frame' : Frame),
      frame.contract = contract → Inv st frame →
      checkSendsAssets contract sends st = some st' →
      execSends frame sends = .ok frame' →
      Inv st' frame' ∧ Conserves frame frame' ∧ frame'.contract = contract ∧
        frame'.handler = frame.handler := by
  intro sends
  induction sends with
  | nil =>
      intro st st' frame frame' hc hinv hcheck h
      simp [checkSendsAssets] at hcheck
      simp [execSends] at h
      subst hcheck; subst h
      exact ⟨hinv, Conserves.refl _, hc, rfl⟩
  | cons send rest ih =>
      intro st st' frame frame' hc hinv hcheck h
      simp only [checkSendsAssets] at hcheck
      cases hs : checkSendAssets contract st send with
      | none => rw [hs] at hcheck; cases hcheck
      | some st1 =>
          rw [hs] at hcheck
          simp only [execSends] at h
          cases he : execSend frame send with
          | error e => simp [he, bind, Except.bind] at h
          | ok f1 =>
              simp only [he, bind, Except.bind] at h
              rw [← hc] at hs
              obtain ⟨i1, c1, hc1, hh1⟩ := execSend_ok st st1 frame f1 send hinv hs he
              obtain ⟨i2, c2, hc2, hh2⟩ := ih st1 st' f1 frame' (hc1.trans hc) i1 hcheck h
              exact ⟨i2, c1.trans c2, hc2, hh2.trans hh1⟩

/-! ## Whole handlers -/

/-- **Asset conservation.** A handler accepted by `handlerAssetCheck`, run
from a frame with no bindings, sends or mint/burn records, that finishes with
no live linear values, ends with storage plus queued sends plus burned equal to
the starting storage plus minted, for every asset. -/
theorem handler_conserves_assets (contract : CoreContract) (handler : Handler)
    (final : AssetState) (frame0 frame1 frame2 : Frame)
    (huniq : UniqueFieldNames contract.storage)
    (hcheck : handlerAssetCheck contract handler = some final)
    (h0c : frame0.contract = contract) (h0h : frame0.handler = handler)
    (h0env : frame0.env = []) (h0live : frame0.linearLive = [])
    (h0tags : frame0.linearAssets = []) (h0sends : frame0.sends = [])
    (h0minted : frame0.minted = []) (h0burned : frame0.burned = [])
    (hwf : StorageWf frame0.storage)
    (hbody : execStatements frame0 handler.body = .ok frame1)
    (hsends : execSends frame1 handler.sends = .ok frame2)
    (hdone : frame2.linearLive = []) :
    ∀ asset,
      storageAssetTotal contract asset frame2.storage + sendAssetTotal frame2.sends asset
        + ledgerAssetTotal frame2.burned asset
      = storageAssetTotal contract asset frame0.storage
        + ledgerAssetTotal frame2.minted asset := by
  unfold handlerAssetCheck at hcheck
  cases hb : checkStmtsAssets contract handler {} handler.body with
  | none => rw [hb] at hcheck; cases hcheck
  | some bodyState =>
  rw [hb] at hcheck
  cases hs : checkSendsAssets contract handler.sends bodyState with
  | none => simp only [hs] at hcheck; cases hcheck
  | some sendState =>
  have hinv0 : Inv {} frame0 := by
    refine ⟨⟨by rw [h0live]; exact List.nodup_nil, ?_, ?_, ?_, ?_, ?_⟩, hwf, ?_⟩
    · intro id a hmem; cases hmem
    · intro id a ht; simp [tagLookup] at ht
    · intro id a ht; rw [h0tags] at ht; simp [tagLookup] at ht
    · intro id a hl; rw [h0live] at hl; cases hl
    · intro id a hl; rw [h0live] at hl; cases hl
    · intro id hl; rw [h0live] at hl; cases hl
  obtain ⟨i1, c1, hc1, _⟩ :=
    execStatements_ok contract handler huniq handler.body {} bodyState frame0 frame1 h0c h0h
      hinv0 hb hbody
  obtain ⟨_, c2, hc2, _⟩ :=
    execSends_ok contract handler.sends bodyState sendState frame1 frame2 hc1 i1 hs hsends
  intro asset
  have hc := (c1.trans c2) asset
  have hlive0 : liveAssetTotal frame0 asset = 0 := by
    unfold liveAssetTotal; rw [h0live]; rfl
  have hlive2 : liveAssetTotal frame2 asset = 0 := by
    unfold liveAssetTotal; rw [hdone]; rfl
  unfold Balance frameAssetTotal at hc
  rw [hlive0, hlive2, h0sends, h0burned, h0minted, h0c, hc2] at hc
  simp [sendAssetTotal, ledgerAssetTotal] at hc
  simp only [sendAssetTotal, ledgerAssetTotal] at ⊢
  omega

/-- The same, for `runHandlerBody`: a successful run of an asset-checked
handler is a run of its body and sends whose final storage and outgoing
messages balance against the starting storage and its mint/burn records. -/
theorem runHandlerBody_conserves_assets (contract : CoreContract) (handler : Handler)
    (final : AssetState) (args : List Value) (caller : Caller) (storage : Storage)
    (state : Option String) (outcome : HandlerOutcome) (storage' : Storage)
    (state' : Option String)
    (huniq : UniqueFieldNames contract.storage)
    (hcheck : handlerAssetCheck contract handler = some final)
    (hwf : StorageWf storage)
    (h : runHandlerBody contract handler args caller storage state
      = .ok (outcome, storage', state')) :
    ∃ capabilities frame1 frame2,
      authorize handler caller = .ok capabilities ∧
      execStatements
          { contract := contract
            handler := handler
            caller := caller
            args := args
            capabilities := capabilities
            storage := storage
            state := state }
        handler.body = .ok frame1 ∧
      execSends frame1 handler.sends = .ok frame2 ∧
      frame2.storage = storage' ∧ frame2.sends = outcome.sends ∧
      ∀ asset,
        storageAssetTotal contract asset storage' + sendAssetTotal outcome.sends asset
          + ledgerAssetTotal frame2.burned asset
        = storageAssetTotal contract asset storage + ledgerAssetTotal frame2.minted asset := by
  unfold runHandlerBody at h
  cases hauth : authorize handler caller with
  | error e => rw [hauth] at h; cases h
  | ok capabilities =>
  rw [hauth] at h
  simp only at h
  split at h
  · cases h
  cases hbody : execStatements
      { contract := contract
        handler := handler
        caller := caller
        args := args
        capabilities := capabilities
        storage := storage
        state := state }
      handler.body with
  | error e => rw [hbody] at h; cases h
  | ok frame1 =>
  rw [hbody] at h
  simp only at h
  cases hsends : execSends frame1 handler.sends with
  | error e => rw [hsends] at h; cases h
  | ok frame2 =>
  rw [hsends] at h
  simp only at h
  cases hlive : frame2.linearLive with
  | cons id rest => rw [hlive] at h; cases h
  | nil =>
  rw [hlive] at h
  simp only at h
  have hcons := handler_conserves_assets contract handler final _ frame1 frame2 huniq hcheck
    rfl rfl rfl rfl rfl rfl rfl rfl hwf hbody hsends hlive
  have hstore : frame2.storage = storage' ∧ frame2.sends = outcome.sends := by
    cases hnext : handler.nextState with
    | some next =>
        rw [hnext] at h
        simp only at h
        split at h
        · simp only [Except.ok.injEq, Prod.mk.injEq] at h
          obtain ⟨hout, hst, _⟩ := h
          subst hout
          exact ⟨hst, rfl⟩
        · cases h
    | none =>
        rw [hnext] at h
        simp only [Except.ok.injEq, Prod.mk.injEq] at h
        obtain ⟨hout, hst, _⟩ := h
        subst hout
        exact ⟨hst, rfl⟩
  refine ⟨capabilities, frame1, frame2, rfl, hbody, hsends, hstore.1, hstore.2, ?_⟩
  intro asset
  rw [← hstore.1, ← hstore.2]
  exact hcons asset

end CanvasCore
