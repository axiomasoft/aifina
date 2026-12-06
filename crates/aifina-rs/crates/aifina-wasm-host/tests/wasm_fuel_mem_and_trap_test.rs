//! Hostile sandbox, Component Model WIT contract, cumulative memory quota, `post_return` trap,
//! per-store epoch isolation, and mid-execution `KillSwitch` tests for `aifina-wasm-host`
//! (P1.4 §4.1, Scenario F11, B2, B3, M2, M3).

use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use aifina_wasm_host::{
    AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT, AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED,
    AIFINA_RS_ERR_WASM_INVALID_MODULE, AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED,
    AIFINA_RS_ERR_WASM_TRAP, HOOKS_WIT_CONTRACT, KillSwitch, MAX_FUEL_CEILING,
    MAX_MEMORY_MIB_CEILING, MAX_TIMEOUT_MS_CEILING, WasmHookSandbox, WasmHostError,
    WasmSandboxLimits, global_kill_switch, run_wasm_hook,
};
use wasm_encoder::{
    CanonicalOption, CodeSection, Component, ComponentExportKind, ComponentExportSection,
    ComponentTypeSection, ComponentValType, ConstExpr, DataSection, ExportKind, ExportSection,
    Function, FunctionSection, GlobalSection, GlobalType, Instruction, MemorySection, MemoryType,
    Module, ModuleSection, PrimitiveValType, TypeSection, ValType,
};

/// Encodes an unsigned LEB128 integer.
fn push_u32_leb(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

/// Encodes a signed LEB128 integer.
fn push_i32_leb(out: &mut Vec<u8>, mut val: i32) {
    loop {
        let byte = (val & 0x7f) as u8;
        val >>= 7;
        let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn push_section(wasm: &mut Vec<u8>, section_id: u8, payload: &[u8]) {
    wasm.push(section_id);
    push_u32_leb(wasm, u32::try_from(payload.len()).unwrap_or(0));
    wasm.extend_from_slice(payload);
}

fn push_name(out: &mut Vec<u8>, name: &str) {
    push_u32_leb(out, u32::try_from(name.len()).unwrap_or(0));
    out.extend_from_slice(name.as_bytes());
}

/// Builds `(module (func (export "contribute_posting") (loop (nop)*16 (br 0))))` so 10_000_000
/// fuel instructions burn in ~2 ms (deterministically hitting fuel status 51 well inside 15 ms).
fn build_infinite_loop_wasm() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    push_section(&mut wasm, 3, &[1, 0]);
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let mut body = vec![0x00, 0x03, 0x40];
    body.extend(std::iter::repeat_n(0x01u8, 16));
    body.extend_from_slice(&[0x0c, 0x00, 0x0b, 0x0b]);
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a tight infinite loop `(loop br 0)` that executes ~few million fuel per 10+ ms so
/// epoch/KillSwitch interrupts cleanly before fuel runs out.
fn build_tight_infinite_loop_wasm() -> Vec<u8> {
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    module.section(&types);

    let mut funcs = FunctionSection::new();
    funcs.function(0);
    module.section(&funcs);

    let mut exports = ExportSection::new();
    exports.export("contribute_posting", ExportKind::Func, 0);
    module.section(&exports);

    let mut codes = CodeSection::new();
    let mut f = Function::new([]);
    f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
    f.instruction(&Instruction::Br(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    codes.function(&f);
    module.section(&codes);
    module.finish()
}

/// Builds a finite spin-loop module burning `iterations` loop steps and returning `42`.
fn build_finite_work_wasm(iterations: i32) -> Vec<u8> {
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], [ValType::I32]);
    module.section(&types);

    let mut funcs = FunctionSection::new();
    funcs.function(0);
    module.section(&funcs);

    let mut exports = ExportSection::new();
    exports.export("contribute_posting", ExportKind::Func, 0);
    module.section(&exports);

    let mut codes = CodeSection::new();
    let mut f = Function::new([(1, ValType::I32)]);
    f.instruction(&Instruction::I32Const(iterations));
    f.instruction(&Instruction::LocalSet(0));
    f.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalTee(0));
    f.instruction(&Instruction::BrIf(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(42));
    f.instruction(&Instruction::End);
    codes.function(&f);
    module.section(&codes);
    module.finish()
}

/// Builds `(module (memory 1) (func (export "grow_64m") (drop (memory.grow (i32.const grow_pages)))))`.
fn build_memory_grow_wasm(grow_pages: i32) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    push_section(&mut wasm, 3, &[1, 0]);
    push_section(&mut wasm, 5, &[1, 0x00, 1]);
    let mut exp = vec![1];
    push_name(&mut exp, "grow_64m");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let mut body = vec![0x00, 0x41];
    push_i32_leb(&mut body, grow_pages);
    body.extend_from_slice(&[0x40, 0x00, 0x1a, 0x0b]);
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a WASM module requesting a forbidden host/WASI import `(import <module> <name> (func))`.
fn build_forbidden_import_wasm(import_module: &str, import_name: &str) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    let mut imp = vec![1];
    push_name(&mut imp, import_module);
    push_name(&mut imp, import_name);
    imp.push(0x00);
    imp.push(0x00);
    push_section(&mut wasm, 2, &imp);
    push_section(&mut wasm, 3, &[1, 0]);
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x01);
    push_section(&mut wasm, 7, &exp);
    let body = [0x00, 0x10, 0x00, 0x0b];
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds `(module (func (export "trap_now") unreachable))`.
fn build_unreachable_trap_wasm() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    push_section(&mut wasm, 3, &[1, 0]);
    let mut exp = vec![1];
    push_name(&mut exp, "trap_now");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let body = [0x00, 0x00, 0x0b];
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a pure deterministic WASM module `(func (export "contribute_posting") (result i32) i32.const 42)`.
fn build_pure_return_42_wasm() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 1, 0x7f]);
    push_section(&mut wasm, 3, &[1, 0]);
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let body = [0x00, 0x41, 42, 0x0b];
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a pure JSON-returning hook exporting `memory` and `contribute_posting(i32, i32) -> i64`
/// with a static data segment containing canonical JCS JSON at offset 1024.
fn build_jcs_memory_hook_wasm(json_payload: &[u8]) -> Vec<u8> {
    let offset: u32 = 1024;
    let len = u32::try_from(json_payload.len()).unwrap_or(0);
    let packed: i64 = ((i64::from(offset)) << 32) | i64::from(len);

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 2, 0x7f, 0x7f, 1, 0x7e]);
    push_section(&mut wasm, 3, &[1, 0]);
    push_section(&mut wasm, 5, &[1, 0x00, 1]);
    let mut exp = vec![2];
    push_name(&mut exp, "memory");
    exp.push(0x02);
    exp.push(0x00);
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let mut body = vec![0x00, 0x42];
    let mut v = packed;
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && (byte & 0x40) == 0) || (v == -1 && (byte & 0x40) != 0);
        if done {
            body.push(byte);
            break;
        }
        body.push(byte | 0x80);
    }
    body.push(0x0b);
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    let mut data = vec![1, 0x00, 0x41];
    push_i32_leb(&mut data, i32::try_from(offset).unwrap_or(1024));
    data.push(0x0b);
    push_u32_leb(&mut data, len);
    data.extend_from_slice(json_payload);
    push_section(&mut wasm, 11, &data);
    wasm
}

#[derive(Clone, Copy)]
enum PostReturnBehavior {
    Clean,
    Trap,
    InfiniteLoop,
}

#[derive(Clone, Copy)]
enum ComponentResultKind {
    ValidVerdictOk,
    ValidRejectionErr,
    EmptyResultVoid,
    WrongTypeS32,
}

/// Builds a REAL WASI 0.2 Component Model binary (magic `\0asm\x0d\x00\x01\x00`) with zero imports,
/// implementing `contribute-posting` with configurable signature, `post_return` behavior, and
/// optional second core instance memory (to test cumulative multi-instance memory limits B2!).
fn build_real_wasi02_component(
    result_kind: ComponentResultKind,
    post_return: PostReturnBehavior,
    primary_mem_pages: u64,
    extra_instance_mem_pages: Option<u64>,
) -> Vec<u8> {
    // 1. Construct core module implementing canonical ABI `cabi_realloc`, `contribute`, and `post_ret`.
    let mut core = Module::new();
    let mut types = TypeSection::new();
    // type 0: cabi_realloc(i32, i32, i32, i32) -> i32
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        [ValType::I32],
    );
    // type 1: contribute(ctx_ptr: i32) -> result (i32 pointer or void or s32)
    // Note: hook-context has 6 fields = 12 i32s (6 * (ptr, len)), <= MAX_FLAT_PARAMS (16),
    // so Canonical ABI passes hook-context as 12 flat i32 params!
    let ctx_flat_params = [ValType::I32; 12];
    match result_kind {
        ComponentResultKind::ValidVerdictOk
        | ComponentResultKind::ValidRejectionErr
        | ComponentResultKind::WrongTypeS32 => {
            types.ty().function(ctx_flat_params, [ValType::I32]);
        }
        ComponentResultKind::EmptyResultVoid => {
            types.ty().function(ctx_flat_params, []);
        }
    }
    // type 2: post_return(ret_ptr: i32) -> ()
    types.ty().function([ValType::I32], []);
    core.section(&types);

    let mut funcs = FunctionSection::new();
    funcs.function(0); // func 0: cabi_realloc
    funcs.function(1); // func 1: contribute
    funcs.function(2); // func 2: post_return
    core.section(&funcs);

    let mut mems = MemorySection::new();
    mems.memory(MemoryType {
        minimum: primary_mem_pages,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    core.section(&mems);

    // Bump allocator global starting at 4096.
    let mut globals = GlobalSection::new();
    globals.global(
        GlobalType {
            val_type: ValType::I32,
            mutable: true,
            shared: false,
        },
        &ConstExpr::i32_const(4096),
    );
    core.section(&globals);

    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("cabi_realloc", ExportKind::Func, 0);
    exports.export("contribute", ExportKind::Func, 1);
    exports.export("post_return", ExportKind::Func, 2);
    core.section(&exports);

    // Static payload layout in linear memory at offset 1024:
    // String pool:
    //   1024: "62.01" (len 5)
    //   1032: "90.01" (len 5)
    //   1040: "RUB"   (len 3)
    //   1048: "{}"    (len 2)
    //   1056: "E_TEST" (len 6)
    //   1064: "amount" (len 6)
    //   1072: "blocked by hook" (len 15)
    //
    // LedgerLegProposal record (offset 1200, size 40 bytes, align 8):
    //   +0..8:   debit-account  (ptr=1024, len=5)
    //   +8..16:  credit-account (ptr=1032, len=5)
    //   +16..24: amount-minor   (s64 = 12500)
    //   +24..32: currency       (ptr=1040, len=3)
    //   +32..40: dimensions-jcs (ptr=1048, len=2)
    //
    // Result<HookVerdict, HookRejection> return area (offset 1300):
    //   Case Ok(HookVerdict):
    //     +0:  discriminant u8 = 0 (Ok)
    //     +4:  legs.ptr = 1200, +8: legs.len = 1
    //     +12: register-deltas-jcs.ptr = 1048, +16: len = 2 ("{}")
    //     +20: warnings.ptr = 0, +24: warnings.len = 0
    //   Case Err(HookRejection):
    //     +0:  discriminant u8 = 1 (Err)
    //     +4:  code.ptr = 1056, +8: code.len = 6
    //     +12: field option disc = 1 (Some), +16: ptr = 1064, +20: len = 6
    //     +24: message.ptr = 1072, +28: message.len = 15
    let mut mem_init = vec![0u8; 384];
    mem_init[0..5].copy_from_slice(b"62.01");
    mem_init[8..13].copy_from_slice(b"90.01");
    mem_init[16..19].copy_from_slice(b"RUB");
    mem_init[24..26].copy_from_slice(b"{}");
    mem_init[32..38].copy_from_slice(b"E_TEST");
    mem_init[40..46].copy_from_slice(b"amount");
    mem_init[48..63].copy_from_slice(b"blocked by hook");

    // LedgerLegProposal at 1200 (rel offset 176):
    let leg_off = 176usize;
    mem_init[leg_off..leg_off + 4].copy_from_slice(&1024u32.to_le_bytes());
    mem_init[leg_off + 4..leg_off + 8].copy_from_slice(&5u32.to_le_bytes());
    mem_init[leg_off + 8..leg_off + 12].copy_from_slice(&1032u32.to_le_bytes());
    mem_init[leg_off + 12..leg_off + 16].copy_from_slice(&5u32.to_le_bytes());
    mem_init[leg_off + 16..leg_off + 24].copy_from_slice(&12500i64.to_le_bytes());
    mem_init[leg_off + 24..leg_off + 28].copy_from_slice(&1040u32.to_le_bytes());
    mem_init[leg_off + 28..leg_off + 32].copy_from_slice(&3u32.to_le_bytes());
    mem_init[leg_off + 32..leg_off + 36].copy_from_slice(&1048u32.to_le_bytes());
    mem_init[leg_off + 36..leg_off + 40].copy_from_slice(&2u32.to_le_bytes());

    // Return area at 1300 (rel offset 276):
    let ret_off = 276usize;
    match result_kind {
        ComponentResultKind::ValidVerdictOk => {
            mem_init[ret_off] = 0; // Ok
            mem_init[ret_off + 4..ret_off + 8].copy_from_slice(&1200u32.to_le_bytes());
            mem_init[ret_off + 8..ret_off + 12].copy_from_slice(&1u32.to_le_bytes());
            mem_init[ret_off + 12..ret_off + 16].copy_from_slice(&1048u32.to_le_bytes());
            mem_init[ret_off + 16..ret_off + 20].copy_from_slice(&2u32.to_le_bytes());
            mem_init[ret_off + 20..ret_off + 24].copy_from_slice(&0u32.to_le_bytes());
            mem_init[ret_off + 24..ret_off + 28].copy_from_slice(&0u32.to_le_bytes());
        }
        ComponentResultKind::ValidRejectionErr => {
            mem_init[ret_off] = 1; // Err
            mem_init[ret_off + 4..ret_off + 8].copy_from_slice(&1056u32.to_le_bytes());
            mem_init[ret_off + 8..ret_off + 12].copy_from_slice(&6u32.to_le_bytes());
            mem_init[ret_off + 12] = 1; // Some
            mem_init[ret_off + 16..ret_off + 20].copy_from_slice(&1064u32.to_le_bytes());
            mem_init[ret_off + 20..ret_off + 24].copy_from_slice(&6u32.to_le_bytes());
            mem_init[ret_off + 24..ret_off + 28].copy_from_slice(&1072u32.to_le_bytes());
            mem_init[ret_off + 28..ret_off + 32].copy_from_slice(&15u32.to_le_bytes());
        }
        ComponentResultKind::EmptyResultVoid | ComponentResultKind::WrongTypeS32 => {}
    }

    let mut codes = CodeSection::new();
    // func 0: cabi_realloc(old_ptr, old_size, align, new_size) -> ptr
    let mut f_realloc = Function::new([(1, ValType::I32)]);
    f_realloc.instruction(&Instruction::GlobalGet(0));
    f_realloc.instruction(&Instruction::LocalSet(4));
    f_realloc.instruction(&Instruction::GlobalGet(0));
    f_realloc.instruction(&Instruction::LocalGet(3));
    f_realloc.instruction(&Instruction::I32Add);
    f_realloc.instruction(&Instruction::I32Const(8));
    f_realloc.instruction(&Instruction::I32Add);
    f_realloc.instruction(&Instruction::GlobalSet(0));
    f_realloc.instruction(&Instruction::LocalGet(4));
    f_realloc.instruction(&Instruction::End);
    codes.function(&f_realloc);

    // func 1: contribute(...)
    let mut f_contrib = Function::new([]);
    match result_kind {
        ComponentResultKind::ValidVerdictOk | ComponentResultKind::ValidRejectionErr => {
            f_contrib.instruction(&Instruction::I32Const(1300));
        }
        ComponentResultKind::WrongTypeS32 => {
            f_contrib.instruction(&Instruction::I32Const(42));
        }
        ComponentResultKind::EmptyResultVoid => {}
    }
    f_contrib.instruction(&Instruction::End);
    codes.function(&f_contrib);

    // func 2: post_return(ret_ptr)
    let mut f_post = Function::new([]);
    match post_return {
        PostReturnBehavior::Clean => {}
        PostReturnBehavior::Trap => {
            f_post.instruction(&Instruction::Unreachable);
        }
        PostReturnBehavior::InfiniteLoop => {
            f_post.instruction(&Instruction::Loop(wasm_encoder::BlockType::Empty));
            f_post.instruction(&Instruction::Br(0));
            f_post.instruction(&Instruction::End);
        }
    }
    f_post.instruction(&Instruction::End);
    codes.function(&f_post);
    core.section(&codes);

    let mut data = DataSection::new();
    data.active(0, &ConstExpr::i32_const(1024), mem_init);
    core.section(&data);

    // 2. Wrap into a real WASI 0.2 Component Model binary!
    let mut comp = Component::new();
    comp.section(&ModuleSection(&core));

    if let Some(extra_pages) = extra_instance_mem_pages {
        let mut core2 = Module::new();
        let mut mems2 = MemorySection::new();
        mems2.memory(MemoryType {
            minimum: extra_pages,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        core2.section(&mems2);
        comp.section(&ModuleSection(&core2));
    }

    let mut instances = wasm_encoder::InstanceSection::new();
    instances.instantiate(0, Vec::<(&str, wasm_encoder::ModuleArg)>::new());
    if extra_instance_mem_pages.is_some() {
        instances.instantiate(1, Vec::<(&str, wasm_encoder::ModuleArg)>::new());
    }
    comp.section(&instances);

    // Alias memory, cabi_realloc, contribute, post_return from core instance 0.
    let mut aliases = wasm_encoder::ComponentAliasSection::new();
    aliases.alias(wasm_encoder::Alias::CoreInstanceExport {
        instance: 0,
        kind: ExportKind::Memory,
        name: "memory",
    });
    aliases.alias(wasm_encoder::Alias::CoreInstanceExport {
        instance: 0,
        kind: ExportKind::Func,
        name: "cabi_realloc",
    });
    aliases.alias(wasm_encoder::Alias::CoreInstanceExport {
        instance: 0,
        kind: ExportKind::Func,
        name: "contribute",
    });
    aliases.alias(wasm_encoder::Alias::CoreInstanceExport {
        instance: 0,
        kind: ExportKind::Func,
        name: "post_return",
    });
    comp.section(&aliases);

    // Component types matching `axioma:hooks@2.0.0`, exporting each nominal record type
    // per Component Model validation rules before referencing it in exported functions:
    //   type 0:  list<u8>
    //   type 1:  record hook-context (raw)
    //   export "hook-context" -> type 2
    //   type 3:  record ledger-leg-proposal (raw)
    //   export "ledger-leg-proposal" -> type 4
    //   type 5:  list<type 4>
    //   type 6:  list<string>
    //   type 7:  record hook-verdict (raw)
    //   export "hook-verdict" -> type 8
    //   type 9:  option<string>
    //   type 10: record hook-rejection (raw)
    //   export "hook-rejection" -> type 11
    //   type 12: result<type 8, type 11>
    //   type 13: func(ctx: type 2) -> ...
    let mut t1 = ComponentTypeSection::new();
    t1.defined_type()
        .list(ComponentValType::Primitive(PrimitiveValType::U8)); // 0
    t1.defined_type().record([
        (
            "org-ulid",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "doc-ulid",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "economic-date",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "book-code",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        ("doc-jcs", ComponentValType::Type(0)),
        ("prefetched-slices-jcs", ComponentValType::Type(0)),
    ]); // 1
    comp.section(&t1);

    let mut e1 = ComponentExportSection::new();
    e1.export("hook-context", ComponentExportKind::Type, 1, None); // -> type 2
    comp.section(&e1);

    let mut t2 = ComponentTypeSection::new();
    t2.defined_type().record([
        (
            "debit-account",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "credit-account",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "amount-minor",
            ComponentValType::Primitive(PrimitiveValType::S64),
        ),
        (
            "currency",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        (
            "dimensions-jcs",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
    ]); // 3
    comp.section(&t2);

    let mut e2 = ComponentExportSection::new();
    e2.export("ledger-leg-proposal", ComponentExportKind::Type, 3, None); // -> type 4
    comp.section(&e2);

    let mut t3 = ComponentTypeSection::new();
    t3.defined_type().list(ComponentValType::Type(4)); // 5
    t3.defined_type()
        .list(ComponentValType::Primitive(PrimitiveValType::String)); // 6
    t3.defined_type().record([
        ("legs", ComponentValType::Type(5)),
        ("register-deltas-jcs", ComponentValType::Type(0)),
        ("warnings", ComponentValType::Type(6)),
    ]); // 7
    comp.section(&t3);

    let mut e3 = ComponentExportSection::new();
    e3.export("hook-verdict", ComponentExportKind::Type, 7, None); // -> type 8
    comp.section(&e3);

    let mut t4 = ComponentTypeSection::new();
    t4.defined_type()
        .option(ComponentValType::Primitive(PrimitiveValType::String)); // 9
    t4.defined_type().record([
        (
            "code",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
        ("field", ComponentValType::Type(9)),
        (
            "message",
            ComponentValType::Primitive(PrimitiveValType::String),
        ),
    ]); // 10
    comp.section(&t4);

    let mut e4 = ComponentExportSection::new();
    e4.export("hook-rejection", ComponentExportKind::Type, 10, None); // -> type 11
    comp.section(&e4);

    let mut t5 = ComponentTypeSection::new();
    t5.defined_type().result(
        Some(ComponentValType::Type(8)),
        Some(ComponentValType::Type(11)),
    ); // 12
    match result_kind {
        ComponentResultKind::ValidVerdictOk | ComponentResultKind::ValidRejectionErr => {
            t5.function()
                .params([("ctx", ComponentValType::Type(2))])
                .result(ComponentValType::Type(12)); // 13
        }
        ComponentResultKind::EmptyResultVoid => {
            t5.function()
                .params([("ctx", ComponentValType::Type(2))])
                .results(Vec::<(&str, ComponentValType)>::new()); // 13 (INVALID empty result!)
        }
        ComponentResultKind::WrongTypeS32 => {
            t5.function()
                .params([("ctx", ComponentValType::Type(2))])
                .result(ComponentValType::Primitive(PrimitiveValType::S32)); // 13 (INVALID s32 result!)
        }
    }
    comp.section(&t5);

    // Lift core func 1 ("contribute") using memory 0, realloc 0, and post_return core func 2 (for valid result).
    let mut canon = wasm_encoder::CanonicalFunctionSection::new();
    let mut opts = vec![
        CanonicalOption::Memory(0),
        CanonicalOption::Realloc(0),
        CanonicalOption::UTF8,
    ];
    if matches!(
        result_kind,
        ComponentResultKind::ValidVerdictOk | ComponentResultKind::ValidRejectionErr
    ) {
        opts.push(CanonicalOption::PostReturn(2));
    }
    canon.lift(1, 13, opts);
    comp.section(&canon);

    let mut cexports = ComponentExportSection::new();
    cexports.export("contribute-posting", ComponentExportKind::Func, 0, None);
    comp.section(&cexports);

    comp.finish()
}

fn sample_hook_context_jcs() -> &'static [u8] {
    br#"{"book_code":"RSBU","doc_jcs":[123,125],"doc_ulid":"01ARZ3NDEKTSV4RRFFQ69G5FAV","economic_date":"2026-04-01","org_ulid":"01ARZ3NDEKTSV4RRFFQ69G5FAW","prefetched_slices_jcs":[123,125]}"#
}

#[test]
fn wit_contract_matches_axioma_hooks_v2_and_has_zero_wasi_imports() {
    assert!(HOOKS_WIT_CONTRACT.contains("package axioma:hooks@2.0.0;"));
    assert!(HOOKS_WIT_CONTRACT.contains("world posting-contributor-sandbox"));
    assert!(HOOKS_WIT_CONTRACT.contains("export contribute-posting:"));
    assert!(!HOOKS_WIT_CONTRACT.contains("import wasi:"));
}

#[test]
fn real_wasi02_component_verdict_and_rejection_execute_cleanly() -> Result<(), String> {
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;

    // Positive Ok(HookVerdict)
    let ok_comp = build_real_wasi02_component(
        ComponentResultKind::ValidVerdictOk,
        PostReturnBehavior::Clean,
        2,
        None,
    );
    let ok_res = sandbox
        .run_hook(
            &ok_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(ok_res.module_kind, "component");
    assert!(ok_res.fuel_consumed > 0);
    let parsed_ok: serde_json::Value =
        serde_json::from_str(&ok_res.result_jcs).map_err(|e| e.to_string())?;
    assert_eq!(parsed_ok["ok"]["legs"][0]["debit_account"], "62.01");
    assert_eq!(parsed_ok["ok"]["legs"][0]["credit_account"], "90.01");
    assert_eq!(parsed_ok["ok"]["legs"][0]["amount_minor"], 12500);
    assert_eq!(parsed_ok["ok"]["legs"][0]["currency"], "RUB");

    // Positive Err(HookRejection)
    let err_comp = build_real_wasi02_component(
        ComponentResultKind::ValidRejectionErr,
        PostReturnBehavior::Clean,
        2,
        None,
    );
    let rej_res = sandbox
        .run_hook(
            &err_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .map_err(|e| e.to_string())?;
    let parsed_rej: serde_json::Value =
        serde_json::from_str(&rej_res.result_jcs).map_err(|e| e.to_string())?;
    assert_eq!(parsed_rej["err"]["code"], "E_TEST");
    assert_eq!(parsed_rej["err"]["field"], "amount");
    assert_eq!(parsed_rej["err"]["message"], "blocked by hook");
    Ok(())
}

#[test]
fn component_with_empty_or_wrong_result_signature_is_rejected_status_50() -> Result<(), String> {
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;

    // Empty result () MUST be rejected (never turned into {"status":"ok"}!)
    let void_comp = build_real_wasi02_component(
        ComponentResultKind::EmptyResultVoid,
        PostReturnBehavior::Clean,
        2,
        None,
    );
    let void_err = sandbox
        .run_hook(
            &void_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .err()
        .ok_or_else(|| "component with empty result MUST be rejected".to_owned())?;
    assert_eq!(
        void_err.ffi_status_code(),
        AIFINA_RS_ERR_WASM_INVALID_MODULE
    );
    assert!(matches!(void_err, WasmHostError::InvalidModule(_)));
    assert!(
        void_err
            .to_string()
            .contains("must return exactly 1 result"),
        "expected result-arity error, got: {void_err}"
    );

    // Arbitrary s32 result MUST be rejected
    let s32_comp = build_real_wasi02_component(
        ComponentResultKind::WrongTypeS32,
        PostReturnBehavior::Clean,
        2,
        None,
    );
    let s32_err = sandbox
        .run_hook(
            &s32_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .err()
        .ok_or_else(|| "component with s32 result MUST be rejected".to_owned())?;
    assert_eq!(s32_err.ffi_status_code(), AIFINA_RS_ERR_WASM_INVALID_MODULE);
    assert!(matches!(s32_err, WasmHostError::InvalidModule(_)));
    assert!(
        s32_err
            .to_string()
            .contains("result<hook-verdict, hook-rejection>"),
        "expected result-type mismatch error, got: {s32_err}"
    );
    Ok(())
}

#[test]
fn component_post_return_trap_and_infinite_loop_fail_hook_instead_of_returning_ok()
-> Result<(), String> {
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;

    // 1. Main call returns valid Ok(HookVerdict) with legs, but post_return executes `unreachable` -> MUST return Trap (54)!
    let trap_comp = build_real_wasi02_component(
        ComponentResultKind::ValidVerdictOk,
        PostReturnBehavior::Trap,
        2,
        None,
    );
    let trap_err = sandbox
        .run_hook(
            &trap_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .err()
        .ok_or_else(|| "trap in post_return MUST fail the hook for command rollback".to_owned())?;
    assert_eq!(trap_err.ffi_status_code(), AIFINA_RS_ERR_WASM_TRAP);
    assert!(matches!(trap_err, WasmHostError::Trap(_)));

    // 2. Infinite loop in post_return MUST still be bounded by watchdog/fuel (status 51 or 52)!
    let hang_comp = build_real_wasi02_component(
        ComponentResultKind::ValidVerdictOk,
        PostReturnBehavior::InfiniteLoop,
        2,
        None,
    );
    let hang_err = sandbox
        .run_hook(
            &hang_comp,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::clamped(MAX_FUEL_CEILING, MAX_MEMORY_MIB_CEILING, 5),
        )
        .err()
        .ok_or_else(|| "infinite loop in post_return MUST be terminated".to_owned())?;
    assert!(
        hang_err.ffi_status_code() == AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT
            || hang_err.ffi_status_code() == AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED,
        "expected fuel/epoch failure in post_return, got {hang_err:?}"
    );
    Ok(())
}

#[test]
fn cumulative_multi_instance_memory_cap_enforces_16mib_across_all_memories() -> Result<(), String> {
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;

    // Positive: 2 core instances, 64 pages (4 MiB) + 64 pages (4 MiB) = 8 MiB <= 16 MiB -> OK,
    // and peak_memory_bytes tracks the SUM (8 MiB), not just single-memory max (4 MiB)!
    let within_cap = build_real_wasi02_component(
        ComponentResultKind::ValidVerdictOk,
        PostReturnBehavior::Clean,
        64,
        Some(64),
    );
    let ok_res = sandbox
        .run_hook(
            &within_cap,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .map_err(|e| e.to_string())?;
    assert!(
        ok_res.peak_memory_bytes >= 8 * 1024 * 1024,
        "expected cumulative peak_memory_bytes >= 8 MiB, got {}",
        ok_res.peak_memory_bytes
    );

    // Negative: 2 core instances, EACH 144 pages (9 MiB < 16 MiB individually), cumulative 18 MiB > 16 MiB -> MUST fail with status 53!
    let exceeds_cap = build_real_wasi02_component(
        ComponentResultKind::ValidVerdictOk,
        PostReturnBehavior::Clean,
        144,
        Some(144),
    );
    let mem_err = sandbox
        .run_hook(
            &exceeds_cap,
            "contribute-posting",
            sample_hook_context_jcs(),
            WasmSandboxLimits::default(),
        )
        .err()
        .ok_or_else(|| {
            "component with 2x9 MiB = 18 MiB cumulative memory MUST fail status 53".to_owned()
        })?;
    assert_eq!(
        mem_err.ffi_status_code(),
        AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED
    );
    assert!(matches!(mem_err, WasmHostError::MemoryLimitExceeded(_)));
    Ok(())
}

#[test]
fn hostile_infinite_loop_aborts_on_fuel_ceiling_within_15ms_with_status_51() -> Result<(), String> {
    let wasm = build_infinite_loop_wasm();
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;

    let started = Instant::now();
    let res = sandbox.run_hook(
        &wasm,
        "contribute_posting",
        br#"{"doc":"INV-1"}"#,
        WasmSandboxLimits::default(),
    );
    let elapsed_ms = started.elapsed().as_millis();

    let err = res
        .err()
        .ok_or_else(|| "infinite loop must fail".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED);
    assert!(matches!(
        err,
        WasmHostError::FuelExhausted {
            max_fuel: MAX_FUEL_CEILING
        }
    ));
    if !cfg!(debug_assertions) {
        assert!(
            elapsed_ms <= 15,
            "infinite loop fuel exhaustion took {elapsed_ms} ms (> 15 ms)"
        );
    }
    Ok(())
}

#[test]
fn hostile_memory_grow_64mib_blocked_immediately_with_status_53() -> Result<(), String> {
    let wasm = build_memory_grow_wasm(1024);
    let err = run_wasm_hook(
        &wasm,
        "grow_64m",
        b"{}",
        MAX_FUEL_CEILING,
        MAX_MEMORY_MIB_CEILING,
        MAX_TIMEOUT_MS_CEILING,
    )
    .err()
    .ok_or_else(|| "memory.grow 64 MiB must be blocked".to_owned())?;

    assert_eq!(
        err.ffi_status_code(),
        AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED
    );
    assert!(matches!(err, WasmHostError::MemoryLimitExceeded(_)));
    Ok(())
}

#[test]
fn hostile_wasi_filesystem_and_sockets_imports_rejected_with_status_50() -> Result<(), String> {
    let fs_wasm = build_forbidden_import_wasm("wasi:filesystem/types", "open-at");
    let fs_err = run_wasm_hook(&fs_wasm, "contribute_posting", b"{}", 0, 0, 0)
        .err()
        .ok_or_else(|| "wasi:filesystem/types import must be rejected".to_owned())?;
    assert_eq!(fs_err.ffi_status_code(), AIFINA_RS_ERR_WASM_INVALID_MODULE);

    let tcp_wasm = build_forbidden_import_wasm("wasi:sockets/tcp", "connect");
    let tcp_err = run_wasm_hook(&tcp_wasm, "contribute_posting", b"{}", 0, 0, 0)
        .err()
        .ok_or_else(|| "wasi:sockets/tcp import must be rejected".to_owned())?;
    assert_eq!(tcp_err.ffi_status_code(), AIFINA_RS_ERR_WASM_INVALID_MODULE);

    let clock_wasm = build_forbidden_import_wasm("wasi:clocks/wall-clock", "now");
    let clock_err = run_wasm_hook(&clock_wasm, "contribute_posting", b"{}", 0, 0, 0)
        .err()
        .ok_or_else(|| "wasi:clocks import must be rejected".to_owned())?;
    assert_eq!(
        clock_err.ffi_status_code(),
        AIFINA_RS_ERR_WASM_INVALID_MODULE
    );
    Ok(())
}

#[test]
fn hostile_unreachable_trap_returns_status_54() -> Result<(), String> {
    let wasm = build_unreachable_trap_wasm();
    let err = run_wasm_hook(&wasm, "trap_now", b"{}", 0, 0, 0)
        .err()
        .ok_or_else(|| "unreachable must produce trap".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_WASM_TRAP);
    Ok(())
}

#[test]
fn mid_execution_kill_switch_interrupts_active_hook_and_isolates_sibling_store()
-> Result<(), String> {
    let sandbox = Arc::new(WasmHookSandbox::new().map_err(|e| e.to_string())?);
    let tight_loop = Arc::new(build_tight_infinite_loop_wasm());
    let finite_work = Arc::new(build_finite_work_wasm(200_000));

    // 1. Mid-execution KillSwitch: trigger AFTER execution has started (not pre-triggered!).
    let ks = KillSwitch::new();
    let ks_killer = ks.clone();
    let sb_killed = Arc::clone(&sandbox);
    let loop_bytes = Arc::clone(&tight_loop);

    let killer_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(2));
        ks_killer.trigger();
    });

    let killed_res = sb_killed.run_hook_with_kill_switch(
        &loop_bytes,
        "contribute_posting",
        b"{}",
        WasmSandboxLimits::clamped(MAX_FUEL_CEILING, MAX_MEMORY_MIB_CEILING, 15),
        Some(&ks),
    );
    killer_handle
        .join()
        .map_err(|_| "killer thread panicked".to_owned())?;

    let err = killed_res
        .err()
        .ok_or_else(|| "mid-execution KillSwitch must interrupt running hook".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT);
    assert_eq!(err.timeout_outcome(), Some("INFRA_RETRYABLE"));
    assert!(
        matches!(
            err,
            WasmHostError::EpochTimeout {
                killed_by_switch: true,
                ..
            }
        ),
        "expected killed_by_switch=true, got {err:?}"
    );

    // 2. Concurrent Store isolation on the EXACT SAME WasmHookSandbox (`Engine`):
    //    Store A times out at 1 ms; Store B runs finite work with timeout 15 ms -> Store B MUST SUCCEED!
    let barrier = Arc::new(Barrier::new(2));
    let sb_a = Arc::clone(&sandbox);
    let sb_b = Arc::clone(&sandbox);
    let bar_a = Arc::clone(&barrier);
    let bar_b = Arc::clone(&barrier);
    let loop_a = Arc::clone(&tight_loop);
    let work_b = Arc::clone(&finite_work);

    let t_a = thread::spawn(move || {
        bar_a.wait();
        sb_a.run_hook(
            &loop_a,
            "contribute_posting",
            b"{}",
            WasmSandboxLimits::clamped(MAX_FUEL_CEILING, MAX_MEMORY_MIB_CEILING, 1),
        )
    });
    let t_b = thread::spawn(move || {
        bar_b.wait();
        // Run several consecutive finite calls while Store A is hitting its 1 ms epoch timeout.
        for _ in 0..3 {
            let out = sb_b.run_hook(
                &work_b,
                "contribute_posting",
                b"{}",
                WasmSandboxLimits::clamped(MAX_FUEL_CEILING, MAX_MEMORY_MIB_CEILING, 15),
            )?;
            if !out.result_jcs.contains("\"return_code\":42") {
                return Err(WasmHostError::Trap("unexpected return_code".to_owned()));
            }
        }
        Ok(())
    });

    let res_a = t_a.join().map_err(|_| "thread A panicked".to_owned())?;
    let res_b = t_b.join().map_err(|_| "thread B panicked".to_owned())?;
    assert_eq!(
        res_a
            .err()
            .ok_or_else(|| "Store A must time out".to_owned())?
            .ffi_status_code(),
        AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT
    );
    assert!(
        res_b.is_ok(),
        "Store B MUST NOT be interrupted by sibling Store A's epoch timeout: {res_b:?}"
    );

    // 3. Global KillSwitch is wired into top-level `run_wasm_hook` (used by FFI/sidecar).
    let gks = global_kill_switch();
    gks.trigger();
    let g_err = run_wasm_hook(
        &build_pure_return_42_wasm(),
        "contribute_posting",
        b"{}",
        0,
        0,
        0,
    )
    .err()
    .ok_or_else(|| "global KillSwitch must interrupt run_wasm_hook".to_owned())?;
    gks.reset();
    assert_eq!(g_err.ffi_status_code(), AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT);
    let after_reset = run_wasm_hook(
        &build_pure_return_42_wasm(),
        "contribute_posting",
        b"{}",
        0,
        0,
        0,
    )
    .map_err(|e| e.to_string())?;
    assert!(after_reset.result_jcs.contains("\"return_code\":42"));
    Ok(())
}

#[test]
fn pure_hooks_execute_deterministically_with_exact_jcs_output() -> Result<(), String> {
    let wasm_i32 = build_pure_return_42_wasm();
    let out1 = run_wasm_hook(&wasm_i32, "contribute_posting", br#"{"a":1}"#, 0, 0, 0)
        .map_err(|e| e.to_string())?;
    let out2 = run_wasm_hook(&wasm_i32, "contribute_posting", br#"{"a":1}"#, 0, 0, 0)
        .map_err(|e| e.to_string())?;
    assert_eq!(out1.result_jcs, out2.result_jcs);
    assert_eq!(out1.fuel_consumed, out2.fuel_consumed);
    assert!(out1.fuel_consumed > 0);
    assert!(out1.result_jcs.contains("\"return_code\":42"));

    let verdict_json = br#"{"legs":[{"amount_minor":12500,"credit_account":"90.01","currency":"RUB","debit_account":"62.01","dimensions_jcs":"{}"}],"warnings":[]}"#;
    let wasm_mem = build_jcs_memory_hook_wasm(verdict_json);
    let mem_out = run_wasm_hook(&wasm_mem, "contribute_posting", br#"{"doc":"1"}"#, 0, 0, 0)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        mem_out.result_jcs.as_bytes(),
        verdict_json,
        "output must be byte-identical canonical JCS"
    );
    Ok(())
}
