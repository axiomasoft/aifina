//! Transaction-bound persistence for the two tax stores.
pub mod dispatch;
pub mod events;
mod filing_batch;
pub mod install;
mod intervals;

/// The execution budget begins on the first interpreter poll, after preparing the environment.
fn live_deadline() -> impl cel::Interrupt {
    let start = std::sync::OnceLock::new();
    move || {
        start.get_or_init(std::time::Instant::now).elapsed()
            >= std::time::Duration::from_micros(100)
    }
}
mod procedure;
pub mod provision;
pub mod records;
pub mod returns;
pub mod storage;
pub mod thresholds;
