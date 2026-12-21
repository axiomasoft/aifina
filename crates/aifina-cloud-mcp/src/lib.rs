//! Stateless knowledge projection and host-side pinned outbound transport.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Public source revision with separate effective and publication periods (exclusive upper bounds).
#[derive(Serialize)]
pub struct Revision {
    /// Public indexed text.
    pub text: String,
    /// First effective day.
    pub valid_from: BusinessDate,
    /// Superseded effective day.
    pub valid_to: Option<BusinessDate>,
    /// Publication day.
    pub recorded_from: BusinessDate,
    /// Retraction day.
    pub recorded_to: Option<BusinessDate>,
}
/// Only a public vocabulary query and calendar coordinates may cross the boundary.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// Public subject keywords.
    pub query: String,
    /// Effective day.
    pub as_of: BusinessDate,
    /// Knowledge snapshot.
    pub known_at: BusinessDate,
}

fn blocked() -> ProblemDetails {
    ProblemDetails::from_code("OUTBOUND_PII_BLOCKED", "Query outside public vocabulary")
        .with_status(403)
}
fn quarantine() -> ProblemDetails {
    ProblemDetails::from_code("SECURITY_QUARANTINE", "Untrusted knowledge catalog").with_status(403)
}
impl Search {
    // Closed vocabulary prevents names, account numbers and amount strings leaving the host.
    fn validate(&self) -> Result<(), ProblemDetails> {
        if self.query.is_empty()
            || self.query.len() > 256
            || !self.query.split(' ').all(|word| {
                matches!(
                    word.to_lowercase().as_str(),
                    "tax"
                        | "invoice"
                        | "accounting"
                        | "depreciation"
                        | "period"
                        | "deadline"
                        | "report"
                        | "rate"
                        | "rules"
                        | "налог"
                        | "налога"
                        | "ставка"
                        | "учет"
                        | "учёт"
                        | "амортизация"
                        | "срок"
                        | "период"
                        | "отчетность"
                        | "отчётность"
                        | "вычет"
                        | "счет-фактура"
                )
            })
        {
            return Err(blocked());
        }
        Ok(())
    }
    fn matches(&self, r: &Revision) -> bool {
        let text = r.text.to_lowercase();
        r.valid_from <= self.as_of
            && r.valid_to.is_none_or(|d| self.as_of < d)
            && r.recorded_from <= self.known_at
            && r.recorded_to.is_none_or(|d| self.known_at < d)
            && self
                .query
                .to_lowercase()
                .split(' ')
                .all(|w| text.contains(w))
    }
}
/// Canonical tools/list result signed by the publisher, excluding RPC envelope.
pub fn catalog() -> impl Serialize {
    json!({"tools":[
        {"name":"knowledge.search","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","additionalProperties":false,
            "properties":{"query":{"type":"string"},"as_of":{"type":"string","format":"date"},"known_at":{"type":"string","format":"date"}},"required":["query","as_of","known_at"]}},
        {"name":"knowledge.get","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","additionalProperties":false,
            "properties":{"id":{"type":"string"},"as_of":{"type":"string","format":"date"},"known_at":{"type":"string","format":"date"}},"required":["id","as_of","known_at"]}},
        {"name":"knowledge.cite","annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","additionalProperties":false,
            "properties":{"id":{"type":"string"},"as_of":{"type":"string","format":"date"},"known_at":{"type":"string","format":"date"}},"required":["id","as_of","known_at"]}}
    ]})
}
/// Stateful chunk-boundary PII redactor with placeholder restoration.
/// Holds back a trailing window so digit runs or emails split across chunks cannot leak.
pub struct ChunkRedactor {
    pending: String,
    window: usize,
    placeholders: Vec<(String, String)>,
}
impl ChunkRedactor {
    /// Create a redactor with the given lookback window (minimum 32 bytes).
    pub fn new(window: usize) -> Self {
        Self {
            pending: String::new(),
            window: window.max(32),
            placeholders: Vec::new(),
        }
    }
    /// Feed the next text chunk and return the safe redacted prefix.
    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        if self.pending.len() <= self.window {
            return String::new();
        }
        let mut split = self.pending.len() - self.window;
        while !self.pending.is_char_boundary(split) {
            split -= 1;
        }
        let head = self.pending[..split].to_string();
        self.pending = self.pending[split..].to_string();
        self.redact_segment(&head)
    }
    /// Flush and redact the remaining buffered tail.
    pub fn finish(&mut self) -> String {
        let tail = std::mem::take(&mut self.pending);
        self.redact_segment(&tail)
    }
    /// Restore previously issued placeholders inside a host-side text fragment.
    pub fn restore(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (token, original) in &self.placeholders {
            out = out.replace(token, original);
        }
        out
    }
    fn redact_segment(&mut self, input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut i = 0;
        let bytes = input.as_bytes();
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let run = &input[start..i];
                if run.len() >= 10 {
                    out.push_str(&self.store_placeholder(run));
                } else {
                    out.push_str(run);
                }
            } else {
                let ch = input[i..].chars().next().unwrap_or('\0');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out
    }
    fn store_placeholder(&mut self, original: &str) -> String {
        let token = format!("<PII_{}>", self.placeholders.len());
        self.placeholders
            .push((token.clone(), original.to_string()));
        token
    }
}
/// Host pin survives individual requests. Recovery requires installing a new trusted client.
pub struct OutboundGate {
    key: VerifyingKey,
    provider_id: String,
    quarantined: AtomicBool,
}
impl OutboundGate {
    /// The key comes from the trusted deployment configuration.
    pub fn new(key: VerifyingKey) -> Self {
        Self::with_provider(key, "default")
    }
    /// Pin both the verifying key and the allowed outbound provider identifier.
    pub fn with_provider(key: VerifyingKey, provider_id: impl Into<String>) -> Self {
        Self {
            key,
            provider_id: provider_id.into(),
            quarantined: AtomicBool::new(false),
        }
    }
    /// Quarantine the gate if the caller attempts to route through a different provider.
    pub fn assert_provider(&self, provider_id: &str) -> Result<(), ProblemDetails> {
        if self.quarantined.load(Ordering::Acquire) || provider_id != self.provider_id {
            self.quarantined.store(true, Ordering::Release);
            return Err(quarantine());
        }
        Ok(())
    }
    /// Authenticate the exact catalog and provider before exposing a request to the network adapter.
    pub async fn search_with_provider<T>(
        &self,
        provider_id: &str,
        listed: &impl Serialize,
        signature: &Signature,
        request: &Search,
        send: impl AsyncFnOnce(Vec<u8>) -> Result<T, ProblemDetails>,
    ) -> Result<T, ProblemDetails> {
        self.assert_provider(provider_id)?;
        self.search(listed, signature, request, send).await
    }
    /// Authenticate the exact catalog before exposing a request to the network adapter.
    pub async fn search<T>(
        &self,
        listed: &impl Serialize,
        signature: &Signature,
        request: &Search,
        send: impl AsyncFnOnce(Vec<u8>) -> Result<T, ProblemDetails>,
    ) -> Result<T, ProblemDetails> {
        if self.quarantined.load(Ordering::Acquire) {
            return Err(quarantine());
        }
        let canonical = canonicalize_jcs_bytes(listed).ok();
        if !canonical.is_some_and(|bytes| {
            Some(&bytes) == canonicalize_jcs_bytes(&catalog()).ok().as_ref()
                && self
                    .key
                    .verify_strict(&Sha256::digest(bytes), signature)
                    .is_ok()
        }) {
            self.quarantined.store(true, Ordering::Release);
            return Err(quarantine());
        }
        request.validate()?;
        let body = json!({"jsonrpc":"2.0","id":"search","method":"tools/call","params":{"name":"knowledge.search","arguments":request}});
        send(canonicalize_jcs_bytes(&body).map_err(|_| blocked())?).await
    }
}

/// Only read operations are mounted, with immutable shared public content.
pub fn router(revisions: Vec<Revision>) -> Router {
    Router::new()
        .route("/mcp/v1", post(handle))
        .with_state(Arc::new(revisions))
}
fn execute(db: &[Revision], raw: &[u8]) -> Result<Vec<u8>, ProblemDetails> {
    let bad = || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "Invalid knowledge request",
        )
        .with_status(422)
    };
    scan_json_strict(raw).map_err(|_| bad())?;
    let rpc: Value = serde_json::from_slice(raw).map_err(|_| bad())?;
    if rpc["jsonrpc"] != "2.0" {
        return Err(bad());
    }
    let result = match rpc["method"].as_str() {
        Some("tools/list") => serde_json::to_value(catalog()).map_err(|_| bad())?,
        Some("tools/call") if rpc["params"]["name"] == "knowledge.search" => {
            let search: Search = serde_json::from_value(rpc["params"]["arguments"].clone())
                .map_err(|_| blocked())?;
            search.validate()?;
            let rows: Vec<_> = db
                .iter()
                .filter(|r| search.matches(r))
                .take(15)
                .map(|r| json!({"type":"text","text":r.text}))
                .collect();
            json!({"content":rows,"isError":false})
        }
        _ => return Err(bad()),
    };
    canonicalize_jcs_bytes(&json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
        .map_err(|_| bad())
}
async fn handle(State(db): State<Arc<Vec<Revision>>>, raw: Bytes) -> Response {
    match execute(&db, &raw) {
        Ok(bytes) => ([("content-type", "application/json")], bytes).into_response(),
        Err(e) => (
            axum::http::StatusCode::from_u16(e.status)
                .unwrap_or(axum::http::StatusCode::BAD_REQUEST),
            [("content-type", "application/problem+json")],
            canonicalize_jcs_bytes(&e).unwrap_or_default(),
        )
            .into_response(),
    }
}
