import CanvasCore.Semantics

/-!
# Asset conservation across a handler

Tracks the total balance of each asset across asset storage maps, live linear
asset bindings and queued sends, and proves a checked, asset-clean handler
changes each total only by capability-gated `assetMint` (+) and `assetBurn`
(-) operations.

The proof uses bookkeeping fields added to `Frame` (`linearAssets`, `minted`,
`burned`) that never affect execution results. `HandlerAssetClean` restricts
handled asset flows to tracked linear forms; untracked asset creation through
`StorageGet` into an asset map, raw-amount asset sends or `payment` deposits is
intentionally outside this theorem until the checker enforces linear asset
provenance for those forms.
-/

namespace CanvasCore

abbrev AssetTags := List (Nat × String)

def tagLookup (tags : AssetTags) (id : Nat) : Option String :=
  match tags.find? (fun entry => entry.1 == id) with
  | some entry => some entry.2
  | none => none

def liveRemove (live : AssetTags) (id : Nat) : AssetTags :=
  live.filter (fun entry => entry.1 != id)

def operandTag (tags : AssetTags) : Operand → Option String
  | .var id => tagLookup tags id
  | _ => none

def mapContribution (entry : List UInt8 × Value) : Nat :=
  match entry.2 with
  | .uint amount => amount
  | _ => 0

def mapAssetTotal (entries : StorageEntries) : Nat :=
  entries.foldl (fun acc entry => acc + mapContribution entry) 0

theorem foldl_add_translate {α : Type} (g : α → Nat) (xs : List α) (start : Nat) :
    xs.foldl (fun acc x => acc + g x) start
      = start + xs.foldl (fun acc x => acc + g x) 0 := by
  induction xs generalizing start with
  | nil => simp
  | cons x rest ih =>
      simp only [List.foldl_cons, Nat.zero_add]
      rw [ih (start + g x), ih (g x)]
      simp [Nat.add_assoc]

theorem foldl_add_append {α : Type} (g : α → Nat) (xs ys : List α) :
    (xs ++ ys).foldl (fun acc x => acc + g x) 0
      = xs.foldl (fun acc x => acc + g x) 0
        + ys.foldl (fun acc x => acc + g x) 0 := by
  rw [List.foldl_append, foldl_add_translate g ys]

theorem mapAssetTotal_append (xs ys : StorageEntries) :
    mapAssetTotal (xs ++ ys) = mapAssetTotal xs + mapAssetTotal ys := by
  unfold mapAssetTotal
  exact foldl_add_append mapContribution xs ys

theorem mapAssetTotal_cons (entry : List UInt8 × Value) (rest : StorageEntries) :
    mapAssetTotal (entry :: rest) = mapContribution entry + mapAssetTotal rest := by
  unfold mapAssetTotal
  simp only [List.foldl_cons, Nat.zero_add]
  rw [foldl_add_translate mapContribution rest (mapContribution entry)]

def fieldIsAsset (field : StorageField) (asset : String) : Bool :=
  match field.ty with
  | .map _ (.asset name) _ => name == asset
  | _ => false

def fieldContribution (field : StorageField) (asset : String)
    (storage : Storage) : Nat :=
  if fieldIsAsset field asset then
    mapAssetTotal (getMapEntries storage field.name)
  else 0

def storageAssetTotal (contract : CoreContract) (asset : String) (storage : Storage) : Nat :=
  contract.storage.foldl
    (fun acc field => acc + fieldContribution field asset storage) 0

def ledgerContribution (entry : String × Nat) (asset : String) : Nat :=
  if entry.1 == asset then entry.2 else 0

def ledgerAssetTotal (ledger : List (String × Nat)) (asset : String) : Nat :=
  ledger.foldl (fun acc entry => acc + ledgerContribution entry asset) 0

def liveContribution (frame : Frame) (id : Nat) (asset : String) : Nat :=
  match tagLookup frame.linearAssets id with
  | some tag =>
      if tag == asset then
        match lookupEnv frame.env id with
        | some (.uint amount) => amount
        | _ => 0
      else 0
  | none => 0

def liveAssetTotal (frame : Frame) (asset : String) : Nat :=
  frame.linearLive.foldl (fun acc id => acc + liveContribution frame id asset) 0

def sendContribution (message : OutgoingMessage) (asset : String) : Nat :=
  match message.asset with
  | some name => if name == asset then message.amount.getD 0 else 0
  | none => 0

def sendAssetTotal (sends : List OutgoingMessage) (asset : String) : Nat :=
  sends.foldl (fun acc message => acc + sendContribution message asset) 0

def frameAssetTotal (frame : Frame) (asset : String) : Nat :=
  storageAssetTotal frame.contract asset frame.storage
    + liveAssetTotal frame asset
    + sendAssetTotal frame.sends asset

theorem ledgerAssetTotal_append (xs ys : List (String × Nat)) (asset : String) :
    ledgerAssetTotal (xs ++ ys) asset = ledgerAssetTotal xs asset + ledgerAssetTotal ys asset := by
  unfold ledgerAssetTotal
  exact foldl_add_append (fun entry => ledgerContribution entry asset) xs ys

theorem ledgerAssetTotal_snoc (xs : List (String × Nat)) (entry : String × Nat)
    (asset : String) :
    ledgerAssetTotal (xs ++ [entry]) asset =
      ledgerAssetTotal xs asset + ledgerContribution entry asset := by
  rw [ledgerAssetTotal_append]
  have h : ledgerAssetTotal [entry] asset = ledgerContribution entry asset := by
    simp only [ledgerAssetTotal, List.foldl_cons, List.foldl_nil, Nat.zero_add]
  rw [h]

theorem sendAssetTotal_append (xs ys : List OutgoingMessage) (asset : String) :
    sendAssetTotal (xs ++ ys) asset = sendAssetTotal xs asset + sendAssetTotal ys asset := by
  unfold sendAssetTotal
  exact foldl_add_append (fun message => sendContribution message asset) xs ys

theorem sendAssetTotal_snoc (xs : List OutgoingMessage) (message : OutgoingMessage)
    (asset : String) :
    sendAssetTotal (xs ++ [message]) asset =
      sendAssetTotal xs asset + sendContribution message asset := by
  rw [sendAssetTotal_append]
  have h : sendAssetTotal [message] asset = sendContribution message asset := by
    simp only [sendAssetTotal, List.foldl_cons, List.foldl_nil, Nat.zero_add]
  rw [h]

theorem find?_eq_none_of_any_false {α : Type} {p : α → Bool} {xs : List α}
    (h : xs.any p = false) : xs.find? p = none := by
  rw [List.find?_eq_none]
  intro x hx hpx
  have hnot := (List.any_eq_false.mp h) x hx
  simp [hpx] at hnot

theorem find?_ne_none_of_any_true {α : Type} {p : α → Bool} {xs : List α}
    (h : xs.any p = true) : xs.find? p ≠ none := by
  induction xs with
  | nil => simp at h
  | cons head rest ih =>
      simp only [List.any_cons] at h
      rw [List.find?_cons]
      cases hp : p head with
      | true => simp
      | false =>
          simp only [hp, Bool.false_or] at h
          simpa using ih h

theorem getMapEntries_setMapEntries_same (storage : Storage) (map : String)
    (entries : StorageEntries) :
    getMapEntries (setMapEntries storage map entries) map = entries := by
  let p : String × StorageEntries → Bool := fun entry => entry.1 == map
  let f : String × StorageEntries → String × StorageEntries :=
    fun entry => if p entry then (map, entries) else entry
  by_cases hany : storage.any p = true
  · have hset : setMapEntries storage map entries = storage.map f := by
      simp [setMapEntries, hany, p, f]
    rw [hset]
    unfold getMapEntries
    have hfind : storage.find? p ≠ none := find?_ne_none_of_any_true hany
    cases h : storage.find? p with
    | none => exact absurd h hfind
    | some found =>
        rcases found with ⟨name, foundEntries⟩
        have hpmap : p (name, foundEntries) = true := List.find?_some h
        have hcomp : p ∘ f = p := by
          funext entry
          rcases entry with ⟨key, value⟩
          show p (f (key, value)) = p (key, value)
          unfold f p
          by_cases hk : key = map
          · subst hk
            simp
          · have hbeq : (key == map) = false := beq_eq_false_iff_ne.mpr hk
            simp [hbeq]
        have hmapped := List.find?_map (p := p) (f := f) (l := storage)
        rw [hcomp] at hmapped
        rw [hmapped, h]
        have hname : name = map := beq_iff_eq.mp hpmap
        have hf : f (name, foundEntries) = (map, entries) := by
          unfold f p
          simp [hname]
        simp [hf]
  · have hfalse : storage.any p = false := by
      cases h : storage.any p <;> simp_all
    have hset : setMapEntries storage map entries = storage ++ [(map, entries)] := by
      simp [setMapEntries, hfalse, p]
    rw [hset]
    unfold getMapEntries
    have hnone : storage.find? (fun entry => entry.1 == map) = none :=
      find?_eq_none_of_any_false hfalse
    rw [List.find?_append]
    simp [hnone, List.find?]

theorem getMapEntries_setMapEntries_ne (storage : Storage) (map other : String)
    (entries : StorageEntries) (hne : other ≠ map) :
    getMapEntries (setMapEntries storage map entries) other =
      getMapEntries storage other := by
  let pm : String × StorageEntries → Bool := fun entry => entry.1 == map
  let po : String × StorageEntries → Bool := fun entry => entry.1 == other
  let f : String × StorageEntries → String × StorageEntries :=
    fun entry => if pm entry then (map, entries) else entry
  by_cases hany : storage.any pm = true
  · have hset : setMapEntries storage map entries = storage.map f := by
      simp [setMapEntries, hany, pm, f]
    rw [hset]
    unfold getMapEntries
    have hcomp : po ∘ f = po := by
      funext entry
      rcases entry with ⟨key, value⟩
      show po (f (key, value)) = po (key, value)
      unfold f pm po
      by_cases hk : key = map
      · rw [hk]
        have h1 : (map == other) = false :=
          beq_eq_false_iff_ne.mpr (fun h => hne h.symm)
        simp [h1]
      · have hbeq : (key == map) = false := beq_eq_false_iff_ne.mpr hk
        simp [hbeq]
    have hmapped := List.find?_map (p := po) (f := f) (l := storage)
    rw [hcomp] at hmapped
    rw [hmapped]
    cases h : storage.find? po with
    | none => rfl
    | some found =>
        rcases found with ⟨name, foundEntries⟩
        have hpo : po (name, foundEntries) = true := List.find?_some h
        have hname : name = other := beq_iff_eq.mp hpo
        have hnotmap : (name == map) = false := by
          simpa [hname] using (beq_eq_false_iff_ne.mpr hne : (other == map) = false)
        have hf : f (name, foundEntries) = (name, foundEntries) := by
          unfold f pm
          simp [hnotmap]
        simp [Option.map, hf]
  · have hfalse : storage.any pm = false := by
      cases h : storage.any pm <;> simp_all
    have hset : setMapEntries storage map entries = storage ++ [(map, entries)] := by
      simp [setMapEntries, hfalse, pm]
    rw [hset]
    unfold getMapEntries
    have hpFalse : po (map, entries) = false := by
      unfold po
      exact beq_eq_false_iff_ne.mpr (fun h => hne h.symm)
    have hlast : ((map, entries).1 == other) = false :=
      beq_eq_false_iff_ne.mpr (fun h => hne h.symm)
    rw [List.find?_append]
    cases h : storage.find? po with
    | none =>
        change storage.find? (fun entry => entry.1 == other) = none at h
        simp [List.find?, hlast]
    | some found =>
        change storage.find? (fun entry => entry.1 == other) = some found at h
        simp [List.find?, hlast]


def UniqueEntryKeys : StorageEntries → Prop
  | [] => True
  | (key, _) :: rest => (∀ entry ∈ rest, entry.1 ≠ key) ∧ UniqueEntryKeys rest

def keyAbsent (entries : StorageEntries) (key : List UInt8) : Prop :=
  ∀ entry ∈ entries, entry.1 ≠ key

theorem keyAbsent_tail {key : List UInt8} {value : Value} {rest : StorageEntries}
    (h : UniqueEntryKeys ((key, value) :: rest)) : keyAbsent rest key :=
  h.1

theorem unique_tail {key : List UInt8} {value : Value} {rest : StorageEntries}
    (h : UniqueEntryKeys ((key, value) :: rest)) : UniqueEntryKeys rest :=
  h.2

theorem keyAbsent_of_head_ne {headKey key : List UInt8} {headValue : Value}
    {rest : StorageEntries} (_hne : headKey ≠ key)
    (h : keyAbsent ((headKey, headValue) :: rest) key) : keyAbsent rest key :=
  fun entry he => h entry (List.mem_cons_of_mem _ he)

theorem map_update_absent (entries : StorageEntries) (key : List UInt8) (value : Value)
    (h : keyAbsent entries key) :
    entries.map (fun entry => if entry.1 == key then (key, value) else entry) = entries := by
  induction entries with
  | nil => rfl
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      have hhead : headKey ≠ key := h (headKey, headValue) (by simp)
      have hrest : keyAbsent rest key := keyAbsent_of_head_ne hhead h
      have hbeq : (headKey == key) = false := beq_eq_false_iff_ne.mpr hhead
      rw [List.map_cons]
      simp only [hbeq, Bool.false_eq_true, ite_false, ih hrest]

theorem filter_absent (entries : StorageEntries) (key : List UInt8)
    (h : keyAbsent entries key) :
    entries.filter (fun entry => entry.1 != key) = entries := by
  induction entries with
  | nil => rfl
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      have hhead : headKey ≠ key := h (headKey, headValue) (by simp)
      have hrest : keyAbsent rest key := keyAbsent_of_head_ne hhead h
      have hbne : (headKey != key) = true := bne_iff_ne.mpr hhead
      rw [List.filter_cons]
      simp only [hbne, ite_true, ih hrest]

theorem mapContribution_pair_eq_stored (key : List UInt8) (value : Value) :
    mapContribution (key, value) = storedAmount [(key, value)] key := by
  cases value <;> simp [mapContribution, storedAmount, getStored, List.find?]

theorem storedAmount_head_ne {headKey key : List UInt8} {headValue : Value}
    {rest : StorageEntries} (hne : headKey ≠ key) :
    storedAmount ((headKey, headValue) :: rest) key = storedAmount rest key := by
  have hbeq : (headKey == key) = false := beq_eq_false_iff_ne.mpr hne
  simp [storedAmount, getStored, List.find?, hbeq]

theorem mapAssetTotal_putStored_uint (entries : StorageEntries) (key : List UInt8)
    (next : Nat) (huniq : UniqueEntryKeys entries) :
    mapAssetTotal (putStored entries key (.uint next)) + storedAmount entries key
      = mapAssetTotal entries + next := by
  induction entries with
  | nil =>
      simp [putStored, mapAssetTotal, mapContribution, storedAmount, getStored, List.find?]
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      have hrestUnique : UniqueEntryKeys rest := unique_tail huniq
      by_cases hkey : headKey = key
      · have hkeyEq : headKey = key := hkey
        have hkeyBeq : (headKey == key) = true := beq_iff_eq.mpr hkeyEq
        have habsent : keyAbsent rest key := by
          rw [← hkeyEq]
          exact keyAbsent_tail huniq
        have hmap : putStored ((headKey, headValue) :: rest) key (.uint next)
            = (key, .uint next) :: rest := by
          have hany : List.any ((headKey, headValue) :: rest)
              (fun entry => entry.1 == key) = true := by simp [hkeyBeq]
          simp only [putStored, hany, ite_true, List.map_cons]
          have hrestEq : rest.map
              (fun entry => if entry.1 = key then (key, .uint next) else entry) = rest := by
            simpa using map_update_absent rest key (.uint next) habsent
          simp [hkeyEq, hrestEq]
        rw [hmap]
        have hmapTotalNew := mapAssetTotal_cons (key, (.uint next)) rest
        have hmapTotalOld := mapAssetTotal_cons (headKey, headValue) rest
        have hstoredHead : storedAmount ((headKey, headValue) :: rest) key
            = mapContribution (headKey, headValue) := by
          have hpair : mapContribution (headKey, headValue)
              = storedAmount [(headKey, headValue)] headKey :=
            mapContribution_pair_eq_stored headKey headValue
          have hkey2 : key = headKey := hkeyEq.symm
          rw [hkey2, hpair]
          simp [storedAmount, getStored, List.find?]
        have hnextVal : mapContribution (key, (.uint next)) = next := by simp [mapContribution]
        rw [hmapTotalNew, hmapTotalOld, hstoredHead, hnextVal]
        omega
      · have hbeq : (headKey == key) = false := beq_eq_false_iff_ne.mpr hkey
        have hstored : storedAmount ((headKey, headValue) :: rest) key
            = storedAmount rest key := storedAmount_head_ne hkey
        have hmapTotal : mapAssetTotal ((headKey, headValue) :: rest)
            = mapContribution (headKey, headValue) + mapAssetTotal rest :=
          mapAssetTotal_cons _ _
        have hput : putStored ((headKey, headValue) :: rest) key (.uint next)
            = (headKey, headValue) :: putStored rest key (.uint next) := by
          by_cases hanyTail : rest.any (fun entry => entry.1 == key) = true
          · simp [putStored, hkey, hbeq, hanyTail, List.map_cons]
          · have hanyFalse : rest.any (fun entry => entry.1 == key) = false := by
              cases h : rest.any (fun entry => entry.1 == key) <;> simp_all
            simp [putStored, hbeq, hanyTail]
        rw [hput, mapAssetTotal_cons (headKey, headValue), hstored, hmapTotal]
        have hrec := ih hrestUnique
        rw [Nat.add_assoc, hrec]
        omega

theorem mapAssetTotal_removeStored (entries : StorageEntries) (key : List UInt8)
    (huniq : UniqueEntryKeys entries) :
    mapAssetTotal (removeStored entries key) + storedAmount entries key
      = mapAssetTotal entries := by
  induction entries with
  | nil => simp [removeStored, mapAssetTotal, storedAmount, getStored, List.find?]
  | cons head rest ih =>
      rcases head with ⟨headKey, headValue⟩
      have hrestUnique : UniqueEntryKeys rest := unique_tail huniq
      by_cases hkey : headKey = key
      · have hkeyBeq : (headKey == key) = true := beq_iff_eq.mpr hkey
        have habsent : keyAbsent rest key := by
          rw [← hkey]
          exact keyAbsent_tail huniq
        have hfilter : removeStored ((headKey, headValue) :: rest) key = rest := by
          unfold removeStored
          have hbne : (headKey != key) = false := by simp [hkey]
          simp only [List.filter_cons, hbne, Bool.false_eq_true, ite_false]
          exact filter_absent rest key habsent
        rw [hfilter]
        have hstoredHead : storedAmount ((headKey, headValue) :: rest) key
            = mapContribution (headKey, headValue) := by
          have hpair : mapContribution (headKey, headValue)
              = storedAmount [(headKey, headValue)] headKey :=
            mapContribution_pair_eq_stored headKey headValue
          have hkey2 : key = headKey := hkey.symm
          rw [hkey2, hpair]
          simp [storedAmount, getStored, List.find?]
        rw [hstoredHead, mapAssetTotal_cons]
        omega
      · have hbeq : (headKey == key) = false := beq_eq_false_iff_ne.mpr hkey
        have hbne : (headKey != key) = true := bne_iff_ne.mpr hkey
        have hstored : storedAmount ((headKey, headValue) :: rest) key
            = storedAmount rest key := storedAmount_head_ne hkey
        have hfilter : removeStored ((headKey, headValue) :: rest) key
            = (headKey, headValue) :: removeStored rest key := by
          unfold removeStored
          simp only [List.filter_cons, hbne, ite_true]
        rw [hfilter, mapAssetTotal_cons]
        have hmapTotal : mapAssetTotal ((headKey, headValue) :: rest)
            = mapContribution (headKey, headValue) + mapAssetTotal rest :=
          mapAssetTotal_cons _ _
        rw [hstored, hmapTotal]
        have hrec := ih hrestUnique
        rw [← hrec]
        omega


theorem foldl_add_cons_zero {α : Type} (g : α → Nat) (x : α) (xs : List α) :
    (x :: xs).foldl (fun acc y => acc + g y) 0
      = g x + xs.foldl (fun acc y => acc + g y) 0 := by
  simp only [List.foldl_cons, Nat.zero_add]
  exact foldl_add_translate g xs (g x)

def UniqueFieldNames : List StorageField → Prop
  | [] => True
  | field :: rest => (∀ other ∈ rest, other.name ≠ field.name) ∧ UniqueFieldNames rest

theorem fieldContribution_same_map (field : StorageField) (asset map : String)
    (storage : Storage) (entries : StorageEntries) (hname : field.name = map) :
    fieldContribution field asset (setMapEntries storage map entries)
      = if fieldIsAsset field asset then mapAssetTotal entries else 0 := by
  unfold fieldContribution
  rw [← hname]
  have hget : getMapEntries (setMapEntries storage field.name entries) field.name = entries :=
    getMapEntries_setMapEntries_same storage field.name entries
  simp [hget]

theorem fieldContribution_ne_map (field : StorageField) (asset map : String)
    (storage : Storage) (entries : StorageEntries) (hne : field.name ≠ map) :
    fieldContribution field asset (setMapEntries storage map entries)
      = fieldContribution field asset storage := by
  unfold fieldContribution
  rw [getMapEntries_setMapEntries_ne storage map field.name entries hne]

theorem fold_fields_unchanged_of_absent (fields : List StorageField) (asset map : String)
    (storage : Storage) (entries : StorageEntries)
    (habsent : ∀ field ∈ fields, field.name ≠ map) :
    fields.foldl (fun acc field => acc + fieldContribution field asset
      (setMapEntries storage map entries)) 0
      = fields.foldl (fun acc field => acc + fieldContribution field asset storage) 0 := by
  induction fields with
  | nil => rfl
  | cons field rest ih =>
      have hne : field.name ≠ map := habsent field (by simp)
      have hrest : ∀ other ∈ rest, other.name ≠ map :=
        fun other hmem => habsent other (List.mem_cons_of_mem _ hmem)
      rw [foldl_add_cons_zero (fun f => fieldContribution f asset (setMapEntries storage map entries))]
      rw [foldl_add_cons_zero (fun f => fieldContribution f asset storage)]
      rw [fieldContribution_ne_map field asset map storage entries hne, ih hrest]

theorem fold_fields_setMapEntries_aux (fields : List StorageField) (asset map : String)
    (storage : Storage) (entries : StorageEntries)
    (huniq : UniqueFieldNames fields) :
    (if fields.any (fun field => field.name == map && fieldIsAsset field asset) then
      fields.foldl (fun acc field => acc + fieldContribution field asset
        (setMapEntries storage map entries)) 0
        + mapAssetTotal (getMapEntries storage map)
      = fields.foldl (fun acc field => acc + fieldContribution field asset storage) 0
        + mapAssetTotal entries
    else
      fields.foldl (fun acc field => acc + fieldContribution field asset
        (setMapEntries storage map entries)) 0
      = fields.foldl (fun acc field => acc + fieldContribution field asset storage) 0) := by
  induction fields with
  | nil => simp
  | cons field rest ih =>
      rcases huniq with ⟨hrestNe, hrestUnique⟩
      by_cases hname : field.name = map
      · have hrestAbsent : ∀ other ∈ rest, other.name ≠ map := by
          intro other hmem
          have hneName := hrestNe other hmem
          rw [hname] at hneName
          exact hneName
        have hrestEq := fold_fields_unchanged_of_absent rest asset map storage entries hrestAbsent
        have hanyRest : rest.any (fun field => field.name == map && fieldIsAsset field asset) = false := by
          rw [List.any_eq_false]
          intro other hmem
          have hneName := hrestNe other hmem
          rw [hname] at hneName
          have hbeq : (other.name == map) = false := beq_eq_false_iff_ne.mpr hneName
          simp [hbeq]
        have hanyCons : ((field :: rest).any (fun field => field.name == map && fieldIsAsset field asset))
            = (field.name == map && fieldIsAsset field asset) := by
          simp [hanyRest, List.any_cons]
        have hfieldNameBeq : (field.name == map) = true := beq_iff_eq.mpr hname
        have hfieldNew := fieldContribution_same_map field asset map storage entries hname
        have hfieldOld : fieldContribution field asset storage
            = if fieldIsAsset field asset then mapAssetTotal (getMapEntries storage map) else 0 := by
          unfold fieldContribution
          rw [hname]
        rw [hanyCons]
        rw [foldl_add_cons_zero (fun f => fieldContribution f asset (setMapEntries storage map entries))]
        rw [foldl_add_cons_zero (fun f => fieldContribution f asset storage)]
        rw [hrestEq, hfieldNew, hfieldOld]
        cases hasset : fieldIsAsset field asset <;> simp [hfieldNameBeq] <;> try omega
      · have hbeqFalse : (field.name == map) = false := beq_eq_false_iff_ne.mpr hname
        have hfieldEq := fieldContribution_ne_map field asset map storage entries hname
        have hanyCons : ((field :: rest).any (fun field => field.name == map && fieldIsAsset field asset))
            = rest.any (fun field => field.name == map && fieldIsAsset field asset) := by
          simp [hbeqFalse, List.any_cons]
        rw [hanyCons]
        rw [foldl_add_cons_zero (fun f => fieldContribution f asset (setMapEntries storage map entries))]
        rw [foldl_add_cons_zero (fun f => fieldContribution f asset storage)]
        rw [hfieldEq]
        have ih' := ih hrestUnique
        cases hrest : rest.any (fun field => field.name == map && fieldIsAsset field asset)
        · simp only [hrest, Bool.false_eq_true, ite_false] at ih' ⊢
          rw [ih']
        · simp only [hrest, ite_true] at ih' ⊢
          simp only [Nat.add_assoc]
          rw [ih']

theorem storageAssetTotal_setMapEntries_same_asset (contract : CoreContract) (asset map : String)
    (storage : Storage) (entries : StorageEntries)
    (huniq : UniqueFieldNames contract.storage)
    (hany : contract.storage.any (fun field => field.name == map && fieldIsAsset field asset) = true) :
    storageAssetTotal contract asset (setMapEntries storage map entries)
      + mapAssetTotal (getMapEntries storage map)
    = storageAssetTotal contract asset storage + mapAssetTotal entries := by
  unfold storageAssetTotal
  have haux := fold_fields_setMapEntries_aux contract.storage asset map storage entries huniq
  simpa [hany] using haux

theorem storageAssetTotal_setMapEntries_absent (contract : CoreContract) (asset map : String)
    (storage : Storage) (entries : StorageEntries)
    (huniq : UniqueFieldNames contract.storage)
    (hany : contract.storage.any (fun field => field.name == map && fieldIsAsset field asset) = false) :
    storageAssetTotal contract asset (setMapEntries storage map entries)
      = storageAssetTotal contract asset storage := by
  unfold storageAssetTotal
  have haux := fold_fields_setMapEntries_aux contract.storage asset map storage entries huniq
  simpa [hany] using haux


theorem tagLookup_cons_same (id : Nat) (asset : String) (tags : AssetTags) :
    tagLookup ((id, asset) :: tags) id = some asset := by
  unfold tagLookup
  have hbeq : (id == id) = true := by simp
  simp only [List.find?_cons, hbeq]

theorem tagLookup_cons_ne (id other : Nat) (asset : String) (tags : AssetTags)
    (hne : other ≠ id) : tagLookup ((id, asset) :: tags) other = tagLookup tags other := by
  unfold tagLookup
  have hbeq : (id == other) = false := beq_eq_false_iff_ne.mpr (fun h => hne h.symm)
  simp only [List.find?_cons, hbeq]

theorem lookupEnv_cons_ne (id other : Nat) (value : Value) (env : List (Nat × Value))
    (hne : other ≠ id) : lookupEnv ((id, value) :: env) other = lookupEnv env other := by
  unfold lookupEnv
  have hbeq : (id == other) = false := beq_eq_false_iff_ne.mpr (fun h => hne h.symm)
  simp only [List.find?_cons, hbeq]

theorem foldl_nat_congr {α : Type} (xs : List α) (f g : α → Nat)
    (h : ∀ x ∈ xs, f x = g x) :
    xs.foldl (fun acc x => acc + f x) 0 = xs.foldl (fun acc x => acc + g x) 0 := by
  induction xs with
  | nil => rfl
  | cons x rest ih =>
      have hx : f x = g x := h x (by simp)
      have hrest : ∀ y ∈ rest, f y = g y := fun y hy => h y (List.mem_cons_of_mem _ hy)
      rw [foldl_add_cons_zero f, foldl_add_cons_zero g, hx, ih hrest]

theorem foldl_nat_filter_ne_add (g : Nat → Nat) (xs : List Nat) (id : Nat)
    (hnodup : xs.Nodup) (hmem : id ∈ xs) :
    xs.foldl (fun acc x => acc + g x) 0
      = (xs.filter (fun x => x != id)).foldl (fun acc x => acc + g x) 0 + g id := by
  induction xs with
  | nil => simp at hmem
  | cons head rest ih =>
      rw [List.nodup_cons] at hnodup
      rcases hnodup with ⟨hnotin, hrestNodup⟩
      by_cases hhead : head = id
      · subst hhead
        have hrestNotMem : head ∉ rest := hnotin
        have hfilterRest : rest.filter (fun x => x != head) = rest := by
          apply List.filter_eq_self.mpr
          intro x hx
          have : x ≠ head := fun h => hrestNotMem (h ▸ hx)
          exact bne_iff_ne.mpr this
        rw [foldl_add_cons_zero g head rest]
        have hbne : (head != head) = false := by simp
        simp only [List.filter_cons, hbne, Bool.false_eq_true, ite_false, hfilterRest]
        omega
      · have hmemRest : id ∈ rest := by
          rcases List.mem_cons.mp hmem with hEq | hMem
          · exact absurd hEq.symm hhead
          · exact hMem
        have ih' := ih hrestNodup hmemRest
        have hbne : (head != id) = true := bne_iff_ne.mpr hhead
        rw [foldl_add_cons_zero g head rest]
        simp only [List.filter_cons, hbne, ite_true]
        rw [foldl_add_cons_zero g head (List.filter (fun x => x != id) rest)]
        rw [ih']
        omega

theorem liveAssetTotal_remove (frame : Frame) (id : Nat) (asset : String)
    (hnodup : frame.linearLive.Nodup) (hmem : id ∈ frame.linearLive) :
    liveAssetTotal frame asset
      = liveAssetTotal { frame with linearLive := frame.linearLive.filter (fun x => x != id) } asset
        + liveContribution frame id asset := by
  unfold liveAssetTotal
  exact foldl_nat_filter_ne_add (fun x => liveContribution frame x asset)
    frame.linearLive id hnodup hmem

theorem liveAssetTotal_remove_zero (frame : Frame) (id : Nat) (asset : String)
    (hnodup : frame.linearLive.Nodup) (hmem : id ∈ frame.linearLive)
    (hzero : liveContribution frame id asset = 0) :
    liveAssetTotal { frame with linearLive := frame.linearLive.filter (fun x => x != id) } asset
      = liveAssetTotal frame asset := by
  have h := liveAssetTotal_remove frame id asset hnodup hmem
  rw [hzero, Nat.add_zero] at h
  exact h.symm

theorem liveAssetTotal_add_bind (frame : Frame) (id : Nat) (asset : String)
    (amount : Nat) (asset' : String) (hnotmem : id ∉ frame.linearLive) :
    liveAssetTotal {
        frame with
        env := (id, .uint amount) :: frame.env
        linearLive := id :: frame.linearLive
        linearAssets := (id, asset) :: frame.linearAssets
      } asset'
      = liveAssetTotal frame asset' + (if asset == asset' then amount else 0) := by
  unfold liveAssetTotal
  rw [foldl_add_cons_zero]
  have hcongr :
      frame.linearLive.foldl
        (fun acc x => acc + liveContribution {
          frame with
          env := (id, .uint amount) :: frame.env
          linearLive := id :: frame.linearLive
          linearAssets := (id, asset) :: frame.linearAssets
        } x asset') 0
      = frame.linearLive.foldl (fun acc x => acc + liveContribution frame x asset') 0 := by
    apply foldl_nat_congr
    intro x hx
    have hne : x ≠ id := fun h => hnotmem (h ▸ hx)
    unfold liveContribution
    rw [tagLookup_cons_ne id x asset frame.linearAssets hne,
        lookupEnv_cons_ne id x (.uint amount) frame.env hne]
  rw [hcongr]
  unfold liveContribution
  rw [tagLookup_cons_same, lookupEnv]
  simp [List.find?, beq_iff_eq]
  by_cases h : asset = asset' <;> simp [h, Nat.add_comm]

structure AssetState where
  tags : AssetTags := []
  live : AssetTags := []
  used : List Nat := []

def clearTag (tags : AssetTags) (operand : Operand) : Bool :=
  (operandTag tags operand).isNone

def allClear (tags : AssetTags) (operands : List Operand) : Bool :=
  operands.all (fun operand => clearTag tags operand)

def consumeLiveOperand (st : AssetState) (operand : Operand) (asset : String) :
    Option AssetState :=
  match operand with
  | .var id =>
      if (tagLookup st.tags id == some asset) && st.live.contains (id, asset) then
        some { st with live := liveRemove st.live id }
      else none
  | _ => none

def checkExprAssets (_contract : CoreContract) (st : AssetState) :
    ExprKind → Option AssetState
  | .const _ | .param _ | .callerAddress | .contractId | .blockHeight | .now | .payment =>
      some st
  | .checkedBinOp _ left right | .compare _ left right
  | .logicalAnd left right | .logicalOr left right =>
      if clearTag st.tags left && clearTag st.tags right then some st else none
  | .not operand | .hashSha256 operand =>
      if clearTag st.tags operand then some st else none
  | .verifySignature message signature publicKey =>
      if clearTag st.tags message && clearTag st.tags signature &&
         clearTag st.tags publicKey then some st else none
  | .chronoQuery _ inputs =>
      if allClear st.tags inputs then some st else none
  | .storageGet _ key =>
      if clearTag st.tags key then some st else none
  | .storageTake _ key amount =>
      if clearTag st.tags key && clearTag st.tags amount then some st else none
  | .assetMint _ _ amount =>
      if clearTag st.tags amount then some st else none
  | .assetMerge asset left right =>
      match consumeLiveOperand st left asset with
      | none => none
      | some st1 => consumeLiveOperand st1 right asset
  | .assetBurn asset _ value =>
      consumeLiveOperand st value asset
  | .contractView contract _ args _ =>
      if clearTag st.tags contract && allClear st.tags args then some st else none

def checkBindAssets (contract : CoreContract) (handler : Handler) (st : AssetState)
    (result : Nat) (linear : Bool) (expr : ExprKind) : Option AssetState :=
  match checkExprAssets contract st expr with
  | none => none
  | some st1 =>
      if st.used.contains result then none
      else
        match exprAssetTag contract handler expr with
        | some asset =>
            if linear then
              some {
                tags := (result, asset) :: st1.tags
                live := (result, asset) :: st1.live
                used := result :: st1.used
              }
            else none
        | none =>
            some { st1 with used := result :: st1.used }

def checkPutAssets (contract : CoreContract) (st : AssetState) (map : String)
    (key value : Operand) : Option AssetState :=
  if !clearTag st.tags key then none
  else
    match contractMapAsset? contract map with
    | some asset =>
        match value with
        | .var id =>
            if (tagLookup st.tags id == some asset) && st.live.contains (id, asset) then
              some { st with live := liveRemove st.live id }
            else none
        | _ => none
    | none =>
        if clearTag st.tags value then some st else none

def checkSendAssets (_contract : CoreContract) (st : AssetState)
    (send : SendMessage) : Option AssetState :=
  if !clearTag st.tags send.recipient || !allClear st.tags send.args then none
  else
    match send.value with
    | none => some st
    | some transfer =>
        match transfer.amount with
        | .var id =>
            if (tagLookup st.tags id == some transfer.asset) &&
               st.live.contains (id, transfer.asset) then
              some { st with live := liveRemove st.live id }
            else none
        | _ => none

def checkStmtAssets (contract : CoreContract) (handler : Handler) (st : AssetState)
    (stmt : Stmt) : Option AssetState :=
  match stmt with
  | .bind result linear expr => checkBindAssets contract handler st result linear expr
  | .putStorage map key value => checkPutAssets contract st map key value
  | .setState _ | .revert _ => some st
  | .emit _ data => if allClear st.tags data then some st else none
  | .ite _ _ _ => none

def checkStmtsAssets (contract : CoreContract) (handler : Handler) (st : AssetState)
    (stmts : List Stmt) : Option AssetState :=
  match stmts with
  | [] => some st
  | stmt :: rest =>
      match checkStmtAssets contract handler st stmt with
      | none => none
      | some next => checkStmtsAssets contract handler next rest

def checkSendsAssets (contract : CoreContract) :
    List SendMessage → AssetState → Option AssetState
  | [], st => some st
  | send :: rest, st =>
      match checkSendAssets contract st send with
      | none => none
      | some next => checkSendsAssets contract rest next

def handlerAssetCheck (contract : CoreContract) (handler : Handler) : Option AssetState :=
  match checkStmtsAssets contract handler {} handler.body with
  | none => none
  | some bodyState =>
      match checkSendsAssets contract handler.sends bodyState with
      | none => none
      | some final =>
          if final.live.isEmpty then some final else none


def LiveMatch (st : AssetState) (frame : Frame) : Prop :=
  frame.linearLive.Nodup ∧
  (∀ id asset, (id, asset) ∈ st.live →
    id ∈ frame.linearLive ∧
    tagLookup frame.linearAssets id = some asset ∧
    ∃ amount, lookupEnv frame.env id = some (.uint amount)) ∧
  (∀ id asset, tagLookup st.tags id = some asset →
    tagLookup frame.linearAssets id = some asset) ∧
  (∀ id asset, tagLookup frame.linearAssets id = some asset →
    st.used.contains id = true) ∧
  (∀ id asset, id ∈ frame.linearLive →
    tagLookup frame.linearAssets id = some asset →
    tagLookup st.tags id = some asset) ∧
  (∀ id asset, id ∈ frame.linearLive →
    tagLookup frame.linearAssets id = some asset →
    (id, asset) ∈ st.live)

theorem evalOperand_var_live_frame (frame : Frame) (id : Nat) (value : Value)
    (frame' : Frame) (hlive : id ∈ frame.linearLive)
    (h : evalOperand frame (.var id) = .ok (value, frame')) :
    ∃ envValue, lookupEnv frame.env id = some envValue ∧ value = envValue ∧
      frame' = { frame with
        linearLive := frame.linearLive.filter (fun x => x != id)
        linearConsumed := id :: frame.linearConsumed } := by
  unfold evalOperand at h
  have hcont : frame.linearLive.contains id = true := List.contains_iff_mem.mpr hlive
  simp only [hcont, ite_true] at h
  cases hlookup : lookupEnv frame.env id with
  | none => simp [hlookup] at h
  | some envValue =>
      rw [hlookup] at h
      simp only [Except.ok.injEq, Prod.mk.injEq] at h
      refine ⟨envValue, rfl, h.1.symm, h.2.symm⟩

theorem evalOperand_var_not_live_ok (frame : Frame) (id : Nat) (value : Value)
    (frame' : Frame) (hnotlive : id ∉ frame.linearLive)
    (h : evalOperand frame (.var id) = .ok (value, frame')) :
    ∃ envValue, lookupEnv frame.env id = some envValue ∧ value = envValue ∧ frame' = frame := by
  have hcontBool : frame.linearLive.contains id = false := by
    cases hc : frame.linearLive.contains id
    · rfl
    · exact absurd (List.contains_iff_mem.mp hc) hnotlive
  cases hconsBool : frame.linearConsumed.contains id with
  | true =>
      unfold evalOperand at h
      simp only [hcontBool, hconsBool] at h
      simp at h
  | false =>
      unfold evalOperand at h
      simp only [hcontBool, hconsBool, Bool.false_eq_true, ite_false] at h
      cases hlookup : lookupEnv frame.env id with
      | none => simp [hlookup] at h
      | some envValue =>
          rw [hlookup] at h
          simp only [Except.ok.injEq, Prod.mk.injEq] at h
          exact ⟨envValue, rfl, h.1.symm, h.2.symm⟩

theorem evalOperand_lit_frame (frame : Frame) (literal : Literal) (value : Value)
    (frame' : Frame) (h : evalOperand frame (.lit literal) = .ok (value, frame')) :
    value = literalValue literal ∧ frame' = frame := by
  unfold evalOperand at h
  cases h
  exact ⟨rfl, rfl⟩

theorem evalOperand_param_frame (frame : Frame) (index : Nat) (value : Value)
    (frame' : Frame) (h : evalOperand frame (.param index) = .ok (value, frame')) :
    ∃ arg, frame.args[index]? = some arg ∧ value = arg ∧ frame' = frame := by
  cases harg : frame.args[index]? with
  | none => simp [evalOperand, harg] at h
  | some arg =>
      simp only [evalOperand, harg, Except.ok.injEq, Prod.mk.injEq] at h
      exact ⟨arg, rfl, h.1.symm, h.2.symm⟩

theorem tag_none_live_contribution_zero (frame : Frame) (id : Nat) (asset : String)
    (hnone : tagLookup frame.linearAssets id = none) :
    liveContribution frame id asset = 0 := by
  unfold liveContribution
  rw [hnone]

theorem evalOperand_consume_asset (st : AssetState) (frame : Frame) (id : Nat)
    (asset : String) (value : Value) (frame' : Frame)
    (hmatch : LiveMatch st frame)
    (hlive : (id, asset) ∈ st.live)
    (h : evalOperand frame (.var id) = .ok (value, frame')) :
    (∃ amount, value = .uint amount ∧
      frame' = { frame with
        linearLive := frame.linearLive.filter (fun x => x != id)
        linearConsumed := id :: frame.linearConsumed } ∧
      ∀ asset', liveAssetTotal frame asset' =
        liveAssetTotal frame' asset' + (if asset == asset' then amount else 0)) ∧
    LiveMatch { st with live := liveRemove st.live id } frame' := by
  have hprop := hmatch.2.1 id asset hlive
  rcases hprop with ⟨hmemLive, htag, amount, henv⟩
  obtain ⟨envValue, henvEq, hval, hframe⟩ :=
    evalOperand_var_live_frame frame id value frame' hmemLive h
  rw [henv] at henvEq
  injection henvEq with hvalEq
  have hvalue : value = .uint amount := by
    rw [hval, hvalEq]
  constructor
  · refine ⟨amount, hvalue, hframe, ?_⟩
    intro asset'
    have hnodup := hmatch.1
    have hcont := liveContribution frame id asset'
    -- evaluate contribution of this id
    have htagId : tagLookup frame.linearAssets id = some asset := htag
    have hrem := liveAssetTotal_remove frame id asset' hnodup hmemLive
    have hcontrib : liveContribution frame id asset'
        = if asset == asset' then amount else 0 := by
      unfold liveContribution
      rw [htagId]
      by_cases hass : (asset == asset') = true
      · have hassetEq : asset = asset' := beq_iff_eq.mp hass
        subst hassetEq
        simp only
        rw [henv]
      · have hassetNe : asset ≠ asset' := fun h => hass (beq_iff_eq.mpr h)
        have hfalse : (asset == asset') = false := beq_eq_false_iff_ne.mpr hassetNe
        simp [hfalse]
    have hrem' := hrem
    rw [hcontrib] at hrem'
    have hfinal : liveAssetTotal frame' asset'
        = liveAssetTotal { frame with linearLive := frame.linearLive.filter (fun x => x != id) } asset' := by
      rw [hframe]
      simp only [liveAssetTotal, liveContribution]
    rw [hfinal]
    exact hrem' 
  · rcases hmatch with ⟨hnodup, hliveProp, htags, hused, hconverse, hliveBack⟩
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
    · -- linearLive Nodup after filter
      rw [hframe]
      exact hnodup.filter (fun x => x != id)
    · intro id' asset' hmem
      rw [hframe]
      -- (id',asset') ∈ liveRemove st.live id means id' ≠ id
      have hmem' : (id', asset') ∈ st.live ∧ id' ≠ id := by
        simpa [liveRemove, List.mem_filter] using hmem
      have hlive' := hliveProp id' asset' hmem'.1
      rcases hlive' with ⟨hmemLive, htag', henv'⟩
      refine ⟨?_, htag', henv'⟩
      simp only [List.mem_filter]
      exact ⟨hmemLive, by simp [hmem'.2]⟩
    · intro id' asset' htag'
      rw [hframe]
      exact htags id' asset' htag'
    · intro id' asset' htag'
      rw [hframe] at htag'
      exact hused id' asset' htag'
    · intro id' asset' hmem htag'
      rw [hframe] at hmem htag'
      rcases (by simpa [List.mem_filter] using hmem) with ⟨hmemLive, hneBool⟩
      have hne : id' ≠ id := fun heq => by
        subst heq
        simp at hneBool
      exact hconverse id' asset' hmemLive htag'
    · intro id' asset' hmem htag'
      rw [hframe] at hmem htag'
      rcases (by simpa [List.mem_filter] using hmem) with ⟨hmemLive, hneBool⟩
      have hne : id' ≠ id := fun heq => by
        subst heq
        simp at hneBool
      have hback := hliveBack id' asset' hmemLive htag'
      simpa [liveRemove, List.mem_filter, hne] using hback

theorem evalOperand_clear (st : AssetState) (frame frame' : Frame)
    (op : Operand) (value : Value)
    (hclear : operandTag st.tags op = none)
    (hmatch : LiveMatch st frame)
    (h : evalOperand frame op = .ok (value, frame')) :
    frame'.contract = frame.contract ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events ∧
    frame'.sends = frame.sends ∧
    frame'.minted = frame.minted ∧
    frame'.burned = frame.burned ∧
    frame'.linearAssets = frame.linearAssets ∧
    frame'.env = frame.env ∧
    frame'.linearLive.Nodup ∧
    (∀ asset, liveAssetTotal frame' asset = liveAssetTotal frame asset) ∧
    LiveMatch st frame' := by
  cases op with
  | lit literal =>
      obtain ⟨_, hframe⟩ := evalOperand_lit_frame frame literal value frame' h
      subst hframe
      exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hmatch.1,
        fun _ => rfl, hmatch⟩
  | param index =>
      obtain ⟨_, _, _, hframe⟩ := evalOperand_param_frame frame index value frame' h
      subst hframe
      exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hmatch.1,
        fun _ => rfl, hmatch⟩
  | var id =>
      simp only [operandTag] at hclear
      by_cases hlive : id ∈ frame.linearLive
      · have htagNone : tagLookup frame.linearAssets id = none := by
          cases htag : tagLookup frame.linearAssets id with
          | none => rfl
          | some asset =>
              have hback := hmatch.2.2.2.2.1 id asset hlive htag
              rw [hclear] at hback
              cases hback
        obtain ⟨envValue, henv, hval, hframe⟩ :=
          evalOperand_var_live_frame frame id value frame' hlive h
        have hliveTotal : ∀ asset, liveAssetTotal frame' asset = liveAssetTotal frame asset := by
          intro asset
          have hzero := tag_none_live_contribution_zero frame id asset htagNone
          have hrem := liveAssetTotal_remove_zero frame id asset hmatch.1 hlive hzero
          rw [hframe]
          simpa only [liveAssetTotal, liveContribution] using hrem
        have hnodup' : frame'.linearLive.Nodup := by
          rw [hframe]
          exact hmatch.1.filter (fun x => x != id)
        have hmatch' : LiveMatch st frame' := by
          rcases hmatch with ⟨hnodup, hliveProp, htags, hused, hconverse, hliveBack⟩
          refine ⟨hnodup', ?_, ?_, ?_, ?_, ?_⟩
          · intro id' asset' hmem
            obtain ⟨hmemLive, htag', henv'⟩ := hliveProp id' asset' hmem
            have hne : id' ≠ id := by
              intro heq
              subst heq
              have hstatic := hconverse id' asset' hmemLive htag'
              rw [hclear] at hstatic
              cases hstatic
            refine ⟨?_, ?_, ?_⟩
            · rw [hframe]
              simp only [List.mem_filter]
              exact ⟨hmemLive, by simp [hne]⟩
            · rw [hframe]
              exact htag'
            · rw [hframe]
              exact henv'
          · intro id' asset' htag'
            rw [hframe]
            exact htags id' asset' htag'
          · intro id' asset' htag'
            rw [hframe] at htag'
            exact hused id' asset' htag'
          · intro id' asset' hmem htag'
            rw [hframe] at hmem htag'
            rcases (by simpa [List.mem_filter] using hmem) with ⟨hmemLive, hneBool⟩
            have hne : id' ≠ id := fun heq => by subst heq; simp at hneBool
            exact hconverse id' asset' hmemLive htag'
          · intro id' asset' hmem htag'
            rw [hframe] at hmem htag'
            rcases (by simpa [List.mem_filter] using hmem) with ⟨hmemLive, hneBool⟩
            have hne : id' ≠ id := fun heq => by subst heq; simp at hneBool
            exact hliveBack id' asset' hmemLive htag'
        refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, hnodup', hliveTotal, hmatch'⟩ <;>
          rw [hframe] <;> rfl
      · obtain ⟨envValue, henv, hval, hframe⟩ :=
          evalOperand_var_not_live_ok frame id value frame' hlive h
        subst hframe
        exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hmatch.1,
          fun _ => rfl, hmatch⟩

theorem evalOperands_clear (st : AssetState) (frame frame' : Frame)
    (ops : List Operand) (values : List Value)
    (hclear : allClear st.tags ops = true)
    (hmatch : LiveMatch st frame)
    (h : evalOperands frame ops = .ok (values, frame')) :
    frame'.contract = frame.contract ∧
    frame'.storage = frame.storage ∧
    frame'.state = frame.state ∧
    frame'.events = frame.events ∧
    frame'.sends = frame.sends ∧
    frame'.minted = frame.minted ∧
    frame'.burned = frame.burned ∧
    frame'.linearAssets = frame.linearAssets ∧
    frame'.env = frame.env ∧
    frame'.linearLive.Nodup ∧
    (∀ asset, liveAssetTotal frame' asset = liveAssetTotal frame asset) ∧
    LiveMatch st frame' := by
  have aux : ∀ (ops : List Operand) (frame : Frame) (values : List Value)
      (frame' : Frame), LiveMatch st frame → allClear st.tags ops = true →
      evalOperands frame ops = .ok (values, frame') →
      frame'.contract = frame.contract ∧
      frame'.storage = frame.storage ∧
      frame'.state = frame.state ∧
      frame'.events = frame.events ∧
      frame'.sends = frame.sends ∧
      frame'.minted = frame.minted ∧
      frame'.burned = frame.burned ∧
      frame'.linearAssets = frame.linearAssets ∧
      frame'.env = frame.env ∧
      frame'.linearLive.Nodup ∧
      (∀ asset, liveAssetTotal frame' asset = liveAssetTotal frame asset) ∧
      LiveMatch st frame' := by
    intro ops
    induction ops with
    | nil =>
        intro frame values frame' hmatch hclear h
        simp only [evalOperands, Except.ok.injEq, Prod.mk.injEq] at h
        rcases h with ⟨hvalues, hframe⟩
        cases hvalues
        cases hframe
        exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, hmatch.1,
          fun _ => rfl, hmatch⟩
    | cons op rest ih =>
        intro frame values frame' hmatch hclear h
        have hall : ∀ x ∈ op :: rest, clearTag st.tags x = true := by
          have h' := hclear
          unfold allClear at h'
          exact List.all_eq_true.mp h'
        have hclearOp : operandTag st.tags op = none := by
          have hc : clearTag st.tags op = true := hall op (by simp)
          unfold clearTag at hc
          cases htag : operandTag st.tags op <;> simp_all
        have hclearRest : allClear st.tags rest = true := by
          unfold allClear
          rw [List.all_eq_true]
          intro x hx
          exact hall x (List.mem_cons_of_mem _ hx)
        simp only [evalOperands, bind, Except.bind] at h
        cases hop : evalOperand frame op with
        | error e => simp [hop] at h
        | ok pair =>
            rcases pair with ⟨value, frame1⟩
            simp only [hop] at h
            cases hrest : evalOperands frame1 rest with
            | error e => simp [hrest] at h
            | ok restPair =>
                rcases restPair with ⟨restValues, frame2⟩
                simp only [hrest] at h
                have p1 := evalOperand_clear st frame frame1 op value hclearOp hmatch hop
                have p2 := ih frame1 restValues frame2 p1.2.2.2.2.2.2.2.2.2.2.2
                  hclearRest hrest
                cases h
                exact ⟨p2.1.trans p1.1, p2.2.1.trans p1.2.1,
                  p2.2.2.1.trans p1.2.2.1, p2.2.2.2.1.trans p1.2.2.2.1,
                  p2.2.2.2.2.1.trans p1.2.2.2.2.1,
                  p2.2.2.2.2.2.1.trans p1.2.2.2.2.2.1,
                  p2.2.2.2.2.2.2.1.trans p1.2.2.2.2.2.2.1,
                  p2.2.2.2.2.2.2.2.1.trans p1.2.2.2.2.2.2.2.1,
                  p2.2.2.2.2.2.2.2.2.1.trans p1.2.2.2.2.2.2.2.2.1,
                  p2.2.2.2.2.2.2.2.2.2.1,
                  fun asset => (p2.2.2.2.2.2.2.2.2.2.2.1 asset).trans
                    (p1.2.2.2.2.2.2.2.2.2.2.1 asset),
                  p2.2.2.2.2.2.2.2.2.2.2.2⟩
  exact aux ops frame values frame' hmatch hclear h


def AssetStep (st : AssetState) (frame frame' : Frame) : Prop :=
  frame'.contract = frame.contract ∧
  frame'.storage = frame.storage ∧
  frame'.state = frame.state ∧
  frame'.events = frame.events ∧
  frame'.sends = frame.sends ∧
  frame'.minted = frame.minted ∧
  frame'.burned = frame.burned ∧
  frame'.linearAssets = frame.linearAssets ∧
  frame'.env = frame.env ∧
  frame'.linearLive.Nodup ∧
  (∀ asset, liveAssetTotal frame' asset = liveAssetTotal frame asset) ∧
  LiveMatch st frame'

theorem evalOperand_clear_step (st : AssetState) (frame frame' : Frame)
    (op : Operand) (value : Value)
    (hclear : operandTag st.tags op = none)
    (hmatch : LiveMatch st frame)
    (h : evalOperand frame op = .ok (value, frame')) :
    AssetStep st frame frame' := by
  have p := evalOperand_clear st frame frame' op value hclear hmatch h
  exact ⟨p.1, p.2.1, p.2.2.1, p.2.2.2.1, p.2.2.2.2.1,
    p.2.2.2.2.2.1, p.2.2.2.2.2.2.1, p.2.2.2.2.2.2.2.1,
    p.2.2.2.2.2.2.2.2.1, p.2.2.2.2.2.2.2.2.2.1,
    p.2.2.2.2.2.2.2.2.2.2.1, p.2.2.2.2.2.2.2.2.2.2.2.1,
    p.2.2.2.2.2.2.2.2.2.2.2.2⟩

theorem AssetStep.trans {st : AssetState} {a b c : Frame}
    (hab : AssetStep st a b) (hbc : AssetStep st b c) : AssetStep st a c := by
  rcases hab with ⟨a1,a2,a3,a4,a5,a6,a7,a8,a9,a10,a11,a12⟩
  rcases hbc with ⟨b1,b2,b3,b4,b5,b6,b7,b8,b9,b10,b11,b12⟩
  exact ⟨b1.trans a1, b2.trans a2, b3.trans a3, b4.trans a4, b5.trans a5,
    b6.trans a6, b7.trans a7, b8.trans a8, b9.trans a9, b10,
    fun asset => (b11 asset).trans (a11 asset), b12⟩

end CanvasCore