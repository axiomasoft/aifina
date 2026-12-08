//! Linux publisher CLI for the configured official feeds.
#![forbid(unsafe_code)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    aifina_law_watch_worker::run().await
}
