//! Optional local model adapter. Inference finishes before the writer transaction begins.
use crate::adapters::sql::statement_rows::invalid;
use crate::categorizer::tainted_ai::TaintedAiCategorizer;
use aifina_core::canonicalize_jcs_bytes;
use aifina_core::{PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::{QueryRequest, SemanticQuery};
use std::{future::Future, net::SocketAddr, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Restricted, scrubbed request for an authorized draft classifier.
pub const PREVIEW: &str = "bank.transactions.draft_prompt";

tokio::task_local! { static PREDICTION:Prediction; }

/// Binds a closed-schema reply to its exact frozen request during command dispatch.
pub struct Prediction {
    binding: String,
    input: Vec<u8>,
    reply: Vec<u8>,
}

impl Prediction {
    /// Ask the installed model for a suggestion. An unavailable model abstains.
    pub async fn request(
        query: &dyn SemanticQuery,
        ctx: &TenantCtx,
        tx: &PaymentId,
    ) -> Option<Self> {
        let address: SocketAddr = std::env::var("AIFINA_BANK_MODEL_ADDR").ok()?.parse().ok()?;
        if !address.ip().is_loopback() {
            return None;
        }
        let page = query
            .execute(
                ctx,
                QueryRequest {
                    view_key: PREVIEW.into(),
                    filters: serde_json::json!({"txId":tx}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await
            .ok()?;
        // Only the frozen prompt crosses the socket. Identity and source stay in-process.
        let binding = page.data.get("binding")?.as_str()?.to_owned();
        let input = canonicalize_jcs_bytes(page.data.get("prompt")?).ok()?;
        let reply = tokio::time::timeout(Duration::from_secs(1), exchange(address, &input))
            .await
            .ok()?
            .ok()?;
        (reply.len() <= 4096).then_some(Self {
            binding,
            input,
            reply,
        })
    }
    /// Run the admitted command with this request-bound suggestion.
    pub async fn run<F: Future>(self, command: F) -> F::Output {
        PREDICTION.scope(self, command).await
    }
}
async fn exchange(address: SocketAddr, request: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut socket = tokio::net::TcpStream::connect(address).await?;
    socket.write_all(request).await?;
    socket.shutdown().await?;
    let mut reply = Vec::new();
    socket.take(4097).read_to_end(&mut reply).await?;
    Ok(reply)
}

/// Accept a reply only for the same transaction binding and canonical request.
pub fn accepted(
    binding: &str,
    prompt: &TaintedAiCategorizer<'_>,
) -> Result<Option<String>, ProblemDetails> {
    let current = prompt.request_jcs().map_err(invalid)?;
    Ok(PREDICTION
        .try_with(|p| {
            if binding == p.binding && current == p.input {
                prompt.accept(&p.reply).map(|d| d.account_code)
            } else {
                None
            }
        })
        .ok()
        .flatten())
}
