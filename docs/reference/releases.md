# Signed release manifests and fuzzing

This reference covers the release-integrity and coverage-guided fuzzing pieces
of the hardening roadmap.

## Signed release manifests (`canvas.release.v1`)

A release manifest lists the files of a release with their sizes and SHA-256
hashes and carries hybrid Ed25519 + ML-DSA-65 signatures. It is implemented in
[`src/release.rs`](../../src/release.rs) and exposed through
`canvas_contracts::release` and the `canvas-contracts release` CLI.

```json
{
  "schema": "canvas.release.v1",
  "name": "canvas-contracts",
  "version": "0.1.0",
  "target": "x86_64-unknown-linux-gnu",
  "files": [
    {
      "path": "dist/README.md",
      "size_bytes": 14,
      "sha256": "sha256:..."
    }
  ],
  "signatures": [
    {
      "algorithm": "ed25519+ml-dsa-65",
      "public_key": "...",
      "signature": "...",
      "pq_public_key": "...",
      "pq_signature": "..."
    }
  ]
}
```

### Rules

- **Release directory confinement**: every `path` is a relative POSIX path
  inside the manifest's directory. Absolute paths, `..`, `.`, empty path
  components, `\` and drive separators are refused by both creation and
  verification, so a manifest cannot reference files outside the release.
- **Deterministic file list**: `release manifest` hashes each file, stores its
  byte size and `sha256:<hex>`, sorts by path and rejects duplicates. Files
  must be regular files inside the manifest directory.
- **Signing payload**: the canonical JSON of the manifest without
  `signatures`, prefixed with the `canvas.release.sig.v1\n` domain. ML-DSA-65
  uses the separate `canvas-release-v1` context. Signatures therefore cannot be
  replayed from artifact manifests or safety reports, and adding/removing a
  signature does not change the payload.
- **Verification**: `verify_release_manifest_with_trust` checks schema, name,
  version, target, paths, duplicates, every file's existence/size/hash, and
  every signature present. Any bad signature fails. Without a trust policy an
  unsigned or unpinned release verifies with status `Unsigned` /
  `ValidUntrusted`; with `TrustedSigners` at least one valid hybrid signature
  from a listed signer is required (`--classical-only` never satisfies trust).
- **Secrets**: `release sign` reads keys from environment variables or mode-600
  files via the same signing-key sources as `artifact sign`.

### API and CLI

```rust
use canvas_contracts::release::{
    build_release_manifest, sign_release_manifest_file, verify_release_manifest_with_trust,
};

let manifest = build_release_manifest(&manifest_path, "canvas-contracts", "0.1.0", None, &files)?;
manifest.write_to_path(&manifest_path)?;
sign_release_manifest_file(&manifest_path, ed_hex, Some(pq_seed_hex))?;
let verified = verify_release_manifest_with_trust(&manifest_path, Some(&trust))?;
```

```bash
canvas-contracts release manifest --version 0.1.0 --out dist/release.json \
  --file dist/canvas-contracts --file dist/README.md
canvas-contracts release sign --manifest dist/release.json \
  --key-file keys/ed25519.key --pq-key-file keys/ml-dsa-65.key
canvas-contracts release verify --manifest dist/release.json \
  --trusted-signers keys/signer.json
canvas-contracts release inspect --manifest dist/release.json
```

`tests/release_tests.rs` covers manifest hashing/sorting, path confinement,
field validation, signing payload stability, hybrid/trusted verification,
classical-only and unsigned trust refusal, tampered files/manifests/signatures,
and the CLI round trip.

## Coverage-guided fuzz targets

The `cargo-fuzz` crate lives in [`fuzz/`](../../fuzz/README.md), with target
bodies in [`src/fuzz.rs`](../../src/fuzz.rs) so normal `cargo test` compiles and
smoke-tests them. Targets:

- `graph_json` — `VisualGraph` JSON, canonical graph hash and graph → CCL
  migration;
- `proof_json` — shared DormancyProof parser;
- `wasm_validate` — `baals-wasm-v1` validation and fuel-bounded simulation of
  accepted modules;
- `ccl_parse` — CCL parser, formatter, lowering and CoreIR → CCL printing;
- `core_json` — `CoreContract` JSON, canonical CBOR and CoreIR → CCL printing.

`fuzz/Cargo.toml` compiles on stable (`cargo check --manifest-path
fuzz/Cargo.toml`); running the targets uses nightly `cargo-fuzz`:

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run graph_json
cargo +nightly fuzz run proof_json
cargo +nightly fuzz run wasm_validate
cargo +nightly fuzz run ccl_parse
cargo +nightly fuzz run core_json
```

The deterministic proptest/mutation loops in
`tests/hardening_property_tests.rs` and the malicious WASM corpus in
`tests/malicious_wasm_tests.rs` continue to run in normal CI.
