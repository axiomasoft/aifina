pub struct WasmLimits {
    pub max_fuel: u64,
}

pub fn bad_wasm_quota() -> WasmLimits {
    WasmLimits {
        max_fuel: 99_000_000,
    }
}
