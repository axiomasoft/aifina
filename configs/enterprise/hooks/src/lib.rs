//! Invoice validation only. The base document owns all journal lines.
#![deny(unsafe_code)]
#![cfg(target_arch = "wasm32")]
#![no_std]

extern crate alloc;
extern crate rlibc;

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;

#[panic_handler]
fn abort(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

#[expect(unsafe_code, reason = "wit-bindgen generates canonical ABI exports")]
mod abi {
    use super::Invoice;
    wit_bindgen::generate!({
        path: "../../../contracts/wit/aifina-docs.wit",
        inline: "package enterprise:invoice; world linked-invoice { include aifina:docs/doc-posting-hook@1.0.0; import aifina:docs/context@1.0.0; }",
        world: "linked-invoice",
        generate_all
    });

    export!(Invoice);

    // WASI p2 normally gets this export from std. In this world only fresh
    // UTF-8 strings are lowered into guest memory (alignment one).
    #[unsafe(export_name = "cabi_realloc")]
    extern "C" fn allocate_string(_: *mut u8, old: usize, align: usize, size: usize) -> *mut u8 {
        if old != 0 || align != 1 {
            core::arch::wasm32::unreachable();
        }
        let mut bytes = alloc::vec::Vec::<u8>::with_capacity(size);
        let ptr = bytes.as_mut_ptr();
        core::mem::forget(bytes);
        ptr
    }
}

struct Invoice;
#[forbid(unsafe_code)]
mod validation {
    use super::{Invoice, abi::*};
    use aifina_pack_common_wasm::json::{JVal, parse_json};
    fn linked() -> Result<bool, PostingError> {
        let invalid = || PostingError {
            hint: "Invalid posting context".into(),
        };
        let JVal::Object(data) =
            parse_json(&aifina::docs::context::snapshot()).map_err(|_| invalid())?
        else {
            return Err(invalid());
        };
        Ok(
            matches!(data.get("links"), Some(JVal::Object(links)) if links.contains_key("ent_project")),
        )
    }

    impl Guest for Invoice {
        fn before_post(event: DocEvent) -> Result<(), PostingError> {
            if event.total.minor < 0 && linked()? {
                return Err(PostingError {
                    hint: "Use a credit document for a negative invoice".into(),
                });
            }
            Ok(())
        }

        fn on_post(event: DocEvent) -> Result<PostingDelta, PostingError> {
            Self::before_post(event)?;
            Ok(PostingDelta {
                lines: alloc::vec::Vec::new(),
            })
        }
    }
}
