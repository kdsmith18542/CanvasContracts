use crate::compiler::ast::{ASTNode, ConditionOpKind, I64BinOpKind, I64UnaryOpKind, AST};
use std::collections::{HashMap, HashSet};
use wasm_encoder::*;

#[derive(Debug, Clone)]
pub struct WasmGenResult {
    pub wasm_bytes: Vec<u8>,
    pub functions: Vec<String>,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
}

pub struct WasmGenerator;

impl Default for WasmGenerator {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
struct ImportSignature {
    params: Vec<ValType>,
    results: Vec<ValType>,
}

impl ImportSignature {
    fn for_import(module: &str, name: &str) -> Option<Self> {
        match (module, name) {
            ("baals", "baals_read_storage") => Some(Self {
                params: vec![ValType::I64],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_write_storage") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![],
            }),
            ("baals", "baals_get_sender") => Some(Self {
                params: vec![],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_get_contract_id") => Some(Self {
                params: vec![],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_get_block_timestamp") => Some(Self {
                params: vec![],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_get_block_height") => Some(Self {
                params: vec![],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_emit_event") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![],
            }),
            ("baals", "baals_revert") => Some(Self {
                params: vec![ValType::I64],
                results: vec![],
            }),
            ("baals", "baals_hash_sha256") => Some(Self {
                params: vec![ValType::I64],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_call_contract") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![],
            }),
            ("baals", "baals_read_call_result") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("baals", "baals_transfer_value") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![],
            }),
            ("crypto", "crypto_verify_signature") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("crypto", "crypto_decode_proof") => Some(Self {
                params: vec![ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_fetch_block") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_fetch_checkpoint") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_verify_proof") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_extract_event") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_extract_tx_by_sender") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_extract_tx_by_recipient") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("chrononode", "chrononode_verify_archive_range") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_check_token_age") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_check_token_activity_window") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_check_liquidity_dormancy") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_check_governance_dormancy") => Some(Self {
                params: vec![ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_calculate_dormancy_score") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_normalize_dead_coin_risk") => Some(Self {
                params: vec![ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_generate_dormancy_proof") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64],
                results: vec![ValType::I64],
            }),
            ("resurgence", "resurgence_emit_dormancy_oracle_result") => Some(Self {
                params: vec![ValType::I64, ValType::I64, ValType::I64, ValType::I64],
                results: vec![],
            }),
            _ => None,
        }
    }

    fn returns_value(&self) -> bool {
        !self.results.is_empty()
    }
}

/// Byte offset of the scratch area the host shims use. BaaLS writes call
/// arguments at offset 0 and reads the result back from offset 0, so the
/// scratch area lives in the second memory page, clear of both.
const SCRATCH: u32 = 65_536;
/// First byte after the scratch area; static byte constants are placed from
/// here upward in their own data segments.
const CONST_BASE: u32 = SCRATCH + 512;
/// Pages the module asks for up front (args page + scratch page).
const MEMORY_MIN_PAGES: u64 = 2;
/// Upper bound on memory pages; matches the `baals-wasm-v1` runtime profile.
const MEMORY_MAX_PAGES: u64 = 16;

/// A host function the BaaLS node links in module `env`.
///
/// These names and signatures mirror `add_host_functions` in the BaaLS node
/// (`src/contracts.rs`). A contract that imports anything else is refused by
/// the node at deploy time, so the generator only ever emits these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BaalsHostFn {
    StorageRead,
    StorageWrite,
    GetSender,
    GetContractId,
    GetBlockTimestamp,
    GetBlockIndex,
    EmitEvent,
    Revert,
    HashSha256,
    VerifySignature,
}

impl BaalsHostFn {
    pub fn name(self) -> &'static str {
        match self {
            Self::StorageRead => "baals_storage_read",
            Self::StorageWrite => "baals_storage_write",
            Self::GetSender => "baals_get_sender",
            Self::GetContractId => "baals_get_contract_id",
            Self::GetBlockTimestamp => "baals_get_block_timestamp",
            Self::GetBlockIndex => "baals_get_block_index",
            Self::EmitEvent => "baals_emit_event",
            Self::Revert => "baals_revert",
            Self::HashSha256 => "baals_hash_sha256",
            Self::VerifySignature => "baals_verify_signature",
        }
    }

    fn params(self) -> Vec<ValType> {
        use ValType::I32;
        match self {
            Self::StorageRead | Self::StorageWrite | Self::EmitEvent => vec![I32, I32, I32, I32],
            Self::GetSender | Self::GetContractId => vec![I32],
            Self::GetBlockTimestamp | Self::GetBlockIndex => vec![],
            Self::Revert => vec![I32, I32],
            Self::HashSha256 => vec![I32, I32, I32],
            // pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len
            Self::VerifySignature => vec![I32, I32, I32, I32, I32, I32],
        }
    }

    fn results(self) -> Vec<ValType> {
        match self {
            Self::StorageRead | Self::StorageWrite | Self::VerifySignature => vec![ValType::I32],
            Self::GetBlockTimestamp | Self::GetBlockIndex => vec![ValType::I64],
            _ => vec![],
        }
    }
}

/// The legacy i64 call a graph node lowers to, and the BaaLS host function(s)
/// its in-module shim calls.
fn shim_host_fns(module: &str, name: &str) -> Result<&'static [BaalsHostFn], String> {
    use BaalsHostFn::*;
    let fns: &'static [BaalsHostFn] = match (module, name) {
        ("baals", "baals_read_storage") => &[StorageRead],
        ("baals", "baals_write_storage") => &[StorageWrite],
        ("baals", "baals_get_sender") => &[GetSender],
        ("baals", "baals_get_contract_id") => &[GetContractId],
        ("baals", "baals_get_block_timestamp") => &[GetBlockTimestamp],
        ("baals", "baals_get_block_height") => &[GetBlockIndex],
        ("baals", "baals_emit_event") => &[EmitEvent],
        ("baals", "baals_revert") => &[Revert],
        ("baals", "baals_hash_sha256") => &[HashSha256],
        _ => {
            return Err(format!(
                "'{}.{}' has no BaaLS host function yet, so graphs that use it cannot be \
                 compiled for the baals-wasm-v1 target. The BaaLS node only links module 'env', \
                 and the legacy i64 calls for ChronoNode, Resurgence, cross-contract calls, \
                 value transfer and runtime proof decoding have no byte-array lowering yet. \
                 The graph can still be run with `simulate --graph`.",
                module, name
            ))
        }
    };
    Ok(fns)
}

fn mem_arg64() -> MemArg {
    MemArg {
        offset: 0,
        align: 3,
        memory_index: 0,
    }
}

/// Deduplicating builder for the type section.
#[derive(Default)]
struct TypeTable {
    section: TypeSection,
    indices: HashMap<(Vec<ValType>, Vec<ValType>), u32>,
}

impl TypeTable {
    fn index(&mut self, params: Vec<ValType>, results: Vec<ValType>) -> u32 {
        if let Some(index) = self.indices.get(&(params.clone(), results.clone())) {
            return *index;
        }
        let index = self.indices.len() as u32;
        self.section.function(params.clone(), results.clone());
        self.indices.insert((params, results), index);
        index
    }
}

/// Packs a byte span in linear memory into an i64 value: pointer in the high
/// 32 bits, length in the low 32 bits.
fn pack_bytes(pointer: u32, length: usize) -> i64 {
    (((pointer as u64) << 32) | (length as u64 & 0xffff_ffff)) as i64
}

/// Static byte buffers placed in linear memory after the scratch area.
#[derive(Default)]
struct BytePool {
    offsets: HashMap<Vec<u8>, u32>,
    segments: Vec<(u32, Vec<u8>)>,
    next_offset: u32,
}

impl BytePool {
    fn new() -> Self {
        Self {
            offsets: HashMap::new(),
            segments: Vec::new(),
            next_offset: CONST_BASE,
        }
    }

    /// Assigns a stable address to `bytes` and returns it. Empty buffers are
    /// represented by `(0, 0)` and need no data segment.
    fn intern(&mut self, bytes: &[u8]) -> Result<u32, String> {
        if let Some(offset) = self.offsets.get(bytes) {
            return Ok(*offset);
        }
        if bytes.is_empty() {
            self.offsets.insert(Vec::new(), 0);
            return Ok(0);
        }
        let limit = MEMORY_MAX_PAGES * 65_536;
        let end = self.next_offset as u64 + bytes.len() as u64;
        if end > limit {
            return Err(format!(
                "Static byte constants need {} bytes of memory, which exceeds the \
                 baals-wasm-v1 limit of {} bytes",
                end, limit
            ));
        }
        let offset = self.next_offset;
        self.segments.push((offset, bytes.to_vec()));
        self.offsets.insert(bytes.to_vec(), offset);
        // Keep every constant 8-byte aligned.
        self.next_offset = ((end + 7) & !7) as u32;
        Ok(offset)
    }

    /// Memory pages required to hold the args page, scratch page and constants.
    fn memory_pages(&self) -> u64 {
        if self.segments.is_empty() {
            return MEMORY_MIN_PAGES;
        }
        let pages = (self.next_offset as u64).div_ceil(65_536);
        pages.max(MEMORY_MIN_PAGES)
    }
}

/// Indices and tables `emit_node` needs while generating `main_impl`.
struct EmitContext<'a> {
    shim_indices: &'a HashMap<String, u32>,
    byte_offsets: &'a HashMap<Vec<u8>, u32>,
    verify_helper_index: Option<u32>,
}

/// Walks an AST expression to collect static byte constants and whether the
/// module needs the `env.baals_verify_signature` import and helper.
fn scan_ast(
    node: &ASTNode,
    uses_verify_signature: &mut bool,
    byte_pool: &mut BytePool,
) -> Result<(), String> {
    match node {
        ASTNode::I64Const(_) | ASTNode::Nop => {}
        ASTNode::BytesConst(bytes) => {
            byte_pool.intern(bytes)?;
        }
        ASTNode::I64BinOp { left, right, .. } | ASTNode::I64Condition { left, right, .. } => {
            scan_ast(left, uses_verify_signature, byte_pool)?;
            scan_ast(right, uses_verify_signature, byte_pool)?;
        }
        ASTNode::I64UnaryOp { operand, .. } => {
            scan_ast(operand, uses_verify_signature, byte_pool)?;
        }
        ASTNode::I64IfElse {
            condition,
            when_true,
            when_false,
        } => {
            scan_ast(condition, uses_verify_signature, byte_pool)?;
            scan_ast(when_true, uses_verify_signature, byte_pool)?;
            scan_ast(when_false, uses_verify_signature, byte_pool)?;
        }
        ASTNode::IfElse {
            condition,
            true_body,
            false_body,
        } => {
            scan_ast(condition, uses_verify_signature, byte_pool)?;
            for statement in true_body.iter().chain(false_body) {
                scan_ast(statement, uses_verify_signature, byte_pool)?;
            }
        }
        ASTNode::Call { args, .. } => {
            for arg in args {
                scan_ast(arg, uses_verify_signature, byte_pool)?;
            }
        }
        ASTNode::VerifySignature {
            message,
            signature,
            public_key,
        } => {
            *uses_verify_signature = true;
            scan_ast(message, uses_verify_signature, byte_pool)?;
            scan_ast(signature, uses_verify_signature, byte_pool)?;
            scan_ast(public_key, uses_verify_signature, byte_pool)?;
        }
    }
    Ok(())
}

/// Builds the in-module helper behind `ASTNode::VerifySignature`.
///
/// Parameters are packed byte descriptors `(ptr << 32) | len` for message,
/// signature and public key. BaaLS's host function takes them as
/// `(pubkey_ptr, pubkey_len, msg_ptr, msg_len, sig_ptr, sig_len)` and returns
/// 1 for a valid signature, 0 for an invalid one or -1 on a memory error.
fn build_verify_signature_helper(host_index: u32) -> Function {
    let mut f = Function::new(vec![]);
    let push_span = |f: &mut Function, local: u32| {
        // Pointer: high 32 bits.
        f.instruction(&Instruction::LocalGet(local));
        f.instruction(&Instruction::I64Const(32));
        f.instruction(&Instruction::I64ShrU);
        f.instruction(&Instruction::I32WrapI64);
        // Length: low 32 bits.
        f.instruction(&Instruction::LocalGet(local));
        f.instruction(&Instruction::I32WrapI64);
    };
    push_span(&mut f, 2); // public key
    push_span(&mut f, 0); // message
    push_span(&mut f, 1); // signature
    f.instruction(&Instruction::Call(host_index));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::End);
    f
}

impl WasmGenerator {
    pub fn new() -> Self {
        Self
    }

    /// Generates a module for the `baals-wasm-v1` target.
    ///
    /// Module shape (matches what the BaaLS node expects):
    /// - imports only from module `env`, with BaaLS's pointer/length signatures;
    /// - exports `memory` and `main(args_ptr: i32, args_len: i32) -> i32`;
    /// - `main` runs the graph and writes its i64 result, little-endian, at
    ///   memory offset 0, returning the result length (8).
    ///
    /// Graph nodes still compute on i64 values. Each legacy i64 host call is
    /// lowered to a small in-module shim that stores keys and values as 8-byte
    /// little-endian buffers in a scratch area and calls the BaaLS host function.
    /// Byte-typed nodes (`VerifySignature`, folded `DecodeProof` outputs) carry
    /// spans as i64 descriptors `(ptr << 32) | len`; static bytes live in data
    /// segments placed after the scratch area.
    pub fn generate(&self, ast: &AST) -> Result<WasmGenResult, String> {
        let ordered_imports = self.collect_ordered_imports(ast);

        // Collect static byte constants and typed-node usage before laying out
        // imports, the function index space and the memory image.
        let mut uses_verify_signature = false;
        let mut byte_pool = BytePool::new();
        for node in &ast.body {
            scan_ast(node, &mut uses_verify_signature, &mut byte_pool)?;
        }

        // Which BaaLS host functions are needed, in a stable order.
        let mut host_fns: Vec<BaalsHostFn> = Vec::new();
        for (module_name, func_name) in &ordered_imports {
            ImportSignature::for_import(module_name, func_name).ok_or_else(|| {
                format!(
                    "Unsupported import function '{}.{}' during WASM generation",
                    module_name, func_name
                )
            })?;
            for host_fn in shim_host_fns(module_name, func_name)? {
                if !host_fns.contains(host_fn) {
                    host_fns.push(*host_fn);
                }
            }
        }
        if uses_verify_signature && !host_fns.contains(&BaalsHostFn::VerifySignature) {
            host_fns.push(BaalsHostFn::VerifySignature);
        }
        host_fns.sort();

        let mut types = TypeTable::default();
        let main_impl_type = types.index(vec![], vec![ValType::I64]);
        let entry_type = types.index(vec![ValType::I32, ValType::I32], vec![ValType::I32]);

        // Imports occupy function indices 0..host_fns.len().
        let mut import_section = ImportSection::new();
        let mut host_indices = HashMap::new();
        let mut import_names = Vec::new();
        for (index, host_fn) in host_fns.iter().enumerate() {
            let type_index = types.index(host_fn.params(), host_fn.results());
            import_section.import("env", host_fn.name(), EntityType::Function(type_index));
            host_indices.insert(*host_fn, index as u32);
            import_names.push(format!("env.{}", host_fn.name()));
        }

        // Defined functions: one shim per legacy call, then main_impl, then main.
        let mut functions = FunctionSection::new();
        let mut codes = CodeSection::new();
        let mut shim_indices = HashMap::new();
        let mut next_index = host_fns.len() as u32;
        for (module_name, func_name) in &ordered_imports {
            let key = import_key(module_name, func_name);
            if shim_indices.contains_key(&key) {
                continue;
            }
            let sig = ImportSignature::for_import(module_name, func_name)
                .ok_or_else(|| format!("Unsupported import '{}'", key))?;
            functions.function(types.index(sig.params.clone(), sig.results.clone()));
            codes.function(&build_shim(module_name, func_name, &host_indices)?);
            shim_indices.insert(key, next_index);
            next_index += 1;
        }

        let verify_helper_index = if uses_verify_signature {
            let host_index = *host_indices
                .get(&BaalsHostFn::VerifySignature)
                .ok_or_else(|| "Missing host import env.baals_verify_signature".to_string())?;
            let index = next_index;
            functions.function(types.index(
                vec![ValType::I64, ValType::I64, ValType::I64],
                vec![ValType::I64],
            ));
            codes.function(&build_verify_signature_helper(host_index));
            next_index += 1;
            Some(index)
        } else {
            None
        };

        let main_impl_index = next_index;
        functions.function(main_impl_type);
        let entry_index = main_impl_index + 1;
        functions.function(entry_type);

        // main_impl: the graph body, returning its last i64 value.
        let emit_ctx = EmitContext {
            shim_indices: &shim_indices,
            byte_offsets: &byte_pool.offsets,
            verify_helper_index,
        };
        let mut func_body = Function::new(vec![(1, ValType::I64)]);
        let result_local = 0u32;
        let mut has_result = false;
        for node in &ast.body {
            let produced_value = self.emit_node(&mut func_body, node, &emit_ctx)?;
            if produced_value {
                func_body.instruction(&Instruction::LocalSet(result_local));
                has_result = true;
            }
        }
        if has_result {
            func_body.instruction(&Instruction::LocalGet(result_local));
        } else {
            func_body.instruction(&Instruction::I64Const(0));
        }
        func_body.instruction(&Instruction::End);
        codes.function(&func_body);

        // main(args_ptr, args_len) -> result_len, BaaLS calling convention.
        let mut entry = Function::new(vec![]);
        entry.instruction(&Instruction::I32Const(0));
        entry.instruction(&Instruction::Call(main_impl_index));
        entry.instruction(&Instruction::I64Store(mem_arg64()));
        entry.instruction(&Instruction::I32Const(8));
        entry.instruction(&Instruction::End);
        codes.function(&entry);

        let mut memories = MemorySection::new();
        memories.memory(MemoryType {
            minimum: byte_pool.memory_pages(),
            maximum: Some(MEMORY_MAX_PAGES),
            memory64: false,
            shared: false,
        });

        let mut exports = ExportSection::new();
        exports.export("memory", ExportKind::Memory, 0);
        exports.export("main", ExportKind::Func, entry_index);

        let mut module = Module::new();
        module.section(&types.section);
        if !host_fns.is_empty() {
            module.section(&import_section);
        }
        module.section(&functions);
        module.section(&memories);
        module.section(&exports);
        module.section(&codes);
        if !byte_pool.segments.is_empty() {
            let mut data = DataSection::new();
            for (offset, bytes) in &byte_pool.segments {
                data.active(
                    0,
                    &ConstExpr::i32_const(*offset as i32),
                    bytes.iter().copied(),
                );
            }
            module.section(&data);
        }

        Ok(WasmGenResult {
            wasm_bytes: module.finish(),
            functions: vec!["main".to_string()],
            imports: import_names,
            exports: vec!["main".to_string(), "memory".to_string()],
        })
    }

    fn collect_ordered_imports(&self, ast: &AST) -> Vec<(String, String)> {
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();

        for (module_name, func_name) in &ast.imports {
            let key = import_key(module_name, func_name);
            if seen.insert(key) {
                ordered.push((module_name.clone(), func_name.clone()));
            }
        }

        ordered
    }

    fn emit_node(
        &self,
        func: &mut Function,
        node: &ASTNode,
        ctx: &EmitContext,
    ) -> Result<bool, String> {
        match node {
            ASTNode::I64Const(value) => {
                func.instruction(&Instruction::I64Const(*value));
                Ok(true)
            }
            ASTNode::I64BinOp { op, left, right } => {
                let left_produces = self.emit_node(func, left, ctx)?;
                let right_produces = self.emit_node(func, right, ctx)?;
                if !left_produces || !right_produces {
                    return Err("Binary operation requires value-producing operands".to_string());
                }

                if matches!(op, I64BinOpKind::Div) {
                    if let ASTNode::I64Const(0) = right.as_ref() {
                        return Err("Division by zero in WASM generation".to_string());
                    }
                }

                match op {
                    I64BinOpKind::Add => {
                        func.instruction(&Instruction::I64Add);
                    }
                    I64BinOpKind::Sub => {
                        func.instruction(&Instruction::I64Sub);
                    }
                    I64BinOpKind::Mul => {
                        func.instruction(&Instruction::I64Mul);
                    }
                    I64BinOpKind::Div => {
                        func.instruction(&Instruction::I64DivS);
                    }
                }

                Ok(true)
            }
            ASTNode::I64UnaryOp { op, operand } => {
                let produces = self.emit_node(func, operand, ctx)?;
                if !produces {
                    return Err("Unary operation requires a value-producing operand".to_string());
                }

                match op {
                    I64UnaryOpKind::Not => {
                        func.instruction(&Instruction::I64Eqz);
                        func.instruction(&Instruction::I64ExtendI32U);
                    }
                }

                Ok(true)
            }
            ASTNode::I64Condition { op, left, right } => match op {
                ConditionOpKind::And => {
                    let left_produces = self.emit_node(func, left, ctx)?;
                    if !left_produces {
                        return Err("AND condition left operand must produce a value".to_string());
                    }
                    func.instruction(&Instruction::I64Const(0));
                    func.instruction(&Instruction::I64Ne);

                    let right_produces = self.emit_node(func, right, ctx)?;
                    if !right_produces {
                        return Err("AND condition right operand must produce a value".to_string());
                    }
                    func.instruction(&Instruction::I64Const(0));
                    func.instruction(&Instruction::I64Ne);

                    func.instruction(&Instruction::I32And);
                    func.instruction(&Instruction::I64ExtendI32U);
                    Ok(true)
                }
                ConditionOpKind::Or => {
                    let left_produces = self.emit_node(func, left, ctx)?;
                    if !left_produces {
                        return Err("OR condition left operand must produce a value".to_string());
                    }
                    func.instruction(&Instruction::I64Const(0));
                    func.instruction(&Instruction::I64Ne);

                    let right_produces = self.emit_node(func, right, ctx)?;
                    if !right_produces {
                        return Err("OR condition right operand must produce a value".to_string());
                    }
                    func.instruction(&Instruction::I64Const(0));
                    func.instruction(&Instruction::I64Ne);

                    func.instruction(&Instruction::I32Or);
                    func.instruction(&Instruction::I64ExtendI32U);
                    Ok(true)
                }
                ConditionOpKind::Eq
                | ConditionOpKind::Ne
                | ConditionOpKind::Lt
                | ConditionOpKind::Gt => {
                    let left_produces = self.emit_node(func, left, ctx)?;
                    let right_produces = self.emit_node(func, right, ctx)?;
                    if !left_produces || !right_produces {
                        return Err(
                            "Comparison condition requires value-producing operands".to_string()
                        );
                    }

                    match op {
                        ConditionOpKind::Eq => {
                            func.instruction(&Instruction::I64Eq);
                        }
                        ConditionOpKind::Ne => {
                            func.instruction(&Instruction::I64Ne);
                        }
                        ConditionOpKind::Lt => {
                            func.instruction(&Instruction::I64LtS);
                        }
                        ConditionOpKind::Gt => {
                            func.instruction(&Instruction::I64GtS);
                        }
                        ConditionOpKind::And | ConditionOpKind::Or => unreachable!(),
                    }

                    func.instruction(&Instruction::I64ExtendI32U);
                    Ok(true)
                }
            },
            ASTNode::I64IfElse {
                condition,
                when_true,
                when_false,
            } => {
                let cond_produces = self.emit_node(func, condition, ctx)?;
                if !cond_produces {
                    return Err("I64IfElse condition must produce a value".to_string());
                }

                func.instruction(&Instruction::I64Eqz);
                func.instruction(&Instruction::If(BlockType::Result(ValType::I64)));

                let false_produces = self.emit_node(func, when_false, ctx)?;
                if !false_produces {
                    return Err("I64IfElse false branch must produce a value".to_string());
                }

                func.instruction(&Instruction::Else);

                let true_produces = self.emit_node(func, when_true, ctx)?;
                if !true_produces {
                    return Err("I64IfElse true branch must produce a value".to_string());
                }

                func.instruction(&Instruction::End);
                Ok(true)
            }
            ASTNode::IfElse {
                condition,
                true_body,
                false_body,
            } => {
                let cond_produces = self.emit_node(func, condition, ctx)?;
                if !cond_produces {
                    return Err("IfElse condition must produce a value".to_string());
                }

                func.instruction(&Instruction::I64Eqz);
                func.instruction(&Instruction::If(BlockType::Empty));

                for stmt in false_body {
                    if self.emit_node(func, stmt, ctx)? {
                        func.instruction(&Instruction::Drop);
                    }
                }

                func.instruction(&Instruction::Else);

                for stmt in true_body {
                    if self.emit_node(func, stmt, ctx)? {
                        func.instruction(&Instruction::Drop);
                    }
                }

                func.instruction(&Instruction::End);
                Ok(false)
            }
            ASTNode::Call {
                import_module,
                import_name,
                args,
            } => {
                let signature = ImportSignature::for_import(import_module, import_name)
                    .ok_or_else(|| {
                        format!(
                            "Unsupported import call '{}.{}' during WASM generation",
                            import_module, import_name
                        )
                    })?;

                if args.len() != signature.params.len() {
                    return Err(format!(
                        "Import '{}.{}' expects {} argument(s), found {}",
                        import_module,
                        import_name,
                        signature.params.len(),
                        args.len()
                    ));
                }

                for arg in args {
                    let produced = self.emit_node(func, arg, ctx)?;
                    if !produced {
                        return Err(format!(
                            "Import argument for '{}.{}' does not produce a value",
                            import_module, import_name
                        ));
                    }
                }

                let key = import_key(import_module, import_name);
                let func_index = ctx
                    .shim_indices
                    .get(&key)
                    .ok_or_else(|| format!("Missing function index for import '{}'", key))?;

                func.instruction(&Instruction::Call(*func_index));
                Ok(signature.returns_value())
            }
            ASTNode::BytesConst(bytes) => {
                let offset = *ctx.byte_offsets.get(bytes).ok_or_else(|| {
                    "Byte constant was not collected before WASM emission".to_string()
                })?;
                func.instruction(&Instruction::I64Const(pack_bytes(offset, bytes.len())));
                Ok(true)
            }
            ASTNode::VerifySignature {
                message,
                signature,
                public_key,
            } => {
                for arg in [message, signature, public_key] {
                    let produced = self.emit_node(func, arg, ctx)?;
                    if !produced {
                        return Err(
                            "VerifySignature operands must produce packed byte descriptors"
                                .to_string(),
                        );
                    }
                }
                let helper = ctx
                    .verify_helper_index
                    .ok_or_else(|| "VerifySignature helper was not emitted".to_string())?;
                func.instruction(&Instruction::Call(helper));
                Ok(true)
            }
            ASTNode::Nop => Ok(false),
        }
    }
}

fn import_key(module: &str, name: &str) -> String {
    format!("{}.{}", module, name)
}

/// Builds the in-module shim for one legacy i64 host call.
///
/// Keys and values cross the host boundary as 8-byte little-endian buffers in
/// the scratch area: key at `SCRATCH`, value at `SCRATCH + 8`, 32-byte host
/// outputs (sender, contract id, sha256) at `SCRATCH + 16`, of which the first
/// 8 bytes are read back as the i64 result.
fn build_shim(
    module: &str,
    name: &str,
    host_indices: &HashMap<BaalsHostFn, u32>,
) -> Result<Function, String> {
    let host = |host_fn: BaalsHostFn| -> Result<u32, String> {
        host_indices
            .get(&host_fn)
            .copied()
            .ok_or_else(|| format!("Missing host import {}", host_fn.name()))
    };
    let key_ptr = SCRATCH as i32;
    let value_ptr = (SCRATCH + 8) as i32;
    let out_ptr = (SCRATCH + 16) as i32;

    let store_param = |f: &mut Function, ptr: i32, local: u32| {
        f.instruction(&Instruction::I32Const(ptr));
        f.instruction(&Instruction::LocalGet(local));
        f.instruction(&Instruction::I64Store(mem_arg64()));
    };
    let clear_out = |f: &mut Function| {
        f.instruction(&Instruction::I32Const(out_ptr));
        f.instruction(&Instruction::I64Const(0));
        f.instruction(&Instruction::I64Store(mem_arg64()));
    };
    let load_out = |f: &mut Function, ptr: i32| {
        f.instruction(&Instruction::I32Const(ptr));
        f.instruction(&Instruction::I64Load(mem_arg64()));
    };

    let mut f;
    match (module, name) {
        ("baals", "baals_read_storage") => {
            // local 0: key (param), local 1: bytes read (i32)
            f = Function::new(vec![(1, ValType::I32)]);
            store_param(&mut f, key_ptr, 0);
            f.instruction(&Instruction::I32Const(key_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Const(value_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::Call(host(BaalsHostFn::StorageRead)?));
            f.instruction(&Instruction::LocalTee(1));
            // Missing key reads as 0, as in simulation.
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Result(ValType::I64)));
            f.instruction(&Instruction::I64Const(0));
            f.instruction(&Instruction::Else);
            // Anything but a full 8-byte value (host error -1, or a value this
            // contract did not write) traps instead of being misread.
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Ne);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::Unreachable);
            f.instruction(&Instruction::End);
            load_out(&mut f, value_ptr);
            f.instruction(&Instruction::End);
        }
        ("baals", "baals_write_storage") => {
            f = Function::new(vec![]);
            store_param(&mut f, key_ptr, 0);
            store_param(&mut f, value_ptr, 1);
            f.instruction(&Instruction::I32Const(key_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Const(value_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::Call(host(BaalsHostFn::StorageWrite)?));
            // Non-zero = refused (read-only call, no permission, out of gas).
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::Unreachable);
            f.instruction(&Instruction::End);
        }
        ("baals", "baals_get_sender") | ("baals", "baals_get_contract_id") => {
            let host_fn = if name == "baals_get_sender" {
                BaalsHostFn::GetSender
            } else {
                BaalsHostFn::GetContractId
            };
            f = Function::new(vec![]);
            clear_out(&mut f);
            f.instruction(&Instruction::I32Const(out_ptr));
            f.instruction(&Instruction::Call(host(host_fn)?));
            load_out(&mut f, out_ptr);
        }
        ("baals", "baals_get_block_timestamp") => {
            f = Function::new(vec![]);
            f.instruction(&Instruction::Call(host(BaalsHostFn::GetBlockTimestamp)?));
        }
        ("baals", "baals_get_block_height") => {
            f = Function::new(vec![]);
            f.instruction(&Instruction::Call(host(BaalsHostFn::GetBlockIndex)?));
        }
        ("baals", "baals_emit_event") => {
            f = Function::new(vec![]);
            store_param(&mut f, key_ptr, 0);
            store_param(&mut f, value_ptr, 1);
            f.instruction(&Instruction::I32Const(key_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Const(value_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::Call(host(BaalsHostFn::EmitEvent)?));
        }
        ("baals", "baals_revert") => {
            f = Function::new(vec![]);
            store_param(&mut f, key_ptr, 0);
            f.instruction(&Instruction::I32Const(key_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::Call(host(BaalsHostFn::Revert)?));
            // BaaLS only flags the revert; stop execution here as well.
            f.instruction(&Instruction::Unreachable);
        }
        ("baals", "baals_hash_sha256") => {
            f = Function::new(vec![]);
            store_param(&mut f, key_ptr, 0);
            clear_out(&mut f);
            f.instruction(&Instruction::I32Const(key_ptr));
            f.instruction(&Instruction::I32Const(8));
            f.instruction(&Instruction::I32Const(out_ptr));
            f.instruction(&Instruction::Call(host(BaalsHostFn::HashSha256)?));
            load_out(&mut f, out_ptr);
        }
        _ => {
            shim_host_fns(module, name)?;
            return Err(format!("No shim for '{}.{}'", module, name));
        }
    }
    f.instruction(&Instruction::End);
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::wasm::WasmRuntime;

    /// Runs a generated module through the local runtime, which links the same
    /// `env` host functions as a BaaLS node, and returns `main`'s i64 result.
    fn run_main(wasm: &[u8]) -> Result<i64, String> {
        let runtime = WasmRuntime::new(&Config::default()).unwrap();
        let result = runtime
            .simulate(wasm, serde_json::json!({}), 1_000_000)
            .map_err(|e| e.to_string())?;
        Ok(result.output["result"].as_i64().unwrap())
    }

    fn call(module: &str, name: &str, args: Vec<ASTNode>) -> ASTNode {
        ASTNode::Call {
            import_module: module.to_string(),
            import_name: name.to_string(),
            args,
        }
    }

    fn build_simple_ast() -> AST {
        AST {
            body: vec![ASTNode::I64BinOp {
                op: I64BinOpKind::Add,
                left: Box::new(ASTNode::I64Const(10)),
                right: Box::new(ASTNode::I64Const(20)),
            }],
            imports: vec![],
        }
    }

    fn build_arithmetic_ast() -> AST {
        AST {
            body: vec![
                ASTNode::I64BinOp {
                    op: I64BinOpKind::Add,
                    left: Box::new(ASTNode::I64Const(5)),
                    right: Box::new(ASTNode::I64Const(3)),
                },
                ASTNode::I64BinOp {
                    op: I64BinOpKind::Mul,
                    left: Box::new(ASTNode::I64Const(2)),
                    right: Box::new(ASTNode::I64Const(7)),
                },
                ASTNode::I64BinOp {
                    op: I64BinOpKind::Sub,
                    left: Box::new(ASTNode::I64Const(10)),
                    right: Box::new(ASTNode::I64Const(4)),
                },
            ],
            imports: vec![],
        }
    }

    #[test]
    fn test_generator_creates_valid_wasm() {
        let gen = WasmGenerator::new();
        let ast = build_simple_ast();
        let result = gen.generate(&ast).unwrap();

        assert_eq!(&result.wasm_bytes[0..4], &[0x00, 0x61, 0x73, 0x6d]);
        assert_eq!(&result.wasm_bytes[4..8], &[0x01, 0x00, 0x00, 0x00]);
        assert!(!result.wasm_bytes.is_empty());
        assert!(result.exports.contains(&"main".to_string()));
    }

    #[test]
    fn test_different_asts_produce_different_wasm() {
        let gen = WasmGenerator::new();

        let ast1 = build_simple_ast();
        let result1 = gen.generate(&ast1).unwrap();

        let ast2 = build_arithmetic_ast();
        let result2 = gen.generate(&ast2).unwrap();

        assert_ne!(
            result1.wasm_bytes, result2.wasm_bytes,
            "Different ASTs must produce different WASM bytecode"
        );
    }

    #[test]
    fn test_generated_wasm_validates_with_wasmtime() {
        let gen = WasmGenerator::new();
        let ast = build_simple_ast();
        let result = gen.generate(&ast).unwrap();

        let engine = wasmtime::Engine::default();
        let validation = wasmtime::Module::validate(&engine, &result.wasm_bytes);
        assert!(
            validation.is_ok(),
            "WASM validation failed: {:?}",
            validation.err()
        );
    }

    #[test]
    fn test_arithmetic_wasm_executes_correctly() {
        let gen = WasmGenerator::new();
        let ast = AST {
            body: vec![ASTNode::I64BinOp {
                op: I64BinOpKind::Add,
                left: Box::new(ASTNode::I64Const(15)),
                right: Box::new(ASTNode::I64Const(25)),
            }],
            imports: vec![],
        };
        let result = gen.generate(&ast).unwrap();
        assert!(result.imports.is_empty());
        assert_eq!(
            run_main(&result.wasm_bytes).unwrap(),
            40,
            "15 + 25 should equal 40"
        );
    }

    #[test]
    fn test_divide_by_zero_returns_error() {
        let gen = WasmGenerator::new();
        let ast = AST {
            body: vec![ASTNode::I64BinOp {
                op: I64BinOpKind::Div,
                left: Box::new(ASTNode::I64Const(10)),
                right: Box::new(ASTNode::I64Const(0)),
            }],
            imports: vec![],
        };
        assert!(gen.generate(&ast).is_err());
    }

    #[test]
    fn test_nested_expression_chain() {
        let gen = WasmGenerator::new();
        // (10 + 20) * 2
        let ast = AST {
            body: vec![ASTNode::I64BinOp {
                op: I64BinOpKind::Mul,
                left: Box::new(ASTNode::I64BinOp {
                    op: I64BinOpKind::Add,
                    left: Box::new(ASTNode::I64Const(10)),
                    right: Box::new(ASTNode::I64Const(20)),
                }),
                right: Box::new(ASTNode::I64Const(2)),
            }],
            imports: vec![],
        };
        let result = gen.generate(&ast).unwrap();
        assert_eq!(
            run_main(&result.wasm_bytes).unwrap(),
            60,
            "(10 + 20) * 2 should equal 60"
        );
    }

    #[test]
    fn test_storage_import_wasm_validates() {
        let gen = WasmGenerator::new();
        let ast = AST {
            body: vec![
                ASTNode::Call {
                    import_module: "baals".to_string(),
                    import_name: "baals_write_storage".to_string(),
                    args: vec![ASTNode::I64Const(7), ASTNode::I64Const(99)],
                },
                ASTNode::Call {
                    import_module: "baals".to_string(),
                    import_name: "baals_read_storage".to_string(),
                    args: vec![ASTNode::I64Const(7)],
                },
            ],
            imports: vec![
                ("baals".to_string(), "baals_write_storage".to_string()),
                ("baals".to_string(), "baals_read_storage".to_string()),
            ],
        };

        let result = gen.generate(&ast).unwrap();
        let engine = wasmtime::Engine::default();
        let validation = wasmtime::Module::validate(&engine, &result.wasm_bytes);
        assert!(
            validation.is_ok(),
            "WASM validation failed: {:?}",
            validation.err()
        );
        assert_eq!(
            result.imports,
            vec![
                "env.baals_storage_read".to_string(),
                "env.baals_storage_write".to_string()
            ]
        );
        // Write 99 under key 7, then read it back through the host.
        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 99);
    }

    #[test]
    fn test_if_else_branching_wasm_validates() {
        let gen = WasmGenerator::new();
        let ast = AST {
            body: vec![
                ASTNode::IfElse {
                    condition: Box::new(ASTNode::I64Const(1)),
                    true_body: vec![ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_write_storage".to_string(),
                        args: vec![ASTNode::I64Const(7), ASTNode::I64Const(42)],
                    }],
                    false_body: vec![ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_write_storage".to_string(),
                        args: vec![ASTNode::I64Const(7), ASTNode::I64Const(0)],
                    }],
                },
                ASTNode::I64IfElse {
                    condition: Box::new(ASTNode::I64Const(1)),
                    when_true: Box::new(ASTNode::Call {
                        import_module: "baals".to_string(),
                        import_name: "baals_read_storage".to_string(),
                        args: vec![ASTNode::I64Const(7)],
                    }),
                    when_false: Box::new(ASTNode::I64Const(0)),
                },
            ],
            imports: vec![
                ("baals".to_string(), "baals_write_storage".to_string()),
                ("baals".to_string(), "baals_read_storage".to_string()),
            ],
        };

        let result = gen.generate(&ast).unwrap();
        let engine = wasmtime::Engine::default();
        let validation = wasmtime::Module::validate(&engine, &result.wasm_bytes);
        assert!(
            validation.is_ok(),
            "WASM validation failed: {:?}",
            validation.err()
        );
    }

    #[test]
    fn test_baals_runtime_import_wasm_validates() {
        let gen = WasmGenerator::new();
        let supported = [
            ("baals_get_sender", 0usize),
            ("baals_get_contract_id", 0),
            ("baals_get_block_timestamp", 0),
            ("baals_get_block_height", 0),
            ("baals_hash_sha256", 1),
            ("baals_emit_event", 2),
        ];
        let mut body = Vec::new();
        let mut imports = Vec::new();
        for (name, arity) in supported {
            body.push(call(
                "baals",
                name,
                (0..arity)
                    .map(|i| ASTNode::I64Const(i as i64 + 1))
                    .collect(),
            ));
            imports.push(("baals".to_string(), name.to_string()));
        }
        let ast = AST { body, imports };

        let result = gen.generate(&ast).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &result.wasm_bytes).unwrap();
        for import in module.imports() {
            assert_eq!(import.module(), "env", "BaaLS only links module env");
        }
        run_main(&result.wasm_bytes).unwrap();
    }

    /// The import names and signatures must match the BaaLS node's host
    /// functions exactly, or the node refuses to instantiate the contract.
    #[test]
    fn test_host_imports_match_baals_node_signatures() {
        use wasmtime::ValType as V;
        let expected: &[(&str, &[V], &[V])] = &[
            (
                "baals_storage_read",
                &[V::I32, V::I32, V::I32, V::I32],
                &[V::I32],
            ),
            (
                "baals_storage_write",
                &[V::I32, V::I32, V::I32, V::I32],
                &[V::I32],
            ),
            ("baals_get_sender", &[V::I32], &[]),
            ("baals_get_contract_id", &[V::I32], &[]),
            ("baals_get_block_timestamp", &[], &[V::I64]),
            ("baals_get_block_index", &[], &[V::I64]),
            ("baals_emit_event", &[V::I32, V::I32, V::I32, V::I32], &[]),
            ("baals_revert", &[V::I32, V::I32], &[]),
            ("baals_hash_sha256", &[V::I32, V::I32, V::I32], &[]),
        ];
        let names = [
            ("baals_read_storage", 1usize),
            ("baals_write_storage", 2),
            ("baals_get_sender", 0),
            ("baals_get_contract_id", 0),
            ("baals_get_block_timestamp", 0),
            ("baals_get_block_height", 0),
            ("baals_emit_event", 2),
            ("baals_hash_sha256", 1),
            ("baals_revert", 1),
        ];
        let ast = AST {
            body: names
                .iter()
                .map(|(n, a)| call("baals", n, (0..*a).map(|_| ASTNode::I64Const(1)).collect()))
                .collect(),
            imports: names
                .iter()
                .map(|(n, _)| ("baals".to_string(), n.to_string()))
                .collect(),
        };
        let result = WasmGenerator::new().generate(&ast).unwrap();
        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &result.wasm_bytes).unwrap();
        let mut seen = 0;
        for import in module.imports() {
            let func = import.ty().unwrap_func().clone();
            let (_, params, results) = expected
                .iter()
                .find(|(n, _, _)| *n == import.name())
                .unwrap_or_else(|| panic!("unexpected import {}", import.name()));
            let got_params: Vec<_> = func.params().collect();
            let got_results: Vec<_> = func.results().collect();
            assert_eq!(got_params.len(), params.len(), "{}", import.name());
            assert_eq!(got_results.len(), results.len(), "{}", import.name());
            for (g, e) in got_params.iter().zip(params.iter()) {
                assert!(V::eq(g, e), "{} param", import.name());
            }
            for (g, e) in got_results.iter().zip(results.iter()) {
                assert!(V::eq(g, e), "{} result", import.name());
            }
            seen += 1;
        }
        assert_eq!(seen, expected.len());

        // Entry point and memory exports the node looks up.
        let main = module.get_export("main").unwrap().unwrap_func().clone();
        assert_eq!(main.params().count(), 2);
        assert_eq!(main.results().count(), 1);
        let memory = module.get_export("memory").unwrap().unwrap_memory().clone();
        assert!(memory.maximum().unwrap() <= 4096);
    }

    #[test]
    fn test_missing_storage_key_reads_zero() {
        let ast = AST {
            body: vec![call(
                "baals",
                "baals_read_storage",
                vec![ASTNode::I64Const(5)],
            )],
            imports: vec![("baals".to_string(), "baals_read_storage".to_string())],
        };
        let result = WasmGenerator::new().generate(&ast).unwrap();
        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 0);
    }

    #[test]
    fn test_revert_stops_execution() {
        let ast = AST {
            body: vec![call("baals", "baals_revert", vec![ASTNode::I64Const(3)])],
            imports: vec![("baals".to_string(), "baals_revert".to_string())],
        };
        let result = WasmGenerator::new().generate(&ast).unwrap();
        assert!(run_main(&result.wasm_bytes).is_err());
    }

    #[test]
    fn test_hash_import_runs_sha256() {
        let ast = AST {
            body: vec![call(
                "baals",
                "baals_hash_sha256",
                vec![ASTNode::I64Const(42)],
            )],
            imports: vec![("baals".to_string(), "baals_hash_sha256".to_string())],
        };
        let result = WasmGenerator::new().generate(&ast).unwrap();
        use sha2::Digest;
        let digest = sha2::Sha256::digest(42i64.to_le_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&digest[..8]);
        assert_eq!(
            run_main(&result.wasm_bytes).unwrap(),
            i64::from_le_bytes(first)
        );
    }

    /// RFC 8032 Section 7.1 TEST 1: empty message, public key and signature.
    fn rfc8032_test_vector() -> (Vec<u8>, Vec<u8>) {
        let public_key =
            hex::decode("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
                .unwrap();
        let signature = hex::decode(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        )
        .unwrap();
        (public_key, signature)
    }

    fn verify_signature_ast(message: Vec<u8>, signature: Vec<u8>, public_key: Vec<u8>) -> AST {
        AST {
            body: vec![ASTNode::VerifySignature {
                message: Box::new(ASTNode::BytesConst(message)),
                signature: Box::new(ASTNode::BytesConst(signature)),
                public_key: Box::new(ASTNode::BytesConst(public_key)),
            }],
            imports: vec![],
        }
    }

    #[test]
    fn test_verify_signature_calls_baals_host_function_with_byte_descriptors() {
        let (public_key, signature) = rfc8032_test_vector();
        let ast = verify_signature_ast(vec![], signature.clone(), public_key.clone());
        let result = WasmGenerator::new().generate(&ast).unwrap();
        assert_eq!(result.imports, vec!["env.baals_verify_signature"]);

        let engine = wasmtime::Engine::default();
        let module = wasmtime::Module::new(&engine, &result.wasm_bytes).unwrap();
        let imports: Vec<_> = module.imports().collect();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].module(), "env");
        assert_eq!(imports[0].name(), "baals_verify_signature");
        let import_ty = imports[0].ty();
        let ty = import_ty.unwrap_func();
        let params: Vec<_> = ty.params().collect();
        assert_eq!(params.len(), 6);
        assert!(params.iter().all(|p| matches!(p, wasmtime::ValType::I32)));
        let results: Vec<_> = ty.results().collect();
        assert_eq!(results.len(), 1);
        assert!(matches!(results[0], wasmtime::ValType::I32));

        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 1);
    }

    #[test]
    fn test_verify_signature_rejects_tampered_message_or_signature() {
        let (public_key, signature) = rfc8032_test_vector();

        let wrong_message =
            verify_signature_ast(b"tampered".to_vec(), signature.clone(), public_key.clone());
        let result = WasmGenerator::new().generate(&wrong_message).unwrap();
        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 0);

        let mut bad_signature = signature.clone();
        bad_signature[0] ^= 0x01;
        let wrong_signature = verify_signature_ast(vec![], bad_signature, public_key.clone());
        let result = WasmGenerator::new().generate(&wrong_signature).unwrap();
        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 0);

        // Truncated keys never verify and must not trap.
        let bad_key = verify_signature_ast(vec![], signature, public_key[..31].to_vec());
        let result = WasmGenerator::new().generate(&bad_key).unwrap();
        assert_eq!(run_main(&result.wasm_bytes).unwrap(), 0);
    }

    #[test]
    fn test_imports_without_baals_host_function_are_refused() {
        for (module, name) in [
            ("crypto", "crypto_verify_signature"),
            ("crypto", "crypto_decode_proof"),
            ("baals", "baals_call_contract"),
            ("baals", "baals_transfer_value"),
            ("chrononode", "chrononode_verify_archive_range"),
            ("resurgence", "resurgence_check_token_age"),
        ] {
            let ast = AST {
                body: vec![],
                imports: vec![(module.to_string(), name.to_string())],
            };
            let err = WasmGenerator::new().generate(&ast).unwrap_err();
            assert!(
                err.contains("no BaaLS host function"),
                "{}.{}: {}",
                module,
                name,
                err
            );
        }
    }
}
