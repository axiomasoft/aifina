#![no_std]
extern crate alloc;
use alloc::vec::Vec;
#[global_allocator]
static ALLOC: dlmalloc::GlobalDlmalloc = dlmalloc::GlobalDlmalloc;
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}
wit_bindgen::generate!({ path: "../../../../contracts/wit/aifina-docs.wit", world: "doc-posting-hook" });
struct Hook;
impl Guest for Hook {
    fn before_post(event: DocEvent) -> Result<(), PostingError> {
        if event.total.minor == 9_007_199_254_740_993 && event.total.currency == "USD" {
            Ok(())
        } else {
            Err(PostingError { hint: event.doc_id })
        }
    }
    fn on_post(event: DocEvent) -> Result<PostingDelta, PostingError> {
        Self::before_post(event)?;
        Ok(PostingDelta { lines: Vec::new() })
    }
}
export!(Hook);
