//! UAE period procedures for the country-tax-pack WIT world.
#![cfg_attr(not(target_arch = "wasm32"), forbid(unsafe_code))]
#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;
#[cfg(target_arch = "wasm32")]
extern crate rlibc;

#[cfg(target_arch = "wasm32")]
#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;
#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn abort(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

// Share the existing freestanding integer and wire primitives without linking
// the other country's component exports or its allocator into this guest.
#[path = "../../../ru/wasm/src/json.rs"]
pub mod json;
#[path = "../../../ru/wasm/src/math.rs"]
pub mod math;

mod corporate_tax;
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "wit-bindgen emits the canonical ABI shims")]
mod guest;
mod vat;

pub use corporate_tax::corporate_tax;
pub use vat::{vat_totals, vat201};

#[cfg(test)]
mod tests;
