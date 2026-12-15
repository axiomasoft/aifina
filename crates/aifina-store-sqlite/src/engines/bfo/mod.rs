//! Financial statements adapter over `aifina_analytics::statements` with runtime pack assets.

pub use aifina_analytics::statements::{
    GENERATE, Generate, Prepared, SEAL, Selection, ability, digest, invalid, projection,
    with_artifacts, with_local_artifacts,
};
/// Unpaginated RU statutory BFO source projection.
pub const VIEW: &str = "ru.bfo.annual_source";
use aifina_analytics::statements::{StatementRenderer, StatementSpec};
use aifina_core::{CurrencyCode, ProblemDetails, TaxId, TenantCtx};
use aifina_ports::{FileCustodyPort, QueryPage, SemanticQuery};
use aifina_tax::ports::TaxStorePort;
use projection::{Lines, Source};
use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::engines::bfo_0710099_v511::{XSD_SHA, build};
use crate::engines::load_pack_asset;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    accounts: BTreeMap<String, String>,
    receipts: BTreeMap<String, String>,
    payments: BTreeMap<String, String>,
    expanded: BTreeMap<String, String>,
    controls: Vec<String>,
}

static MAPPING: LazyLock<Result<Mapping, ProblemDetails>> = LazyLock::new(|| {
    let parse = |path| {
        let bytes = load_pack_asset(path)?;
        aifina_core::scan_json_strict(&bytes).map_err(invalid)?;
        Ok::<_, ProblemDetails>(bytes)
    };
    let mut m: Mapping =
        serde_json::from_slice(&parse("forms/fns/0710099_511/profile.json")?).map_err(invalid)?;
    let rules: Vec<String> =
        serde_json::from_slice(&parse("forms/fns/0710099_511/ks_girbo_511.json")?)
            .map_err(invalid)?;
    if rules.is_empty() || m.controls.is_empty() {
        return Err(invalid("missing annual controls"));
    }
    for rule in rules {
        m.controls.push(m.expanded.remove(&rule).unwrap_or(rule));
    }
    if !m.expanded.is_empty() {
        return Err(invalid("incompatible control set"));
    }
    Ok(m)
});

fn lookup(map: &BTreeMap<String, String>, mut code: &str) -> Option<String> {
    loop {
        if let Some(line) = map.get(code) {
            return Some(line.clone());
        }
        code = code.rsplit_once('.')?.0;
    }
}

fn mapped_line(account: &str) -> Option<String> {
    lookup(&MAPPING.as_ref().ok()?.accounts, account)
}
fn cash_flow(account: &str, incoming: bool) -> Option<String> {
    let m = MAPPING.as_ref().ok()?;
    lookup(if incoming { &m.receipts } else { &m.payments }, account)
}

fn ru_spec() -> Result<StatementSpec<'static>, ProblemDetails> {
    Ok(StatementSpec {
        view_key: VIEW,
        book_code: "RSBU",
        form_code: "0710099",
        iso_code: "RU",
        currency: CurrencyCode::RUB,
        controls: MAPPING.as_ref().map_err(Clone::clone)?.controls.clone(),
        cash_flows: &cash_flow,
        map_account: &mapped_line,
        cash_line: "1250",
        capital_line: "1310",
        plug_line: "1230",
    })
}

struct RuRenderer;

impl StatementRenderer for RuRenderer {
    fn xsd_sha(&self) -> &str {
        XSD_SHA
    }

    fn build_xml(
        &self,
        req: &Generate,
        source: &Source,
        lines: &Lines,
        file_name: &str,
        notes_name: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        build(req, source, lines, file_name, notes_name)
    }

    fn render_pdf(
        &self,
        snapshot_id: &str,
        xml_sha: &str,
        inputs_jcs: Vec<u8>,
    ) -> Result<Vec<u8>, ProblemDetails> {
        aifina_render::bfo_fsbu4_print_pdf417::render(snapshot_id, xml_sha, inputs_jcs)
            .map_err(invalid)
    }
}

/// Load one complete annual source under the same authorization on both stores.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    aifina_analytics::statements::query(db, ctx, raw, &ru_spec()?).await
}

/// Build the transaction input from verified semantic facts and custody receipts.
pub async fn prepare(
    read: &dyn SemanticQuery,
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    body: &str,
) -> Result<Prepared, ProblemDetails> {
    aifina_analytics::statements::prepare(read, port, ctx, body, &ru_spec()?, &RuRenderer).await
}

/// Commit prepared artifacts only if the authoritative facts still match the semantic read.
pub async fn persist(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    body: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    aifina_analytics::statements::persist(db, ctx, body, now, &ru_spec()?, XSD_SHA).await
}

/// Produce the twelve ledger transitions for an authenticated human recording owners' approval.
pub async fn seal_commands(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<(TaxId, Vec<String>), ProblemDetails> {
    aifina_analytics::statements::seal_commands(db, ctx, raw, &ru_spec()?, XSD_SHA).await
}
