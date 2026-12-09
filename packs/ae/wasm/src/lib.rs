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

pub use aifina_pack_common_wasm::{json, math};

mod corporate_tax;
#[cfg(target_arch = "wasm32")]
#[expect(unsafe_code, reason = "wit-bindgen emits the canonical ABI shims")]
mod guest;
mod vat;

pub use corporate_tax::corporate_tax;
pub use vat::{vat_totals, vat201};

#[cfg(test)]
mod tests;
