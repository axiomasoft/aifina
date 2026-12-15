//! Shared by the verified HTTP and native MCP hosts.
use super::*;
use aifina_app_mcp::{catalog::UiManifestIndex, policy::Taint};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use rmcp::model::RequestStateCodec;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
use tokio_util::sync::CancellationToken;

type Categories = std::collections::BTreeMap<String, Vec<String>>;
#[derive(Default)]
struct ActiveRunRegistry(Mutex<HashMap<String, CancellationToken>>);

pub(crate) struct Runtime {
    categories: OnceLock<Option<Categories>>,
    pub(super) manifest: UiManifestIndex,
    runs: ActiveRunRegistry,
    taint: Mutex<HashMap<String, Taint>>,
    codec: OnceLock<Option<RequestStateCodec>>,
    pub(super) sqlite: OnceLock<Arc<SqliteLifecycleHost>>,
}
impl Default for Runtime {
    fn default() -> Self {
        let manifest = UiManifestIndex::default();
        manifest.0.store(Arc::new(
            [
                ("studio.chief_workbench", "doc.primary.read"),
                ("studio.owner_cockpit", "report.mgmt.read"),
                ("analytics.cfo_whatif", "report.mgmt.read"),
                ("studio.journal", "ledger.entry.read"),
                ("doc.primary.post", "doc.primary.post"),
            ]
            .into_iter()
            .map(|(k, a)| (k.to_owned(), a.to_owned()))
            .collect(),
        ));
        Self {
            manifest,
            categories: OnceLock::new(),
            runs: Default::default(),
            taint: Default::default(),
            codec: OnceLock::new(),
            sqlite: OnceLock::new(),
        }
    }
}
pub(super) fn scope(ctx: &TenantCtx, id: &str) -> Result<String> {
    jcs_sha256_hex(&(
        &ctx.tenant_id,
        &ctx.org_id,
        &ctx.actor_id,
        &ctx.session_id,
        &ctx.active_role_id,
        id,
    ))
    .map_err(invalid)
}
impl Runtime {
    pub(super) fn codec(&self) -> Result<&RequestStateCodec> {
        self.codec
            .get_or_init(|| {
                let mut key = zeroize::Zeroizing::new([0u8; 32]);
                match std::env::var("AIFINA_APP_APPROVAL_KEY_HEX") {
                    Ok(s) => hex::decode_to_slice(s, &mut key[..]).ok()?,
                    Err(std::env::VarError::NotPresent) => getrandom::fill(&mut key[..]).ok()?,
                    Err(_) => return None,
                }
                RequestStateCodec::try_new(key.to_vec()).ok()
            })
            .as_ref()
            .ok_or_else(denied)
    }
    pub(super) fn check_categories(&self, ctx: &TenantCtx, filters: &Value) -> Result<()> {
        // Only the deployment's pack supplies the mapping. Unmapped account selectors fail closed.
        let categories = self.categories.get_or_init(|| {
            let path = std::env::var_os("AIFINA_APP_ACCOUNT_CATEGORIES")?;
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        });
        fn check(v: &Value, categories: Option<&Categories>, role: &str) -> Result<()> {
            match v {
                Value::Array(a) => a.iter().try_for_each(|v| check(v, categories, role)),
                Value::Object(o) => o.iter().try_for_each(|(k, v)| {
                    if matches!(k.as_str(), "account" | "accountCode" | "account_code") {
                        let code = v.as_str().ok_or_else(federation::denied)?;
                        for (category, codes) in categories.ok_or_else(federation::denied)? {
                            if codes.iter().any(|c| {
                                code == c
                                    || code.strip_prefix(c).is_some_and(|s| s.starts_with('.'))
                            }) {
                                policy::guard(category, role)?;
                            }
                        }
                    }
                    check(v, categories, role)
                }),
                _ => Ok(()),
            }
        }
        check(filters, categories.as_ref(), &ctx.active_role_id)
    }
    pub(super) fn taint(&self, ctx: &TenantCtx, external: bool) -> Result<bool> {
        let mut map = self.taint.lock().map_err(|_| denied())?;
        let key = scope(ctx, "")?;
        if external {
            map.entry(key.clone()).or_default().external()
        }
        Ok(map.get(&key).is_some_and(Taint::requires_server_diff))
    }
    pub(super) fn start(&self, ctx: &TenantCtx, id: &str) -> Result<Run<'_>> {
        let key = scope(ctx, id)?;
        let mut runs = self.runs.0.lock().map_err(|_| denied())?;
        if runs.contains_key(&key) {
            return Err(invalid("duplicate active run").with_status(409));
        }
        let token = CancellationToken::new();
        runs.insert(key.clone(), token.clone());
        Ok(Run {
            runtime: self,
            key,
            token,
        })
    }
    fn cancel(&self, ctx: &TenantCtx, id: &str) -> Result<bool> {
        let key = scope(ctx, id)?;
        let runs = self.runs.0.lock().map_err(|_| denied())?;
        if let Some(token) = runs.get(&key) {
            token.cancel();
            return Ok(true);
        }
        Ok(false)
    }
}
pub(super) struct Run<'a> {
    runtime: &'a Runtime,
    key: String,
    pub token: CancellationToken,
}
impl Drop for Run<'_> {
    fn drop(&mut self) {
        if let Ok(mut runs) = self.runtime.runs.0.lock() {
            runs.remove(&self.key);
        }
    }
}
impl crate::authz_runtime::AuthzRuntime {
    /// Bind the native single-writer nonce store to the unlocked host.
    pub fn bind_app_store(&self, db: Arc<SqliteLifecycleHost>) -> Result<()> {
        self.app.sqlite.set(db).map_err(|_| denied())
    }
    /// Run a cancellable read while retaining the registration until completion or drop.
    pub async fn run_cancellable_read<T>(
        &self,
        ctx: &TenantCtx,
        id: &str,
        read: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let run = self.app.start(ctx, id)?;
        tokio::select! {
            biased;
            () = run.token.cancelled() => Err(ProblemDetails::from_code(
                "aifina.ai.run_cancelled", "Run cancelled"
            ).with_status(409)),
            result = read => result
        }
    }
    /// Cancel only the calling session's active read, never interrupt a committing transaction.
    pub fn cancel_ai_run(&self, ctx: &TenantCtx, id: &str) -> Result<bool> {
        self.app.cancel(ctx, id)
    }
}
