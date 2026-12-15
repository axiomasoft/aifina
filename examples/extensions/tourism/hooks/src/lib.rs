//! Additive voucher entries. Each document owns one pair of posting lines.
#![no_std]
#![deny(unsafe_code)]
extern crate alloc;
extern crate rlibc;

#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;
#[panic_handler]
fn abort(_: &core::panic::PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

struct Voucher;
#[expect(unsafe_code, reason = "canonical ABI exports for the no_std component")]
mod abi {
    use super::Voucher;
    wit_bindgen::generate!({path:"aifina-docs.wit",world:"doc-posting-hook"});
    export!(Voucher);

    #[unsafe(export_name = "cabi_realloc")]
    extern "C" fn allocate(_: *mut u8, old: usize, align: usize, size: usize) -> *mut u8 {
        if old != 0 || align != 1 {
            core::arch::wasm32::unreachable();
        }
        let mut bytes = alloc::vec::Vec::<u8>::with_capacity(size);
        let ptr = bytes.as_mut_ptr();
        core::mem::forget(bytes);
        ptr
    }
}

#[forbid(unsafe_code)]
mod posting {
    use super::{
        Voucher,
        abi::aifina::docs::types::{Money, PostingLine},
        abi::*,
    };
    impl Guest for Voucher {
        fn before_post(event: DocEvent) -> Result<(), PostingError> {
            if event.total.minor < 0 {
                return Err(PostingError {
                    hint: "Use a correction voucher".into(),
                });
            }
            Ok(())
        }

        fn on_post(event: DocEvent) -> Result<PostingDelta, PostingError> {
            let suffix = event.doc_id.get(5..).ok_or_else(|| PostingError {
                hint: "Invalid document".into(),
            })?;
            let amount = |minor| Money {
                minor,
                currency: event.total.currency.clone(),
            };
            let line = |prefix: &str, account: &str, debit, credit| PostingLine {
                line_id: alloc::format!("jln_{prefix}{suffix}"),
                account_id: account.into(),
                debit: amount(debit),
                credit: amount(credit),
            };
            let total = event.total.minor;
            Ok(PostingDelta {
                lines: alloc::vec![
                    line("0", "acc_01J00000000000000000000001", total, 0),
                    line("1", "acc_01J00000000000000000000002", 0, total)
                ],
            })
        }
    }
}
