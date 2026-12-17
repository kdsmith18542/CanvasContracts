use crate::{
    error::{CanvasError, CanvasResult},
    wasm::WasmRuntime,
};

#[derive(Debug, Clone)]
pub struct RuntimeProfile {
    pub name: String,
    pub max_wasm_size_bytes: usize,
    pub max_memory_pages: u32,
    pub allow_float: bool,
    pub allow_wasi: bool,
    pub allow_threads: bool,
    pub allow_multi_memory: bool,
    pub required_exports: Vec<String>,
    pub allowed_imports: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WasmInspection {
    pub size_bytes: usize,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub memory_pages: u32,
    pub has_start: bool,
    pub has_wasi: bool,
    pub has_threads: bool,
    pub has_multi_memory: bool,
    pub has_memory64: bool,
    /// Floating-point usage anywhere in the module: operators in function
    /// bodies and global initializers, float locals, and float parameter,
    /// result or global types.
    pub float_operator_count: usize,
    pub custom_sections: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WasmValidationReport {
    pub status: String,
    pub target_profile: String,
    pub inspection: WasmInspection,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Host functions a BaaLS node links into every contract, all in module
/// `env`, with their exact signatures (see `add_host_functions` in the BaaLS
/// node's `src/contracts.rs`). A contract importing anything else, or the
/// right name with the wrong signature, fails to instantiate on the node.
const BAALS_HOST_FUNCTIONS: &[(&str, &[HostVal], &[HostVal])] = {
    use HostVal::{I32, I64};
    &[
        ("baals_storage_read", &[I32, I32, I32, I32], &[I32]),
        ("baals_storage_write", &[I32, I32, I32, I32], &[I32]),
        ("baals_storage_remove", &[I32, I32], &[I32]),
        ("baals_get_sender", &[I32], &[]),
        ("baals_get_contract_id", &[I32], &[]),
        ("baals_get_block_timestamp", &[], &[I64]),
        ("baals_get_block_index", &[], &[I64]),
        ("baals_get_input_data", &[I32, I32], &[I32]),
        ("baals_hash_sha256", &[I32, I32, I32], &[]),
        (
            "baals_verify_signature",
            &[I32, I32, I32, I32, I32, I32],
            &[I32],
        ),
        ("baals_emit_event", &[I32, I32, I32, I32], &[]),
        ("baals_revert", &[I32, I32], &[]),
        ("baals_memory_grow", &[], &[I32]),
        (
            "baals_call_contract",
            &[I32, I32, I32, I32, I32, I32, I64],
            &[I32],
        ),
        ("baals_read_call_result", &[I32, I32, I32], &[I32]),
        ("baals_get_call_value", &[], &[I64]),
        ("baals_transfer_value", &[I32, I32, I64], &[I32]),
        (
            "baals_chrono_verify_proof",
            &[I32, I32, I32, I32, I32],
            &[I32],
        ),
        (
            "baals_chrono_verify_range",
            &[I32, I32, I32, I32, I64, I64, I32],
            &[I32],
        ),
        (
            "baals_json_query",
            &[I32, I32, I32, I32, I32, I32, I32],
            &[I32],
        ),
        (
            "baals_view_contract",
            &[I32, I32, I32, I32, I32, I32, I32, I32],
            &[I32],
        ),
    ]
};

/// Import labels (`env.<function>`) of the host functions a BaaLS node links.
pub fn baals_host_function_imports() -> Vec<String> {
    BAALS_HOST_FUNCTIONS
        .iter()
        .map(|(name, _, _)| format!("env.{}", name))
        .collect()
}

/// Largest memory maximum (in 64 KiB pages) a BaaLS node accepts.
const BAALS_NODE_MAX_MEMORY_PAGES: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostVal {
    I32,
    I64,
}

impl HostVal {
    fn matches(self, ty: &wasmtime::ValType) -> bool {
        matches!(
            (self, ty),
            (HostVal::I32, wasmtime::ValType::I32) | (HostVal::I64, wasmtime::ValType::I64)
        )
    }
}

fn signature_matches(ty: &wasmtime::FuncType, params: &[HostVal], results: &[HostVal]) -> bool {
    let got_params: Vec<_> = ty.params().collect();
    let got_results: Vec<_> = ty.results().collect();
    got_params.len() == params.len()
        && got_results.len() == results.len()
        && params.iter().zip(&got_params).all(|(e, g)| e.matches(g))
        && results.iter().zip(&got_results).all(|(e, g)| e.matches(g))
}

/// Checks the module's imports, entry point and memory against what a BaaLS
/// node actually links and calls. Returns human-readable errors.
fn check_baals_abi(wasm_bytes: &[u8]) -> CanvasResult<Vec<String>> {
    let engine = wasmtime::Engine::default();
    let module = wasmtime::Module::new(&engine, wasm_bytes)
        .map_err(|e| CanvasError::Wasm(format!("Failed to parse WASM module: {}", e)))?;
    let mut errors = Vec::new();

    for import in module.imports() {
        let label = format!("{}.{}", import.module(), import.name());
        let func = match import.ty() {
            wasmtime::ExternType::Func(func) => func,
            _ => {
                errors.push(format!(
                    "Import {} is not a function; BaaLS only links host functions",
                    label
                ));
                continue;
            }
        };
        match BAALS_HOST_FUNCTIONS
            .iter()
            .find(|(name, _, _)| import.module() == "env" && *name == import.name())
        {
            Some((_, params, results)) => {
                if !signature_matches(&func, params, results) {
                    errors.push(format!(
                        "Import {} has a signature the BaaLS node does not provide",
                        label
                    ));
                }
            }
            None => errors.push(format!("Non-whitelisted import detected: {}", label)),
        }
    }

    match module.get_export("main") {
        Some(wasmtime::ExternType::Func(func)) => {
            use HostVal::I32;
            if !signature_matches(&func, &[I32, I32], &[I32]) {
                errors.push(
                    "Export 'main' must be (args_ptr: i32, args_len: i32) -> result_len: i32 \
                     to be callable by the BaaLS node"
                        .to_string(),
                );
            }
        }
        Some(_) => errors.push("Export 'main' is not a function".to_string()),
        None => {}
    }

    match module.get_export("memory") {
        Some(wasmtime::ExternType::Memory(memory)) => match memory.maximum() {
            None => errors
                .push("Exported memory has no maximum; the BaaLS node requires one".to_string()),
            Some(max) if max > BAALS_NODE_MAX_MEMORY_PAGES => errors.push(format!(
                "Exported memory maximum {} pages exceeds the BaaLS node limit of {}",
                max, BAALS_NODE_MAX_MEMORY_PAGES
            )),
            Some(_) => {}
        },
        Some(_) => errors.push("Export 'memory' is not a memory".to_string()),
        None => {}
    }

    Ok(errors)
}

pub fn baals_wasm_v1_profile() -> RuntimeProfile {
    RuntimeProfile {
        name: "baals-wasm-v1".to_string(),
        max_wasm_size_bytes: 1_048_576,
        max_memory_pages: 16,
        allow_float: false,
        allow_wasi: false,
        allow_threads: false,
        allow_multi_memory: false,
        required_exports: vec!["main".to_string(), "memory".to_string()],
        allowed_imports: BAALS_HOST_FUNCTIONS
            .iter()
            .map(|(name, _, _)| format!("env.{}", name))
            .collect(),
    }
}

pub fn validate_wasm_against_profile(
    wasm_bytes: &[u8],
    profile: &RuntimeProfile,
) -> CanvasResult<WasmValidationReport> {
    let inspect = inspect_wasm(wasm_bytes)?;

    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if inspect.size_bytes > profile.max_wasm_size_bytes {
        errors.push(format!(
            "WASM size {} exceeds maximum {}",
            inspect.size_bytes, profile.max_wasm_size_bytes
        ));
    }

    if inspect.memory_pages > profile.max_memory_pages {
        errors.push(format!(
            "WASM memory pages {} exceeds maximum {}",
            inspect.memory_pages, profile.max_memory_pages
        ));
    }

    if !profile.allow_wasi && inspect.has_wasi {
        errors.push("WASI imports are not allowed in this profile".to_string());
    }

    if !profile.allow_threads && inspect.has_threads {
        errors.push("Thread-related features/imports are not allowed in this profile".to_string());
    }

    if !profile.allow_multi_memory && inspect.has_multi_memory {
        errors.push("Multiple memories are not allowed in this profile".to_string());
    }

    if inspect.has_memory64 {
        errors.push("memory64 is not supported in this profile".to_string());
    }

    if !profile.allow_float && inspect.float_operator_count > 0 {
        errors.push(format!(
            "Found {} floating-point operators/types/constants but profile disallows float",
            inspect.float_operator_count
        ));
    }

    for required in &profile.required_exports {
        if !inspect.exports.iter().any(|e| e == required) {
            errors.push(format!("Missing required export '{}'", required));
        }
    }

    for import in &inspect.imports {
        if !profile
            .allowed_imports
            .iter()
            .any(|allowed| allowed == import)
        {
            errors.push(format!("Non-whitelisted import detected: {}", import));
        }
    }

    if profile.name == "baals-wasm-v1" {
        for error in check_baals_abi(wasm_bytes)? {
            if !errors.contains(&error) {
                errors.push(error);
            }
        }
    }

    if inspect.has_start {
        if profile.name == "baals-wasm-v1" {
            errors.push(
                "Start function is not allowed in the baals-wasm-v1 profile: it runs on \
                 instantiation before main"
                    .to_string(),
            );
        } else {
            warnings
                .push("Module has a start function; it runs on every instantiation".to_string());
        }
    }

    Ok(WasmValidationReport {
        status: if errors.is_empty() {
            "pass".to_string()
        } else {
            "fail".to_string()
        },
        target_profile: profile.name.clone(),
        inspection: inspect,
        warnings,
        errors,
    })
}

pub fn inspect_wasm(wasm_bytes: &[u8]) -> CanvasResult<WasmInspection> {
    let runtime = WasmRuntime::new(&crate::config::Config::default())?;
    runtime.validate_module(wasm_bytes)?;

    let mut imports = runtime.get_imports(wasm_bytes)?;
    imports.sort();
    imports.dedup();

    let mut exports = runtime.get_exports(wasm_bytes)?;
    exports.sort();
    exports.dedup();

    let mut memory_pages: u32 = 0;
    let mut memory_count: u32 = 0;
    let mut has_memory64 = false;
    let mut has_threads = false;
    let mut custom_sections = Vec::new();
    let mut has_start = false;
    let mut float_operator_count = 0usize;

    let parser = wasmparser::Parser::new(0);
    for payload in parser.parse_all(wasm_bytes) {
        let payload =
            payload.map_err(|e| CanvasError::Wasm(format!("WASM parse failed: {}", e)))?;
        match payload {
            wasmparser::Payload::TypeSection(reader) => {
                for func_type in reader.into_iter_err_on_gc_types() {
                    let func_type = func_type.map_err(|e| {
                        CanvasError::Wasm(format!("Type section parse failed: {}", e))
                    })?;
                    float_operator_count += func_type
                        .params()
                        .iter()
                        .chain(func_type.results())
                        .filter(|ty| {
                            matches!(ty, wasmparser::ValType::F32 | wasmparser::ValType::F64)
                        })
                        .count();
                }
            }
            wasmparser::Payload::MemorySection(reader) => {
                memory_count += reader.count();
                for mem in reader {
                    let mem =
                        mem.map_err(|e| CanvasError::Wasm(format!("Memory parse failed: {}", e)))?;
                    memory_pages = memory_pages.max(mem.initial.try_into().unwrap_or(u32::MAX));
                    if mem.memory64 {
                        has_memory64 = true;
                    }
                    if mem.shared {
                        has_threads = true;
                    }
                }
            }
            wasmparser::Payload::GlobalSection(reader) => {
                for global in reader {
                    let global = global
                        .map_err(|e| CanvasError::Wasm(format!("Global parse failed: {}", e)))?;
                    if matches!(
                        global.ty.content_type,
                        wasmparser::ValType::F32 | wasmparser::ValType::F64
                    ) {
                        float_operator_count += 1;
                    }
                    let mut reader = global.init_expr.get_operators_reader();
                    while !reader.eof() {
                        let op = reader.read().map_err(|e| {
                            CanvasError::Wasm(format!("Global initializer parse failed: {}", e))
                        })?;
                        let repr = format!("{:?}", op);
                        if repr.starts_with("F32") || repr.starts_with("F64") {
                            float_operator_count += 1;
                        }
                    }
                }
            }
            wasmparser::Payload::CustomSection(section) => {
                custom_sections.push(section.name().to_string());
            }
            wasmparser::Payload::StartSection { .. } => {
                has_start = true;
            }
            wasmparser::Payload::CodeSectionEntry(body) => {
                for local in body
                    .get_locals_reader()
                    .map_err(|e| CanvasError::Wasm(format!("Locals parse failed: {}", e)))?
                {
                    let (_, ty) = local
                        .map_err(|e| CanvasError::Wasm(format!("Locals parse failed: {}", e)))?;
                    if matches!(ty, wasmparser::ValType::F32 | wasmparser::ValType::F64) {
                        float_operator_count += 1;
                    }
                }
                let mut reader = body.get_operators_reader().map_err(|e| {
                    CanvasError::Wasm(format!("Operator section parse failed: {}", e))
                })?;
                while !reader.eof() {
                    let op = reader
                        .read()
                        .map_err(|e| CanvasError::Wasm(format!("Operator parse failed: {}", e)))?;
                    let repr = format!("{:?}", op);
                    if repr.starts_with("F32") || repr.starts_with("F64") {
                        float_operator_count += 1;
                    }
                }
            }
            _ => {}
        }
    }

    let has_wasi = imports.iter().any(|import| {
        import.starts_with("wasi.")
            || import.starts_with("wasi_snapshot_preview1.")
            || import.starts_with("wasi_unstable.")
    });

    Ok(WasmInspection {
        size_bytes: wasm_bytes.len(),
        imports,
        exports,
        memory_pages,
        has_start,
        has_wasi,
        has_threads,
        has_multi_memory: memory_count > 1,
        has_memory64,
        float_operator_count,
        custom_sections,
    })
}

pub fn print_wat(wasm_bytes: &[u8]) -> CanvasResult<String> {
    wasmprinter::print_bytes(wasm_bytes)
        .map_err(|e| CanvasError::Wasm(format!("WAT conversion failed: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Smallest module in the shape a BaaLS node calls: exported memory with
    /// a maximum, and `main(args_ptr, args_len) -> result_len`.
    fn minimal_wasm() -> Vec<u8> {
        use wasm_encoder::{
            CodeSection, ExportKind, ExportSection, Function, FunctionSection, Instruction,
            MemorySection, MemoryType, Module, TypeSection, ValType,
        };

        let mut module = Module::new();
        let mut types = TypeSection::new();
        types.function([ValType::I32, ValType::I32], [ValType::I32]);
        module.section(&types);

        let mut funcs = FunctionSection::new();
        funcs.function(0);
        module.section(&funcs);

        let mut memories = MemorySection::new();
        memories.memory(MemoryType {
            minimum: 1,
            maximum: Some(16),
            memory64: false,
            shared: false,
        });
        module.section(&memories);

        let mut exports = ExportSection::new();
        exports.export("main", ExportKind::Func, 0);
        exports.export("memory", ExportKind::Memory, 0);
        module.section(&exports);

        let mut codes = CodeSection::new();
        let mut func = Function::new(vec![]);
        func.instruction(&Instruction::I32Const(0));
        func.instruction(&Instruction::End);
        codes.function(&func);
        module.section(&codes);

        module.finish()
    }

    /// The old CanvasContracts module shape: `main: () -> i64`, no memory,
    /// imports from module `baals` with i64 arguments.
    fn legacy_wasm() -> Vec<u8> {
        use wasm_encoder::{
            CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
            ImportSection, Instruction, Module, TypeSection, ValType,
        };

        let mut module = Module::new();
        let mut types = TypeSection::new();
        types.function([], [ValType::I64]);
        types.function([ValType::I64], [ValType::I64]);
        module.section(&types);

        let mut imports = ImportSection::new();
        imports.import("baals", "baals_read_storage", EntityType::Function(1));
        module.section(&imports);

        let mut funcs = FunctionSection::new();
        funcs.function(0);
        module.section(&funcs);

        let mut exports = ExportSection::new();
        exports.export("main", ExportKind::Func, 1);
        module.section(&exports);

        let mut codes = CodeSection::new();
        let mut func = Function::new(vec![]);
        func.instruction(&Instruction::I64Const(1));
        func.instruction(&Instruction::Call(0));
        func.instruction(&Instruction::End);
        codes.function(&func);
        module.section(&codes);

        module.finish()
    }

    #[test]
    fn legacy_module_shape_is_rejected() {
        let report =
            validate_wasm_against_profile(&legacy_wasm(), &baals_wasm_v1_profile()).unwrap();
        assert_eq!(report.status, "fail");
        let joined = report.errors.join("\n");
        assert!(
            joined.contains("Missing required export 'memory'"),
            "{}",
            joined
        );
        assert!(joined.contains("baals.baals_read_storage"), "{}", joined);
        assert!(joined.contains("Export 'main' must be"), "{}", joined);
    }

    #[test]
    fn wrong_host_signature_is_rejected() {
        use wasm_encoder::{
            CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
            ImportSection, Instruction, MemorySection, MemoryType, Module, TypeSection, ValType,
        };
        let mut module = Module::new();
        let mut types = TypeSection::new();
        types.function([ValType::I32, ValType::I32], [ValType::I32]);
        types.function([ValType::I64], [ValType::I64]);
        module.section(&types);
        let mut imports = ImportSection::new();
        // Right name, wrong (legacy i64) signature.
        imports.import("env", "baals_storage_read", EntityType::Function(1));
        module.section(&imports);
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        module.section(&funcs);
        let mut memories = MemorySection::new();
        memories.memory(MemoryType {
            minimum: 1,
            maximum: Some(16),
            memory64: false,
            shared: false,
        });
        module.section(&memories);
        let mut exports = ExportSection::new();
        exports.export("main", ExportKind::Func, 1);
        exports.export("memory", ExportKind::Memory, 0);
        module.section(&exports);
        let mut codes = CodeSection::new();
        let mut func = Function::new(vec![]);
        func.instruction(&Instruction::I32Const(0));
        func.instruction(&Instruction::End);
        codes.function(&func);
        module.section(&codes);

        let report =
            validate_wasm_against_profile(&module.finish(), &baals_wasm_v1_profile()).unwrap();
        assert_eq!(report.status, "fail");
        assert!(report.errors.iter().any(|e| e.contains("signature")));
    }

    #[test]
    fn validate_minimal_module_passes() {
        let wasm = minimal_wasm();
        let report = validate_wasm_against_profile(&wasm, &baals_wasm_v1_profile()).unwrap();
        assert_eq!(report.status, "pass");
    }

    #[test]
    fn wat_print_works() {
        let wasm = minimal_wasm();
        let wat = print_wat(&wasm).unwrap();
        assert!(wat.contains("(module"));
    }
}
