# Coverage-guided fuzz targets

`cargo-fuzz` targets for the parser/validation hardening surfaces. The target
bodies live in [`src/fuzz.rs`](../src/fuzz.rs) so they are compiled and
smoke-tested by the normal `cargo test` suite; this crate only adds the
`libfuzzer-sys` entry points.

| Target | Surface |
|--------|---------|
| `graph_json` | `VisualGraph` JSON parsing, canonical graph hash, graph → CoreIR → CCL migration |
| `proof_json` | `proof::parse_dormancy_proof` |
| `wasm_validate` | `baals-wasm-v1` validation and fuel-bounded simulation of accepted modules |
| `ccl_parse` | CCL lexer/parser, canonical formatter, CoreIR lowering and CoreIR → CCL printing |
| `core_json` | `CoreContract` JSON decoding, canonical CBOR encoding and CoreIR → CCL printing |

## Running

Requires nightly Rust and `cargo-fuzz` (`cargo install cargo-fuzz`):

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run graph_json
cargo +nightly fuzz run proof_json
cargo +nightly fuzz run wasm_validate
cargo +nightly fuzz run ccl_parse
cargo +nightly fuzz run core_json
```

Seed inputs make runs productive immediately:

```bash
cargo +nightly fuzz run graph_json tests/fixtures -- -max_total_time=60
cargo +nightly fuzz run proof_json tests/fixtures -- -max_total_time=60
```

The deterministic mutation loops in `tests/hardening_property_tests.rs` and
`tests/malicious_wasm_tests.rs` run in normal CI without nightly; these targets
extend the same call surfaces with coverage-guided exploration and crashing
input minimization.
