//! Optional tenant-configured Apps 2B prevalidation before acquiring the writer.
use super::invalid;
use aifina_core::{
    DocumentId, ExtensionId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict,
};
use aifina_studio::hooks::savepoint_hook_dispatcher::{CircuitBreaker, CircuitState};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::OnceCell,
    collections::BTreeMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

tokio::task_local! {static FACTS: OnceCell<BTreeMap<String,Value>>;}
/// Isolate enrichment by command, including nested dispatch and cancellation.
pub async fn scoped<T>(f: impl Future<Output = T>) -> T {
    FACTS.scope(OnceCell::new(), f).await
}
pub(super) fn facts(extension: &ExtensionId) -> Option<Value> {
    FACTS
        .try_with(|v| v.get()?.get(extension.as_str()).cloned())
        .ok()
        .flatten()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct App {
    tenant_id: String,
    org_id: String,
    extension_id: ExtensionId,
    url: String,
}
type Circuits = BTreeMap<(String, String, ExtensionId), Arc<tokio::sync::Mutex<CircuitBreaker>>>;
static CIRCUITS: LazyLock<Mutex<Circuits>> = LazyLock::new(Default::default);
fn retry(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("INFRA_RETRYABLE", detail.to_string())
        .with_status(503)
        .with_retryable(true)
}

impl App {
    async fn call(
        &self,
        ctx: &TenantCtx,
        id: &DocumentId,
        key: &str,
    ) -> Result<Value, ProblemDetails> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(retry)?;
        let body =
            canonicalize_jcs_bytes(&json!({"docId":id,"orgId":ctx.org_id})).map_err(invalid)?;
        let mut response = client
            .post(&self.url)
            .header("Idempotency-Key", key)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(retry)?
            .error_for_status()
            .map_err(retry)?;
        if !response.status().is_success() {
            return Err(retry("Unexpected enrichment status"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(retry)? {
            if bytes.len() + chunk.len() > 65536 {
                return Err(invalid("Oversized enrichment response"));
            }
            bytes.extend_from_slice(&chunk);
        }
        scan_json_strict(&bytes).map_err(invalid)?;
        serde_json::from_slice(&bytes).map_err(invalid)
    }
}

/// Endpoints come only from the operator's tenant-scoped registry. Each receives the
/// idempotency key and document identity. Only its bounded response reaches the guest.
pub async fn prepare(
    ctx: &TenantCtx,
    standalone: bool,
    command: &str,
    key: &str,
    body: &Value,
) -> Result<(), ProblemDetails> {
    if !matches!(
        command,
        "docs.post_primary"
            | "doc.register.post"
            | "doc.primary.post"
            | "doc.primary.post_incoming"
            | "doc.primary.post_outgoing"
    ) {
        return Ok(());
    }
    let config = match std::env::var("AIFINA_STUDIO_PRE_ENRICH_APPS") {
        Ok(s) => s,
        Err(std::env::VarError::NotPresent) => return Ok(()),
        Err(e) => return Err(invalid(e)),
    };
    let ability = aifina_ledger::adapters::ability(command)
        .or_else(|| aifina_docs::storage::command_ability(command));
    aifina_tax::adapters::dispatch::authorize(ctx, ability, standalone)?;
    let id = DocumentId::parse(
        body["docId"]
            .as_str()
            .ok_or_else(|| invalid("Missing docId"))?,
    )
    .map_err(invalid)?;
    let mut facts = BTreeMap::new();
    for app in serde_json::from_str::<Vec<App>>(&config).map_err(invalid)? {
        if app.tenant_id != ctx.tenant_id.as_str() || app.org_id != ctx.org_id.as_str() {
            continue;
        }
        let circuit = CIRCUITS
            .lock()
            .map_err(retry)?
            .entry((
                app.tenant_id.clone(),
                app.org_id.clone(),
                app.extension_id.clone(),
            ))
            .or_default()
            .clone();
        let mut breaker = circuit.lock().await;
        if breaker.state(Instant::now()) == CircuitState::Open {
            return Err(retry("App enrichment circuit open"));
        }
        let result = app.call(ctx, &id, key).await;
        breaker.observe(Instant::now(), result.is_err());
        facts.insert(app.extension_id.to_string(), result?);
    }
    FACTS
        .try_with(|v| v.set(facts))
        .map_err(invalid)?
        .map_err(|_| invalid("Duplicate enrichment"))
}
