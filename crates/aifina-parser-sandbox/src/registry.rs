//! Pluggable `WorkerDispatchRegistry` decoupling domain-specific parsers from the generic
//! `aifina-parser-sandbox` runtime loop.

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::ProblemDetails;
use serde_json::Value;

use crate::worker::WorkerExtension;

/// Single domain parser handler registered under a unique operation `kind` key.
pub trait WorkerHandler: Send + Sync {
    /// Parses `body` according to JSON `params`, returning a JSON-serializable value.
    fn execute(&self, params: &Value, body: &[u8]) -> Result<Value, ProblemDetails>;
}

/// Closure adapter implementing [`WorkerHandler`].
pub struct FnWorkerHandler<F>(pub F);

impl<F> WorkerHandler for FnWorkerHandler<F>
where
    F: Fn(&Value, &[u8]) -> Result<Value, ProblemDetails> + Send + Sync,
{
    fn execute(&self, params: &Value, body: &[u8]) -> Result<Value, ProblemDetails> {
        (self.0)(params, body)
    }
}

/// Deterministic operation dispatch registry plugged into `aifina-parser-worker`.
///
/// Higher-level crates register domain parsers (`bank_statement`, `atcp_archive`, `migration`)
/// at binary composition time so the generic sandbox runtime stays domain-agnostic.
#[derive(Default)]
pub struct WorkerDispatchRegistry {
    handlers: BTreeMap<String, Arc<dyn WorkerHandler>>,
}

impl WorkerDispatchRegistry {
    /// Creates an empty generic worker dispatch registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a handler under `kind`, rejecting empty or duplicate operation keys fail-closed.
    pub fn register(
        &mut self,
        kind: impl Into<String>,
        handler: Arc<dyn WorkerHandler>,
    ) -> Result<(), ProblemDetails> {
        let key = kind.into();
        if key.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.parser.invalid_handler_kind",
                "worker handler kind must be non-empty",
            ));
        }
        if self.handlers.contains_key(&key) {
            return Err(ProblemDetails::from_code(
                "aifina.parser.duplicate_handler_kind",
                format!("worker handler `{key}` is already registered"),
            ));
        }
        self.handlers.insert(key, handler);
        Ok(())
    }

    /// Dispatches `kind` to its registered handler, returning `None` if unregistered.
    #[must_use]
    pub fn dispatch(
        &self,
        kind: &str,
        params: &Value,
        body: &[u8],
    ) -> Option<Result<Value, ProblemDetails>> {
        self.handlers
            .get(kind)
            .map(|handler| handler.execute(params, body))
    }

    /// Lists all registered handler keys in deterministic sorted order.
    #[must_use]
    pub fn registered_kinds(&self) -> Vec<&str> {
        self.handlers.keys().map(String::as_str).collect()
    }
}

impl WorkerExtension for WorkerDispatchRegistry {
    fn handle(
        &self,
        kind: &str,
        params: &Value,
        body: &[u8],
    ) -> Option<Result<Value, ProblemDetails>> {
        self.dispatch(kind, params, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_dispatch_registry_routes_and_rejects_duplicates()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut reg = WorkerDispatchRegistry::new();
        reg.register(
            "custom.echo",
            Arc::new(FnWorkerHandler(|params: &Value, body: &[u8]| {
                Ok(serde_json::json!({
                    "len": body.len(),
                    "tag": params.get("tag").and_then(Value::as_str).unwrap_or(""),
                }))
            })),
        )?;
        assert_eq!(reg.registered_kinds(), vec!["custom.echo"]);

        let dup = reg.register(
            "custom.echo",
            Arc::new(FnWorkerHandler(|_: &Value, _: &[u8]| Ok(Value::Null))),
        );
        assert!(dup.is_err());

        let out = reg
            .handle("custom.echo", &serde_json::json!({"tag": "v1"}), b"abc")
            .ok_or("handler missing")??;
        assert_eq!(out, serde_json::json!({"len": 3, "tag": "v1"}));
        assert!(reg.handle("unknown.op", &Value::Null, b"").is_none());
        Ok(())
    }
}
