//! Static `wasmparser` policy scanner executed BEFORE `Validator` and BEFORE Cranelift compilation.

use wasmparser::{
    BlockType, ComponentDefinedType, ComponentExternName, ComponentType, ComponentTypeDeclaration,
    ComponentTypeRef, ComponentValType, CompositeInnerType, CoreType, InstanceTypeDeclaration,
    ModuleTypeDeclaration, Operator, Parser, Payload, PrimitiveValType, RecGroup, StorageType,
    TypeRef, ValType, Validator, WasmFeatures,
};

/// Maximum raw `.wasm` binary size for micro-hooks (`4 MiB`).
pub const MAX_HOOK_WASM_BYTES: usize = 4 * 1024 * 1024;
/// Maximum raw Javy dynamic JS hook size (`64 KiB`).
pub const MAX_JAVY_HOOK_BYTES: usize = 64 * 1024;
/// Preventive `br_table` target count ceiling above the `CVE-2026-115893` fix (`65_520`).
pub const MAX_BR_TABLE_TARGETS: u32 = 65_520;

/// Static WebAssembly security policy violation detected prior to Cranelift compilation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PolicyViolation {
    /// Raw `.wasm` exceeds byte size cap.
    #[error("wasm binary exceeds max size ({actual} > {limit} bytes)")]
    BinaryTooLarge {
        /// Actual byte length.
        actual: usize,
        /// Configured ceiling.
        limit: usize,
    },
    /// Untrusted precompiled `.cwasm` (or non-`\0asm` payload) rejected on untrusted ingress.
    #[error("precompiled .cwasm is forbidden on untrusted ingress; supply signed .wasm")]
    UntrustedPrecompiledRejected,
    /// Structurally invalid WebAssembly binary or component.
    #[error("invalid wasm/component binary: {0}")]
    InvalidBinary(String),
    /// Floating-point instruction rejected under Zero-Float law.
    #[error("forbidden floating-point opcode `{opcode}` in function #{func_index} (0-float law)")]
    FloatOpcodeForbidden {
        /// Zero-based function index.
        func_index: u32,
        /// Operator debug name.
        opcode: String,
    },
    /// Floating-point value type rejected in signature, local, or global.
    #[error("forbidden floating-point value type `{ty}` in module signature/local/global")]
    FloatTypeForbidden {
        /// Type label (`"F32"` or `"F64"`).
        ty: &'static str,
    },
    /// Forbidden WASI import (FS, Sockets, HTTP, CLI/Env, legacy WASI preview).
    #[error("forbidden import `{import_name}` violates zero-IO WASI 0.2 policy")]
    ForbiddenImport {
        /// Offending import string.
        import_name: String,
    },
    /// `br_table` exceeds `MAX_BR_TABLE_TARGETS`.
    #[error("br_table target count {count} exceeds hard cap {MAX_BR_TABLE_TARGETS}")]
    BrTableTooLarge {
        /// Observed target count.
        count: u32,
    },
    /// Multiple linear memories declared inside a module (strictly 1 allowed).
    #[error("multiple linear memories ({count}) are forbidden; strictly 1 memory allowed")]
    MultipleMemoriesForbidden {
        /// Observed linear memory count.
        count: u32,
    },
}

/// Explicitly banned WASI HTTP runtime crate; all guest egress MUST use `aifina:transport@2.0.0/http-proxy`.
pub const BANNED_HTTP_CRATE: &str = "wasmtime-wasi-http";

const FORBIDDEN_IMPORT_PREFIXES: &[&str] = &[
    "wasi:filesystem/",
    "wasi:sockets/",
    "wasi:http/",
    "wasmtime-wasi-http",
    "wasi:cli/environment",
    "wasi:cli/exit",
    "wasi:cli/stdin",
    "wasi:cli/stdout",
    "wasi:cli/stderr",
    "wasi:cli/terminal",
    "wasi_snapshot_preview1",
    "wasi_unstable",
];

fn check_valtype(vt: ValType) -> Result<(), PolicyViolation> {
    match vt {
        ValType::F32 => Err(PolicyViolation::FloatTypeForbidden { ty: "F32" }),
        ValType::F64 => Err(PolicyViolation::FloatTypeForbidden { ty: "F64" }),
        _ => Ok(()),
    }
}

fn check_storage_type(st: StorageType) -> Result<(), PolicyViolation> {
    if let StorageType::Val(vt) = st {
        check_valtype(vt)?;
    }
    Ok(())
}

fn check_rec_group(group: &RecGroup) -> Result<(), PolicyViolation> {
    for sub in group.types() {
        match &sub.composite_type.inner {
            CompositeInnerType::Func(ft) => {
                for vt in ft.params().iter().chain(ft.results().iter()) {
                    check_valtype(*vt)?;
                }
            }
            CompositeInnerType::Array(at) => {
                check_storage_type(at.0.element_type)?;
            }
            CompositeInnerType::Struct(st) => {
                for field in st.fields.iter() {
                    check_storage_type(field.element_type)?;
                }
            }
            CompositeInnerType::Cont(_) => {}
        }
    }
    Ok(())
}

fn check_core_type(ct: &CoreType<'_>) -> Result<(), PolicyViolation> {
    match ct {
        CoreType::Rec(rec) => check_rec_group(rec),
        CoreType::Module(decls) => {
            for decl in decls.iter() {
                match decl {
                    ModuleTypeDeclaration::Type(rec) => check_rec_group(rec)?,
                    ModuleTypeDeclaration::Import(imp) => {
                        if let TypeRef::Global(gt) = imp.ty {
                            check_valtype(gt.content_type)?;
                        }
                    }
                    ModuleTypeDeclaration::Export {
                        ty: TypeRef::Global(gt),
                        ..
                    } => {
                        check_valtype(gt.content_type)?;
                    }
                    ModuleTypeDeclaration::OuterAlias { .. }
                    | ModuleTypeDeclaration::Export { .. } => {}
                }
            }
            Ok(())
        }
    }
}

fn check_primitive_valtype(pt: PrimitiveValType) -> Result<(), PolicyViolation> {
    match pt {
        PrimitiveValType::F32 => Err(PolicyViolation::FloatTypeForbidden { ty: "F32" }),
        PrimitiveValType::F64 => Err(PolicyViolation::FloatTypeForbidden { ty: "F64" }),
        _ => Ok(()),
    }
}

fn check_component_valtype(cvt: &ComponentValType) -> Result<(), PolicyViolation> {
    if let ComponentValType::Primitive(pt) = cvt {
        check_primitive_valtype(*pt)?;
    }
    Ok(())
}

fn check_component_type_ref(ty: &ComponentTypeRef) -> Result<(), PolicyViolation> {
    if let ComponentTypeRef::Value(cvt) = ty {
        check_component_valtype(cvt)?;
    }
    Ok(())
}

fn check_component_defined_type(def: &ComponentDefinedType<'_>) -> Result<(), PolicyViolation> {
    match def {
        ComponentDefinedType::Primitive(pt) => check_primitive_valtype(*pt),
        ComponentDefinedType::Record(fields) => {
            for (_, ty) in fields.iter() {
                check_component_valtype(ty)?;
            }
            Ok(())
        }
        ComponentDefinedType::Variant(cases) => {
            for case in cases.iter() {
                if let Some(ty) = &case.ty {
                    check_component_valtype(ty)?;
                }
            }
            Ok(())
        }
        ComponentDefinedType::List(ty)
        | ComponentDefinedType::Option(ty)
        | ComponentDefinedType::FixedLengthList(ty, _) => check_component_valtype(ty),
        ComponentDefinedType::Map(key, value) => {
            check_component_valtype(key)?;
            check_component_valtype(value)
        }
        ComponentDefinedType::Tuple(tys) => {
            for ty in tys.iter() {
                check_component_valtype(ty)?;
            }
            Ok(())
        }
        ComponentDefinedType::Result { ok, err } => {
            if let Some(ty) = ok {
                check_component_valtype(ty)?;
            }
            if let Some(ty) = err {
                check_component_valtype(ty)?;
            }
            Ok(())
        }
        ComponentDefinedType::Future(Some(ty)) | ComponentDefinedType::Stream(Some(ty)) => {
            check_component_valtype(ty)
        }
        ComponentDefinedType::Flags(_)
        | ComponentDefinedType::Enum(_)
        | ComponentDefinedType::Own(_)
        | ComponentDefinedType::Borrow(_)
        | ComponentDefinedType::Future(None)
        | ComponentDefinedType::Stream(None) => Ok(()),
    }
}

fn check_component_type(ct: &ComponentType<'_>) -> Result<(), PolicyViolation> {
    match ct {
        ComponentType::Defined(def) => check_component_defined_type(def),
        ComponentType::Func(ft) => {
            for (_, ty) in ft.params.iter() {
                check_component_valtype(ty)?;
            }
            if let Some(res) = &ft.result {
                check_component_valtype(res)?;
            }
            Ok(())
        }
        ComponentType::Instance(decls) => {
            for decl in decls.iter() {
                match decl {
                    InstanceTypeDeclaration::Type(inner) => check_component_type(inner)?,
                    InstanceTypeDeclaration::CoreType(core_ty) => check_core_type(core_ty)?,
                    InstanceTypeDeclaration::Export { ty, .. } => check_component_type_ref(ty)?,
                    InstanceTypeDeclaration::Alias(_) => {}
                }
            }
            Ok(())
        }
        ComponentType::Component(decls) => {
            for decl in decls.iter() {
                match decl {
                    ComponentTypeDeclaration::Type(inner) => check_component_type(inner)?,
                    ComponentTypeDeclaration::CoreType(core_ty) => check_core_type(core_ty)?,
                    ComponentTypeDeclaration::Export { ty, .. } => check_component_type_ref(ty)?,
                    ComponentTypeDeclaration::Import(imp) => check_component_type_ref(&imp.ty)?,
                    ComponentTypeDeclaration::Alias(_) => {}
                }
            }
            Ok(())
        }
        ComponentType::Resource { .. } => Ok(()),
    }
}

fn is_float_operator(op: &Operator<'_>) -> bool {
    let dbg = format!("{op:?}");
    dbg.starts_with("F32") || dbg.starts_with("F64") || dbg.contains("F32") || dbg.contains("F64")
}

fn check_import_name(name: &str) -> Result<(), PolicyViolation> {
    if FORBIDDEN_IMPORT_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix) || name.contains(prefix))
    {
        return Err(PolicyViolation::ForbiddenImport {
            import_name: name.to_owned(),
        });
    }
    Ok(())
}

/// Checks the full import name and, for `(implements ...)` imports, the implemented
/// interface too, so a forbidden interface cannot hide behind a neutral label.
pub(crate) fn check_component_import_name(
    name: &ComponentExternName<'_>,
) -> Result<(), PolicyViolation> {
    check_import_name(&name.full_name())?;
    if let Some(implements) = name.full_implements() {
        check_import_name(&implements)?;
    }
    Ok(())
}

/// Validates a raw `.wasm` module/component BEFORE Cranelift compilation:
/// - Rejects non-`\0asm` payloads (e.g. untrusted `.cwasm`)
/// - Runs policy scan FIRST (multi-memory, `br_table` cap, forbidden imports, 0-float)
/// - Then runs `wasmparser::Validator` without `threads`, `gc`, `exceptions`, `memory64`, `relaxed_simd`.
pub fn validate_wasm_policy(
    wasm_bytes: &[u8],
    max_bytes: usize,
    enforce_zero_float: bool,
) -> Result<(), PolicyViolation> {
    if wasm_bytes.len() > max_bytes {
        return Err(PolicyViolation::BinaryTooLarge {
            actual: wasm_bytes.len(),
            limit: max_bytes,
        });
    }
    if wasm_bytes.len() < 8 || &wasm_bytes[0..4] != b"\0asm" {
        return Err(PolicyViolation::UntrustedPrecompiledRejected);
    }

    let mut features = WasmFeatures::WASM2;
    features.insert(WasmFeatures::COMPONENT_MODEL);
    features.remove(WasmFeatures::RELAXED_SIMD);
    features.remove(WasmFeatures::THREADS);
    features.remove(WasmFeatures::MEMORY64);
    features.remove(WasmFeatures::GC);
    features.remove(WasmFeatures::EXCEPTIONS);

    // Order is normative: policy scan runs BEFORE Validator so dual-memory returns
    // `MultipleMemoriesForbidden` instead of `InvalidBinary` (test t01b).
    let mut func_index: u32 = 0;
    let mut memory_count: u32 = 0;
    for payload in Parser::new(0).parse_all(wasm_bytes) {
        let payload = payload.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
        match payload {
            Payload::Version { .. } => {
                memory_count = 0;
            }
            Payload::ComponentImportSection(reader) => {
                for import in reader {
                    let import =
                        import.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_component_import_name(&import.name)?;
                    if enforce_zero_float {
                        check_component_type_ref(&import.ty)?;
                    }
                }
            }
            Payload::ComponentExportSection(reader) if enforce_zero_float => {
                for export in reader {
                    let export =
                        export.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    if let Some(ty) = &export.ty {
                        check_component_type_ref(ty)?;
                    }
                }
            }
            Payload::CoreTypeSection(reader) if enforce_zero_float => {
                for ty in reader {
                    let ty = ty.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_core_type(&ty)?;
                }
            }
            Payload::ComponentTypeSection(reader) if enforce_zero_float => {
                for ty in reader {
                    let ty = ty.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_component_type(&ty)?;
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import =
                        import.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_import_name(import.module)?;
                    if import.module.contains("wasi") {
                        check_import_name(&format!("{}:{}", import.module, import.name))?;
                    }
                    match import.ty {
                        TypeRef::Global(gt) if enforce_zero_float => {
                            check_valtype(gt.content_type)?;
                        }
                        TypeRef::Memory(_) => {
                            memory_count = memory_count.saturating_add(1);
                            if memory_count > 1 {
                                return Err(PolicyViolation::MultipleMemoriesForbidden {
                                    count: memory_count,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Payload::MemorySection(reader) => {
                memory_count = memory_count.saturating_add(reader.count());
                if memory_count > 1 {
                    return Err(PolicyViolation::MultipleMemoriesForbidden {
                        count: memory_count,
                    });
                }
            }
            Payload::TypeSection(reader) if enforce_zero_float => {
                for group in reader {
                    let group = group.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_rec_group(&group)?;
                }
            }
            Payload::GlobalSection(reader) if enforce_zero_float => {
                for global in reader {
                    let global =
                        global.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    check_valtype(global.ty.content_type)?;
                    let ops = global.init_expr.get_operators_reader();
                    for op in ops {
                        let op = op.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                        if is_float_operator(&op) {
                            return Err(PolicyViolation::FloatOpcodeForbidden {
                                func_index: 0,
                                opcode: format!("{op:?}"),
                            });
                        }
                    }
                }
            }
            Payload::CodeSectionEntry(body) => {
                let idx = func_index;
                func_index = func_index.saturating_add(1);
                if enforce_zero_float {
                    let locals = body
                        .get_locals_reader()
                        .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    for local in locals {
                        let (_, vt) =
                            local.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                        check_valtype(vt)?;
                    }
                }
                let ops = body
                    .get_operators_reader()
                    .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                for op in ops {
                    let op = op.map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
                    if let Operator::BrTable { targets } = &op
                        && targets.len() > MAX_BR_TABLE_TARGETS
                    {
                        return Err(PolicyViolation::BrTableTooLarge {
                            count: targets.len(),
                        });
                    }
                    if enforce_zero_float {
                        if let Operator::Block {
                            blockty: BlockType::Type(vt),
                        }
                        | Operator::Loop {
                            blockty: BlockType::Type(vt),
                        }
                        | Operator::If {
                            blockty: BlockType::Type(vt),
                        } = &op
                        {
                            check_valtype(*vt)?;
                        }
                        if is_float_operator(&op) {
                            return Err(PolicyViolation::FloatOpcodeForbidden {
                                func_index: idx,
                                opcode: format!("{op:?}"),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut validator = Validator::new_with_features(features);
    validator
        .validate_all(wasm_bytes)
        .map_err(|e| PolicyViolation::InvalidBinary(e.to_string()))?;
    Ok(())
}
