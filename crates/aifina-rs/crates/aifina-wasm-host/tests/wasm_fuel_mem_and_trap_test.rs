//! Hostile sandbox & determinism tests for `aifina-wasm-host` (P1.4 §4.1, Scenario F11).

use std::time::Instant;

use aifina_wasm_host::{
    AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT, AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED,
    AIFINA_RS_ERR_WASM_INVALID_MODULE, AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED,
    AIFINA_RS_ERR_WASM_TRAP, HOOKS_WIT_CONTRACT, KillSwitch, MAX_FUEL_CEILING,
    MAX_MEMORY_MIB_CEILING, MAX_TIMEOUT_MS_CEILING, WasmHookSandbox, WasmHostError,
    WasmSandboxLimits, run_wasm_hook,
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
    // Type section: 1 type `() -> ()`
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    // Function section: 1 func -> type 0
    push_section(&mut wasm, 3, &[1, 0]);
    // Export section: export "contribute_posting" as func 0
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00); // func
    exp.push(0x00); // index 0
    push_section(&mut wasm, 7, &exp);
    // Code section: 1 body: 0 locals, loop(void), 16x nop (0x01), br 0, end, end
    let mut body = vec![0x00, 0x03, 0x40];
    body.extend(std::iter::repeat_n(0x01u8, 16));
    body.extend_from_slice(&[0x0c, 0x00, 0x0b, 0x0b]);
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds `(module (memory 1) (func (export "grow_64m") (drop (memory.grow (i32.const 1024)))))`.
fn build_memory_grow_wasm(grow_pages: i32) -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    // Type section: `() -> ()`
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    // Function section: 1 func -> type 0
    push_section(&mut wasm, 3, &[1, 0]);
    // Memory section: 1 memory, min=1 page (64 KiB), no max
    push_section(&mut wasm, 5, &[1, 0x00, 1]);
    // Export section: export "grow_64m" as func 0
    let mut exp = vec![1];
    push_name(&mut exp, "grow_64m");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    // Code section: 0 locals, i32.const grow_pages, memory.grow 0, drop, end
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
    // Type section: `() -> ()`
    push_section(&mut wasm, 1, &[1, 0x60, 0, 0]);
    // Import section: 1 func import
    let mut imp = vec![1];
    push_name(&mut imp, import_module);
    push_name(&mut imp, import_name);
    imp.push(0x00); // func kind
    imp.push(0x00); // type 0
    push_section(&mut wasm, 2, &imp);
    // Function section: 1 local func (index 1) -> type 0
    push_section(&mut wasm, 3, &[1, 0]);
    // Export section: export "contribute_posting" as func 1
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x01);
    push_section(&mut wasm, 7, &exp);
    // Code section: call 0, end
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
    let body = [0x00, 0x00, 0x0b]; // 0 locals, unreachable, end
    let mut code = vec![1];
    push_u32_leb(&mut code, u32::try_from(body.len()).unwrap_or(0));
    code.extend_from_slice(&body);
    push_section(&mut wasm, 10, &code);
    wasm
}

/// Builds a pure deterministic WASM module `(func (export "contribute_posting") (result i32) i32.const 42)`.
fn build_pure_return_42_wasm() -> Vec<u8> {
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut wasm, 1, &[1, 0x60, 0, 1, 0x7f]); // () -> i32
    push_section(&mut wasm, 3, &[1, 0]);
    let mut exp = vec![1];
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00);
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    let body = [0x00, 0x41, 42, 0x0b]; // 0 locals, i32.const 42, end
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
    // Type section: (i32, i32) -> i64
    push_section(&mut wasm, 1, &[1, 0x60, 2, 0x7f, 0x7f, 1, 0x7e]);
    // Function section
    push_section(&mut wasm, 3, &[1, 0]);
    // Memory section: 1 page (64 KiB)
    push_section(&mut wasm, 5, &[1, 0x00, 1]);
    // Export section: "memory" + "contribute_posting"
    let mut exp = vec![2];
    push_name(&mut exp, "memory");
    exp.push(0x02); // memory
    exp.push(0x00);
    push_name(&mut exp, "contribute_posting");
    exp.push(0x00); // func
    exp.push(0x00);
    push_section(&mut wasm, 7, &exp);
    // Code section: i64.const packed, end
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
    // Data section: active segment at offset 1024
    let mut data = vec![1, 0x00, 0x41];
    push_i32_leb(&mut data, i32::try_from(offset).unwrap_or(1024));
    data.push(0x0b);
    push_u32_leb(&mut data, len);
    data.extend_from_slice(json_payload);
    push_section(&mut wasm, 11, &data);
    wasm
}

#[test]
fn wit_contract_matches_axioma_hooks_v2_and_has_zero_wasi_imports() {
    assert!(HOOKS_WIT_CONTRACT.contains("package axioma:hooks@2.0.0;"));
    assert!(HOOKS_WIT_CONTRACT.contains("world posting-contributor-sandbox"));
    assert!(HOOKS_WIT_CONTRACT.contains("export contribute-posting:"));
    assert!(!HOOKS_WIT_CONTRACT.contains("import wasi:"));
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
    // 1024 pages * 64 KiB = 64 MiB (> 16 MiB hard cap)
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
fn kill_switch_interrupts_execution_with_status_52_infra_retryable() -> Result<(), String> {
    let wasm = build_infinite_loop_wasm();
    let sandbox = WasmHookSandbox::new().map_err(|e| e.to_string())?;
    let ks = KillSwitch::new();
    ks.trigger();

    let err = sandbox
        .run_hook_with_kill_switch(
            &wasm,
            "contribute_posting",
            b"{}",
            WasmSandboxLimits::default(),
            Some(&ks),
        )
        .err()
        .ok_or_else(|| "pre-triggered KillSwitch must return epoch timeout".to_owned())?;
    assert_eq!(err.ffi_status_code(), AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT);
    assert_eq!(err.timeout_outcome(), Some("INFRA_RETRYABLE"));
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
