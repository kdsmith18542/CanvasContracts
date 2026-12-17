//! Malicious WASM corpus for the `baals-wasm-v1` profile.
//!
//! Every module in the validation corpus is crafted to violate one profile
//! rule; `validate_wasm_against_profile` must refuse it with a diagnostic that
//! names the rule (or return an error for unparseable bytes). The execution
//! corpus contains profile-valid modules whose behaviour is hostile (infinite
//! loops, traps, wrong result sizes, reverts, huge memory accesses); local
//! simulation must fail closed under a fuel bound and never hang or panic.

use canvas_contracts::config::Config;
use canvas_contracts::validation::{
    baals_wasm_v1_profile, inspect_wasm, validate_wasm_against_profile, WasmValidationReport,
};
use canvas_contracts::wasm::WasmRuntime;
use serde_json::json;
use std::borrow::Cow;
use wasm_encoder::{
    BlockType, CodeSection, ConstExpr, CustomSection, EntityType, ExportKind, ExportSection,
    Function, FunctionSection, GlobalSection, GlobalType, ImportSection, Instruction, MemArg,
    MemorySection, MemoryType, Module, StartSection, TypeSection, ValType,
};

fn memory(minimum: u64, maximum: Option<u64>) -> MemoryType {
    MemoryType {
        minimum,
        maximum,
        memory64: false,
        shared: false,
    }
}

type FuncTypeSpec = (Vec<ValType>, Vec<ValType>);
type BodySpec = (Vec<(u32, ValType)>, Vec<Instruction<'static>>);

#[derive(Default)]
struct TestModule {
    types: Vec<FuncTypeSpec>,
    imports: Vec<(String, String, EntityType)>,
    funcs: Vec<u32>,
    memories: Vec<MemoryType>,
    globals: Vec<(GlobalType, ConstExpr)>,
    exports: Vec<(String, ExportKind, u32)>,
    start: Option<u32>,
    bodies: Vec<BodySpec>,
    custom: Option<(String, Vec<u8>)>,
}

impl TestModule {
    /// Profile-valid module: `main(i32, i32) -> i32` returning 0 and an
    /// exported memory with `1..=16` pages.
    fn valid() -> Self {
        Self {
            types: vec![(vec![ValType::I32, ValType::I32], vec![ValType::I32])],
            funcs: vec![0],
            memories: vec![memory(1, Some(16))],
            exports: vec![
                ("main".to_string(), ExportKind::Func, 0),
                ("memory".to_string(), ExportKind::Memory, 0),
            ],
            // Writes i64 0 at offset 0 and returns 8, as the BaaLS ABI expects.
            bodies: vec![(
                vec![],
                vec![
                    Instruction::I32Const(0),
                    Instruction::I64Const(0),
                    Instruction::I64Store(MemArg {
                        offset: 0,
                        align: 3,
                        memory_index: 0,
                    }),
                    Instruction::I32Const(8),
                    Instruction::End,
                ],
            )],
            ..Self::default()
        }
    }

    fn build(self) -> Vec<u8> {
        let mut module = Module::new();
        if !self.types.is_empty() {
            let mut section = TypeSection::new();
            for (params, results) in &self.types {
                section.function(params.clone(), results.clone());
            }
            module.section(&section);
        }
        if !self.imports.is_empty() {
            let mut section = ImportSection::new();
            for (module_name, name, ty) in &self.imports {
                section.import(module_name, name, *ty);
            }
            module.section(&section);
        }
        if !self.funcs.is_empty() {
            let mut section = FunctionSection::new();
            for type_index in &self.funcs {
                section.function(*type_index);
            }
            module.section(&section);
        }
        if !self.memories.is_empty() {
            let mut section = MemorySection::new();
            for mem in &self.memories {
                section.memory(*mem);
            }
            module.section(&section);
        }
        if !self.globals.is_empty() {
            let mut section = GlobalSection::new();
            for (ty, init) in &self.globals {
                section.global(*ty, init);
            }
            module.section(&section);
        }
        if !self.exports.is_empty() {
            let mut section = ExportSection::new();
            for (name, kind, index) in &self.exports {
                section.export(name, *kind, *index);
            }
            module.section(&section);
        }
        if let Some(function_index) = self.start {
            module.section(&StartSection { function_index });
        }
        if !self.bodies.is_empty() {
            let mut section = CodeSection::new();
            for (locals, instructions) in &self.bodies {
                let mut function = Function::new(locals.clone());
                for instruction in instructions {
                    function.instruction(instruction);
                }
                section.function(&function);
            }
            module.section(&section);
        }
        if let Some((name, data)) = self.custom {
            module.section(&CustomSection {
                name: Cow::Owned(name),
                data: Cow::Owned(data),
            });
        }
        module.finish()
    }
}

fn profile_report(wasm: &[u8]) -> Result<WasmValidationReport, String> {
    validate_wasm_against_profile(wasm, &baals_wasm_v1_profile()).map_err(|e| e.to_string())
}

fn assert_rejected(name: &str, wasm: &[u8], expected: &[&str]) {
    let report = profile_report(wasm)
        .unwrap_or_else(|e| panic!("{name}: expected a report, got error: {e}"));
    assert_eq!(report.status, "fail", "{name}: should fail validation");
    let joined = report.errors.join("\n");
    for needle in expected {
        assert!(
            joined.contains(needle),
            "{name}: expected error containing {needle:?}, got:\n{joined}"
        );
    }
    eprintln!("malicious wasm refused: {name} ({})", report.errors[0]);
}

fn assert_valid(wasm: &[u8]) -> WasmValidationReport {
    let report = profile_report(wasm).expect("valid module should parse");
    assert_eq!(report.status, "pass", "{:?}", report.errors);
    report
}

#[test]
fn unparseable_and_truncated_bytes_are_rejected() {
    assert!(inspect_wasm(b"not wasm at all").is_err());
    assert!(profile_report(b"not wasm at all").is_err());
    assert!(profile_report(b"").is_err());
    // Magic header only, wrong version, and truncated valid module.
    assert!(profile_report(b"\0asm").is_err());
    assert!(profile_report(b"\0asm\x02\0\0\0").is_err());
    let valid = TestModule::valid().build();
    assert_valid(&valid);
    for cut in [0usize, 4, 8, valid.len() / 2, valid.len() - 1] {
        if let Ok(report) = profile_report(&valid[..cut]) {
            assert_eq!(
                report.status, "fail",
                "truncated at {cut} must not pass validation"
            );
        }
    }
    // Garbage appended after a valid module is rejected by the parser.
    let mut trailing = valid.clone();
    trailing.extend_from_slice(b"garbage");
    assert!(profile_report(&trailing).is_err());
}

#[test]
fn missing_or_wrong_exports_are_rejected() {
    let mut no_main = TestModule::valid();
    no_main.exports.retain(|(name, _, _)| name != "main");
    assert_rejected(
        "missing main export",
        &no_main.build(),
        &["Missing required export 'main'"],
    );

    let mut no_memory = TestModule::valid();
    no_memory.exports.retain(|(name, _, _)| name != "memory");
    assert_rejected(
        "missing memory export",
        &no_memory.build(),
        &["Missing required export 'memory'"],
    );

    let mut wrong_main = TestModule::valid();
    wrong_main.types = vec![(vec![], vec![ValType::I64])];
    wrong_main.bodies = vec![(vec![], vec![Instruction::I64Const(0), Instruction::End])];
    assert_rejected(
        "wrong main signature",
        &wrong_main.build(),
        &["Export 'main' must be (args_ptr: i32, args_len: i32) -> result_len: i32"],
    );

    let mut main_is_memory = TestModule::valid();
    main_is_memory.exports[0] = ("main".to_string(), ExportKind::Memory, 0);
    assert_rejected(
        "main exported as memory",
        &main_is_memory.build(),
        &["Export 'main' is not a function"],
    );
}

#[test]
fn memory_limits_are_enforced() {
    let mut no_max = TestModule::valid();
    no_max.memories = vec![memory(1, None)];
    assert_rejected(
        "memory without maximum",
        &no_max.build(),
        &["Exported memory has no maximum"],
    );

    let mut node_limit = TestModule::valid();
    node_limit.memories = vec![memory(1, Some(5000))];
    assert_rejected(
        "memory maximum over BaaLS node limit",
        &node_limit.build(),
        &["exceeds the BaaLS node limit of 4096"],
    );

    let mut profile_limit = TestModule::valid();
    profile_limit.memories = vec![memory(32, Some(32))];
    assert_rejected(
        "memory minimum over profile limit",
        &profile_limit.build(),
        &["WASM memory pages 32 exceeds maximum 16"],
    );
}

#[test]
fn unapproved_host_imports_and_signatures_are_rejected() {
    let mut evil = TestModule::valid();
    evil.types.push((vec![], vec![]));
    evil.imports.push((
        "env".to_string(),
        "evil".to_string(),
        EntityType::Function(1),
    ));
    evil.funcs = vec![0];
    evil.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    evil.bodies = vec![(vec![], vec![Instruction::I32Const(0), Instruction::End])];
    assert_rejected(
        "non-whitelisted env import",
        &evil.build(),
        &["Non-whitelisted import detected: env.evil"],
    );

    let mut wasi = TestModule::valid();
    wasi.types.push((vec![ValType::I32], vec![]));
    wasi.imports.push((
        "wasi_snapshot_preview1".to_string(),
        "proc_exit".to_string(),
        EntityType::Function(1),
    ));
    wasi.funcs = vec![0];
    wasi.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    wasi.bodies = vec![(vec![], vec![Instruction::I32Const(0), Instruction::End])];
    assert_rejected(
        "WASI import",
        &wasi.build(),
        &[
            "WASI imports are not allowed",
            "Non-whitelisted import detected: wasi_snapshot_preview1.proc_exit",
        ],
    );

    let mut wrong_signature = TestModule::valid();
    // baals_verify_signature takes six i32 parameters, not five.
    wrong_signature
        .types
        .push((vec![ValType::I32; 5], vec![ValType::I32]));
    wrong_signature.imports.push((
        "env".to_string(),
        "baals_verify_signature".to_string(),
        EntityType::Function(1),
    ));
    wrong_signature.funcs = vec![0];
    wrong_signature.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    wrong_signature.bodies = vec![(vec![], vec![Instruction::I32Const(0), Instruction::End])];
    assert_rejected(
        "wrong host function signature",
        &wrong_signature.build(),
        &["Import env.baals_verify_signature has a signature the BaaLS node does not provide"],
    );

    // Importing a memory from env is never a function the node links.
    let mut imported_memory = TestModule::valid();
    imported_memory.imports.push((
        "env".to_string(),
        "memory".to_string(),
        EntityType::Memory(memory(1, Some(16))),
    ));
    imported_memory.memories.clear();
    imported_memory.exports = vec![
        ("main".to_string(), ExportKind::Func, 0),
        ("memory".to_string(), ExportKind::Memory, 0),
    ];
    assert_rejected(
        "imported memory",
        &imported_memory.build(),
        &[
            "Import env.memory is not a function",
            "Non-whitelisted import detected: env.memory",
        ],
    );
}

#[test]
fn floating_point_is_rejected_everywhere() {
    // Float operator in a function body.
    let mut body_float = TestModule::valid();
    body_float.bodies = vec![(
        vec![],
        vec![
            Instruction::F32Const(1.0),
            Instruction::Drop,
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    assert_rejected(
        "float operator in body",
        &body_float.build(),
        &["floating-point"],
    );

    // Float type in a function signature, no float operators in code.
    let mut signature_float = TestModule::valid();
    signature_float
        .types
        .push((vec![ValType::F64], vec![ValType::F64]));
    assert_rejected(
        "float parameter/result types",
        &signature_float.build(),
        &["floating-point"],
    );

    // Float local with no float operator at all.
    let mut local_float = TestModule::valid();
    local_float.bodies = vec![(
        vec![(1, ValType::F64)],
        vec![Instruction::I32Const(0), Instruction::End],
    )];
    assert_rejected("float local", &local_float.build(), &["floating-point"]);

    // Float global initializer, no code operators.
    let mut global_float = TestModule::valid();
    global_float.globals.push((
        GlobalType {
            val_type: ValType::F64,
            mutable: false,
        },
        ConstExpr::f64_const(1.5),
    ));
    assert_rejected(
        "float global initializer",
        &global_float.build(),
        &["floating-point"],
    );
}

#[test]
fn threads_multi_memory_memory64_start_and_oversize_are_rejected() {
    // Shared memory (threads): either rejected by the engine or the profile.
    let mut shared = TestModule::valid();
    shared.memories = vec![MemoryType {
        minimum: 1,
        maximum: Some(16),
        memory64: false,
        shared: true,
    }];
    match profile_report(&shared.build()) {
        Ok(report) => {
            assert_eq!(report.status, "fail");
            assert!(report.errors.iter().any(|e| e.contains("Thread")));
        }
        Err(error) => assert!(!error.is_empty()),
    }

    // Multiple memories.
    let mut multi = TestModule::valid();
    multi.memories = vec![memory(1, Some(16)), memory(1, Some(16))];
    match profile_report(&multi.build()) {
        Ok(report) => {
            assert_eq!(report.status, "fail");
            assert!(report
                .errors
                .iter()
                .any(|e| e.contains("Multiple memories")));
        }
        Err(error) => assert!(!error.is_empty()),
    }

    // memory64.
    let mut memory64 = TestModule::valid();
    memory64.memories = vec![MemoryType {
        minimum: 1,
        maximum: Some(16),
        memory64: true,
        shared: false,
    }];
    match profile_report(&memory64.build()) {
        Ok(report) => {
            assert_eq!(report.status, "fail");
            assert!(report.errors.iter().any(|e| e.contains("memory64")));
        }
        Err(error) => assert!(!error.is_empty()),
    }

    // Start function runs on instantiation, before main; rejected.
    let mut start = TestModule::valid();
    start.types.insert(0, (vec![], vec![]));
    start.funcs = vec![0, 1];
    start.bodies = vec![
        (vec![], vec![Instruction::End]),
        (vec![], vec![Instruction::I32Const(0), Instruction::End]),
    ];
    start.exports = vec![
        ("main".to_string(), ExportKind::Func, 1),
        ("memory".to_string(), ExportKind::Memory, 0),
    ];
    start.start = Some(0);
    assert_rejected(
        "start function",
        &start.build(),
        &["Start function is not allowed in the baals-wasm-v1 profile"],
    );

    // Oversized module (custom section pushes it past 1 MiB).
    let mut oversized = TestModule::valid();
    oversized.custom = Some(("blob".to_string(), vec![0u8; 1_100_000]));
    let report = profile_report(&oversized.build()).expect("oversized module parses");
    assert_eq!(report.status, "fail");
    assert!(report
        .errors
        .iter()
        .any(|e| e.contains("exceeds maximum 1048576")));
}

fn assert_execution_refused(name: &str, wasm: &[u8], error_contains: &str) {
    let report = assert_valid(wasm);
    assert!(report.errors.is_empty(), "{name}");
    let runtime = WasmRuntime::new(&Config::default()).unwrap();
    let error = match runtime.simulate(wasm, json!({}), 100_000) {
        Ok(result) => panic!("{name}: expected execution to fail, got {result:?}"),
        Err(error) => error.to_string(),
    };
    assert!(
        error.contains(error_contains),
        "{name}: expected error containing {error_contains:?}, got {error}"
    );
    eprintln!("malicious wasm execution refused: {name} ({error})");
}

#[test]
fn hostile_profile_valid_modules_fail_closed_under_fuel() {
    // Control: the valid template executes and returns 0.
    let valid = TestModule::valid().build();
    let runtime = WasmRuntime::new(&Config::default()).unwrap();
    let result = runtime.simulate(&valid, json!({}), 100_000).unwrap();
    assert_eq!(result.output["result"].as_i64(), Some(0));

    // Infinite loop: must run out of fuel instead of hanging.
    let mut infinite = TestModule::valid();
    infinite.bodies = vec![(
        vec![],
        vec![
            Instruction::Loop(BlockType::Empty),
            Instruction::Br(0),
            Instruction::End,
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    assert_execution_refused("infinite loop", &infinite.build(), "Execution failed");

    // Wrong result length (neither the 8-byte word nor the 16-byte wide
    // result the BaaLS ABI allows).
    let mut wrong_len = TestModule::valid();
    wrong_len.bodies = vec![(vec![], vec![Instruction::I32Const(12), Instruction::End])];
    assert_execution_refused(
        "wrong result length",
        &wrong_len.build(),
        "Expected an 8- or 16-byte result",
    );

    // Unreachable trap.
    let mut trap = TestModule::valid();
    trap.bodies = vec![(vec![], vec![Instruction::Unreachable, Instruction::End])];
    assert_execution_refused("unreachable trap", &trap.build(), "Execution failed");

    // Out-of-bounds memory load (1 page = 64 KiB).
    let mut oob = TestModule::valid();
    oob.bodies = vec![(
        vec![],
        vec![
            Instruction::I32Const(0x7fff_fff0),
            Instruction::I32Load(MemArg {
                offset: 0,
                align: 2,
                memory_index: 0,
            }),
            Instruction::Drop,
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    assert_execution_refused("out-of-bounds load", &oob.build(), "Execution failed");

    // Contract calls env.baals_revert: simulation reports the revert.
    let mut revert = TestModule::valid();
    revert
        .types
        .push((vec![ValType::I32, ValType::I32], vec![]));
    revert.imports.push((
        "env".to_string(),
        "baals_revert".to_string(),
        EntityType::Function(1),
    ));
    revert.funcs = vec![0];
    revert.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    revert.bodies = vec![(
        vec![],
        vec![
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::Call(0),
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    assert_execution_refused("revert host call", &revert.build(), "reverted");

    // Host call with a ~2 GiB length: refused against the guest's real memory
    // size before the host allocates a buffer for it.
    let mut huge_read = TestModule::valid();
    huge_read
        .types
        .push((vec![ValType::I32, ValType::I32], vec![]));
    huge_read.imports.push((
        "env".to_string(),
        "baals_revert".to_string(),
        EntityType::Function(1),
    ));
    huge_read.funcs = vec![0];
    huge_read.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    huge_read.bodies = vec![(
        vec![],
        vec![
            Instruction::I32Const(0),
            Instruction::I32Const(0x7fff_ffff),
            Instruction::Call(0),
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    assert_execution_refused("oversized host read", &huge_read.build(), "exceeds");

    // Whitelisted host import the local simulator does not link fails closed
    // at instantiation instead of silently succeeding.
    let mut unlinked = TestModule::valid();
    unlinked.types.push((vec![], vec![ValType::I32]));
    unlinked.imports.push((
        "env".to_string(),
        "baals_memory_grow".to_string(),
        EntityType::Function(1),
    ));
    unlinked.funcs = vec![0];
    unlinked.exports[0] = ("main".to_string(), ExportKind::Func, 1);
    unlinked.bodies = vec![(
        vec![],
        vec![
            Instruction::Call(0),
            Instruction::Drop,
            Instruction::I32Const(0),
            Instruction::End,
        ],
    )];
    let wasm = unlinked.build();
    let report = profile_report(&wasm).unwrap();
    assert_eq!(report.status, "pass", "{:?}", report.errors);
    let error = runtime
        .simulate(&wasm, json!({}), 100_000)
        .expect_err("unlinked host import must fail instantiation");
    assert!(!error.to_string().is_empty());
}
