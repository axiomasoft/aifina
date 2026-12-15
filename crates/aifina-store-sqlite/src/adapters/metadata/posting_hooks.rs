//! Execute installed components on the admitted posting connection for both dialects.
use super::invalid;
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, ExtensionId, ProblemDetails, TenantCtx, WireMoney,
    canonicalize_jcs_string,
};
use aifina_docs::posting_pipeline::{
    PostingHookRegistration as HookReg, PostingPipelineInput as PipeIn,
    SixPhasePostingPipeline as Pipe,
};
use aifina_docs::posting_sandbox::PostingSandbox;
use aifina_docs::transaction::PrimaryTransaction;
use aifina_ledger::domain::journal::{PostingGroup, ReconBridgeCode};
use aifina_studio::hooks::lifecycle_runner::{Hook, HookFailure, ordered_hooks};
use aifina_tax::ports::{DualDbSqlTx, Param, TaxStorePort};
use aifina_wasm_host::{DeploymentProfile, WasmHostRuntime};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

#[path = "posting_journal.rs"]
mod journal;
#[cfg(test)]
mod tests;

static HOST: LazyLock<Result<WasmHostRuntime, String>> = LazyLock::new(|| {
    WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, false).map_err(|e| e.to_string())
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    posting_hook: Option<Installed>,
}
fn default_critical() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Installed {
    priority: i32,
    component_hex: String,
    #[serde(default = "default_critical")]
    accounting_critical: bool,
}

const INSTALLS:&str = " FROM doc_header d JOIN ext_plugin_org o ON o.org_id=d.org_id AND o.enabled
 JOIN ext_plugin p ON p.plugin_key=o.plugin_key AND p.status='ACTIVE' AND NOT p.kill_switch_revoked
 LEFT JOIN core_organization g ON g.id=d.org_id AND (g.tenant_account_id=$3 OR (g.tenant_account_id IS NULL AND substr(g.id,5)=substr($3,5)))
 WHERE d.org_id=$1 AND d.id=$2 AND p.execution_tier='third_party_wasm'";
const LINKS: &str =
    " FROM cst_module_link l WHERE l.org_id=d.org_id AND l.source_id=d.id AND l.is_sandbox=$4";
type Row = BTreeMap<String, String>;
fn field<'a>(row: &'a Row, k: &str) -> Result<&'a str, ProblemDetails> {
    row.get(k).map(String::as_str).ok_or_else(|| invalid(k))
}

fn prefetch_sql(pg: bool) -> String {
    let links = if pg {
        "jsonb_object_agg(l.link_name,jsonb_build_object('targetId',l.target_id,'ext',CAST(l.ext_json AS jsonb)))"
    } else {
        "json_group_object(l.link_name,json_object('targetId',l.target_id,'ext',json(l.ext_json)))"
    };
    format!(
        "SELECT g.id AS owned,p.id,p.manifest,o.config_jcs,g.settings,d.ext,CAST(d.total_minor AS TEXT) AS total,CAST((SELECT {links}{LINKS}) AS TEXT) AS links{INSTALLS}"
    )
}

struct Guest {
    sandbox: PostingSandbox<'static>,
    total: WireMoney,
    accounting_critical: bool,
}

fn prepare(
    rows: Vec<Row>,
    currency: CurrencyCode,
) -> Result<(Vec<Hook>, BTreeMap<ExtensionId, Guest>), ProblemDetails> {
    let mut order = Vec::new();
    let mut guests = BTreeMap::new();
    for row in rows {
        if !row.contains_key("owned") {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "Posting organization outside tenant",
            )
            .with_status(403));
        }
        let manifest: Manifest = serde_json::from_str(field(&row, "manifest")?).map_err(invalid)?;
        let Some(install) = manifest.posting_hook else {
            continue;
        };
        if install.component_hex.len() > aifina_wasm_host::MAX_HOOK_WASM_BYTES * 2 {
            return Err(invalid("Oversized posting component"));
        }
        let bytes = hex::decode(install.component_hex).map_err(invalid)?;
        let extension = ExtensionId::parse(field(&row, "id")?).map_err(invalid)?;
        let value = |k| {
            serde_json::from_str::<Value>(row.get(k).map_or("{}", String::as_str)).map_err(invalid)
        };
        let context = canonicalize_jcs_string(&json!({
            "ext": value("ext")?,
            "links": value("links")?,
            "orgSettings": value("settings")?,
            "extensionSettings": value("config_jcs")?,
            "preEnrich": super::pre_enrich::facts(&extension)
        }))
        .map_err(invalid)?;
        let host = HOST.as_ref().map_err(invalid)?;
        let sandbox = PostingSandbox::prepare_checked(host, &bytes, context)?;
        guests.insert(
            extension.clone(),
            Guest {
                sandbox,
                total: WireMoney::new(field(&row, "total")?.parse().map_err(invalid)?, currency),
                accounting_critical: install.accounting_critical,
            },
        );
        order.push(Hook {
            priority: install.priority,
            extension_id: extension,
        });
    }
    ordered_hooks(&mut order).map_err(HookFailure::problem)?;
    Ok((order, guests))
}

#[cfg(feature = "posting-test-fixtures")]
tokio::task_local! { static TRACE: (bool, std::cell::RefCell<Vec<&'static str>>); }

/// Observe completed savepoint statements. Optionally lose the savepoint
/// immediately before cleanup so the actual database rejects RELEASE.
#[cfg(feature = "posting-test-fixtures")]
pub async fn trace_savepoint<T>(lose: bool, f: impl Future<Output = T>) -> (T, Vec<&'static str>) {
    TRACE
        .scope((lose, Default::default()), async {
            let result = f.await;
            (result, TRACE.with(|t| t.1.take()))
        })
        .await
}

async fn savepoint(
    tx: &mut impl PrimaryTransaction,
    sql: &'static str,
) -> Result<(), ProblemDetails> {
    #[cfg(feature = "posting-test-fixtures")]
    if sql == "RELEASE SAVEPOINT sp_module_hook" && TRACE.try_with(|t| t.0).unwrap_or(false) {
        tx.data().execute(sql, vec![]).await?;
    }
    tx.data().execute(sql, vec![]).await?;
    #[cfg(feature = "posting-test-fixtures")]
    let _ = TRACE.try_with(|t| t.1.borrow_mut().push(sql));
    Ok(())
}

/// Execute both exports under a real savepoint and seal the combined journal before release.
/// The caller has already locked the draft and admitted its period.
#[expect(
    clippy::too_many_arguments,
    reason = "Borrows the admitted transaction and locked document facts from either host"
)]
pub async fn post<T: PrimaryTransaction>(
    tx: &mut T,
    ctx: &TenantCtx,
    sandbox: bool,
    id: &DocumentId,
    date: BusinessDate,
    currency: CurrencyCode,
    base: Option<PostingGroup>,
    key: &str,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    if sandbox {
        return Err(ProblemDetails::from_code(
            "aifina.studio.scope_denied",
            "Document posting requires the live branch",
        )
        .with_status(403));
    }
    let rows = tx
        .data()
        .rows(
            &prefetch_sql(T::POSTGRES),
            vec![
                ctx.org_id.as_str().into(),
                id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                Param::Bool(sandbox),
            ],
        )
        .await?;
    let (order, guests) = prepare(rows, currency)?;
    if order.is_empty() {
        if let Some(group) = base {
            tx.commit_journal(group, key).await?
        }
        return Ok(());
    }
    savepoint(tx, "SAVEPOINT sp_module_hook").await?;
    let result = async {
        let mut regs = Vec::with_capacity(order.len());
        let mut total = None;
        for h in &order {
            let g = guests.get(&h.extension_id).ok_or_else(|| invalid("h"))?;
            total.get_or_insert(g.total);
            regs.push(HookReg {
                hook: h.clone(),
                accounting_critical: g.accounting_critical,
                sandbox: &g.sandbox,
                kill_state: Arc::default(),
            });
        }
        let books: Vec<_> = match &base {
            Some(g) => g.entries.iter().map(|e| e.book_code).collect(),
            None => ReconBridgeCode::Identical.books().to_vec(),
        };
        let max_l = |g: &PostingGroup| g.entries.iter().map(|e| e.lines.len()).max().unwrap_or(0);
        let inp = PipeIn {
            tenant_id: &ctx.tenant_id,
            org_id: &ctx.org_id,
            document_id: id,
            economic_date: date,
            books: &books,
            base_lines: base.as_ref().map_or(0, max_l),
            total: total.ok_or_else(|| invalid("hook"))?,
            now_ms,
        };
        let mut data = tx.data();
        let out = Pipe::execute_hooks(&mut data, T::POSTGRES, &inp, &regs).await?;
        drop(data);
        let group = journal::augment(id, date, currency, base, out.lines, &out.account_versions)?;
        if let Some(group) = group {
            tx.commit_journal(group, key).await?
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        savepoint(tx, "ROLLBACK TO SAVEPOINT sp_module_hook").await?;
    }
    savepoint(tx, "RELEASE SAVEPOINT sp_module_hook").await?;
    result
}
