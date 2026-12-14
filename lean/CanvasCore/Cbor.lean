/-!
# Canonical CBOR decoder (Lean 4)

Decodes the deterministic CBOR subset emitted by `src/core/cbor.rs`
(RFC 8949 core deterministic encoding) and rejects non-canonical input:

- shortest-form integer arguments only (non-minimal heads are refused);
- definite-length byte, text, array and map items only (no indefinite items);
- map keys strictly ascending by encoded bytes (unsorted or duplicate keys are
  refused);
- valid UTF-8 text strings, no tags or floats/simple values other than
  `false`, `true` and `null`;
- no trailing bytes after the top-level item.

This decoder is part of the per-build Lean checker tooling; the canonical
bytes themselves are produced by the Rust front end and checked here.
-/

namespace CanvasCore.Cbor

inductive Cbor where
  | uint (value : Nat)
  | neg (value : Nat)
  | bytes (value : List UInt8)
  | text (value : String)
  | array (items : List Cbor)
  | map (entries : List (Cbor × Cbor))
  | bool (value : Bool)
  | null
  deriving Repr

abbrev Decode (α : Type) := Except String α

/-- Lexicographic comparison of raw byte lists. -/
def bytesCompare : List UInt8 → List UInt8 → Ordering
  | [], [] => .eq
  | [], _ :: _ => .lt
  | _ :: _, [] => .gt
  | a :: as, b :: bs =>
      if a < b then .lt else if b < a then .gt else bytesCompare as bs

def byteAt (bytes : Array UInt8) (pos : Nat) : Decode UInt8 :=
  match bytes[pos]? with
  | some byte => pure byte
  | none => throw s!"unexpected end of CBOR input at byte {pos}"

def readUIntBE (bytes : Array UInt8) (start : Nat) (count : Nat) : Decode (Nat × Nat) := do
  let mut acc := 0
  for offset in List.range count do
    let byte ← byteAt bytes (start + offset)
    acc := acc * 256 + byte.toNat
  pure (acc, start + count)

/-- Decodes the argument carried by a CBOR head, enforcing shortest form. -/
partial def decodeArg (bytes : Array UInt8) (pos : Nat) (info : Nat) : Decode (Nat × Nat) := do
  if info < 24 then
    pure (info, pos)
  else if info == 24 then do
    let byte ← byteAt bytes pos
    if byte.toNat < 24 then
      throw "non-canonical CBOR: 1-byte argument not shortest form"
    pure (byte.toNat, pos + 1)
  else if info == 25 then do
    let (value, next) ← readUIntBE bytes pos 2
    if value ≤ 0xff then
      throw "non-canonical CBOR: 2-byte argument not shortest form"
    pure (value, next)
  else if info == 26 then do
    let (value, next) ← readUIntBE bytes pos 4
    if value ≤ 0xffff then
      throw "non-canonical CBOR: 4-byte argument not shortest form"
    pure (value, next)
  else if info == 27 then do
    let (value, next) ← readUIntBE bytes pos 8
    if value ≤ 0xffffffff then
      throw "non-canonical CBOR: 8-byte argument not shortest form"
    pure (value, next)
  else if info == 31 then
    throw "non-canonical CBOR: indefinite-length items are not allowed"
  else
    throw s!"invalid CBOR additional information {info}"

mutual
  partial def decodeItem (bytes : Array UInt8) (pos : Nat) : Decode (Cbor × Nat) := do
    let initial ← byteAt bytes pos
    let major := initial.toNat / 32
    let info := initial.toNat % 32
    let (arg, next) ← decodeArg bytes (pos + 1) info
    match major with
    | 0 => pure (.uint arg, next)
    | 1 => pure (.neg arg, next)
    | 2 => do
        if next + arg > bytes.size then
          throw s!"unexpected end of CBOR byte string at byte {next}"
        let data := bytes.extract next (next + arg)
        pure (.bytes data.toList, next + arg)
    | 3 => do
        if next + arg > bytes.size then
          throw s!"unexpected end of CBOR text string at byte {next}"
        let data := bytes.extract next (next + arg)
        match String.fromUTF8? (ByteArray.mk data) with
        | some text => pure (.text text, next + arg)
        | none => throw s!"invalid UTF-8 in CBOR text string at byte {next}"
    | 4 => do
        let (items, endPos) ← decodeItems bytes arg next
        pure (.array items, endPos)
    | 5 => do
        let (entries, endPos) ← decodeMapEntries bytes arg next none []
        pure (.map entries, endPos)
    | 6 => throw "CBOR tags are not allowed in canonical CoreIR"
    | 7 =>
        match arg with
        | 20 => pure (.bool false, next)
        | 21 => pure (.bool true, next)
        | 22 => pure (.null, next)
        | _ => throw s!"unsupported CBOR simple value {arg}"
    | _ => throw s!"invalid CBOR major type {major}"

  partial def decodeItems (bytes : Array UInt8) (count : Nat) (pos : Nat) :
      Decode (List Cbor × Nat) :=
    match count with
    | 0 => pure ([], pos)
    | n + 1 => do
        let (item, next) ← decodeItem bytes pos
        let (rest, endPos) ← decodeItems bytes n next
        pure (item :: rest, endPos)

  partial def decodeMapEntries (bytes : Array UInt8) (count : Nat) (pos : Nat)
      (prevKey : Option (List UInt8)) (acc : List (Cbor × Cbor)) :
      Decode (List (Cbor × Cbor) × Nat) :=
    match count with
    | 0 => pure (acc.reverse, pos)
    | n + 1 => do
        let keyStart := pos
        let (key, posAfterKey) ← decodeItem bytes pos
        let keyBytes := (bytes.extract keyStart posAfterKey).toList
        match prevKey with
        | some prev =>
            match bytesCompare prev keyBytes with
            | .lt => pure ()
            | .eq => throw "non-canonical CBOR: duplicate map key"
            | .gt => throw "non-canonical CBOR: map keys not sorted by encoded bytes"
        | none => pure ()
        let (value, posAfterValue) ← decodeItem bytes posAfterKey
        decodeMapEntries bytes n posAfterValue (some keyBytes) ((key, value) :: acc)
end

/-- Decodes one complete canonical CBOR item and rejects trailing bytes. -/
def decodeCanonical (bytes : Array UInt8) : Decode Cbor := do
  let (value, next) ← decodeItem bytes 0
  if next != bytes.size then
    throw s!"non-canonical CBOR: {bytes.size - next} trailing byte(s) after top-level item"
  pure value

end CanvasCore.Cbor
