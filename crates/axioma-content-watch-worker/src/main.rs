//! Isolated content-watch worker binary.
#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    axioma_content_watch_worker::run().await
}
