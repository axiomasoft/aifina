//! Request-bound restaurant commands shared by the standalone and routed writers.
mod apply;
mod evidence;
mod journal;
use super::{metadata::Repository, sibling::SeamCommandSpec};
use crate::standalone_db_opener::{LocalImmediateTx, verify_foreign_keys_barrier};
use aifina_bridges::sibling::{deal::invalid, denied, unavailable};
use aifina_core::{
    ActorKind, BusinessDate, ExtensionId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandEnvelope, CommandReceipt, CustodyBlobRef, FileCustodyPort, QueryPage};
use aifina_tax::ports::TaxStorePort;
pub use apply::write;
use futures_util::FutureExt;
pub use journal::CateringTransaction;
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, ProblemDetails>;
macro_rules! bind { ($($v:expr),* $(,)?)=>{vec![$(aifina_tax::ports::Param::from($v)),*]} }
use bind;
/// Fiscal shift import.
pub const SHIFT: &str = "catering.shift";
/// Warehouse issue import.
pub const KITCHEN: &str = "catering.kitchen";
/// Final count import.
pub const INVENTORY: &str = "catering.inventory";
/// Saved annual tax decision.
pub const DELTA: &str = "catering.tax_delta";
pub(super) const fn policy(key: &'static str) -> SeamCommandSpec {
    SeamCommandSpec {
        key,
        ability: "doc.primary.post",
        requires_signed_wire_admission: true,
    }
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(k))
}
pub use super::sibling::attendance::Admission;
impl Admission {
    /// Bind the host-verified wire principal, canonical event, and organization-owned original.
    pub async fn verify(
        ctx: &TenantCtx,
        kid: String,
        key: &'static str,
        event: &Value,
        cas: &dyn FileCustodyPort,
    ) -> Result<Self> {
        if ctx.actor_kind != ActorKind::Service
            || event
                .get("orgId")
                .is_some_and(|id| id != ctx.org_id.as_str())
        {
            return Err(denied());
        }

        if key != DELTA {
            let (schema, id) = match key {
                SHIFT => (aifina_bridges::shift_close::SHIFT_SCHEMA, "shiftUlid"),
                KITCHEN => ("resto.kitchen_consumption.v1", "externalDocRef"),
                INVENTORY => ("resto.inventory_sheet.finalized.v1", "externalDocRef"),
                _ => return Err(denied()),
            };
            if event["schema"] != schema {
                return Err(invalid("wrong source schema"));
            }
            field(event, id)?;
            let original = field(event, "originalDocRef")?.to_owned();
            let blob = CustodyBlobRef(original.clone());
            let verdict = cas.verify_custody_integrity(&ctx.org_id, &blob).await?;
            if !verdict.intact
                || verdict.blob_ref != blob
                || original.strip_prefix("vault://sha256/") != Some(&verdict.actual_sha256_hex)
                || verdict.actual_sha256_hex != verdict.expected_sha256_hex
            {
                return Err(invalid("damaged custody original"));
            }
            let mut fields = event.clone();
            fields
                .as_object_mut()
                .ok_or_else(denied)?
                .remove("originalDocRef");
            if jcs_sha256_hex(&fields).map_err(invalid)? != verdict.actual_sha256_hex {
                return Err(invalid("original differs from signed event"));
            }
        }
        Ok(Self {
            ctx: ctx.clone(),
            external_system: kid,
            key,
            digest: jcs_sha256_hex(event).map_err(invalid)?,
        })
    }
    /// Whether this admission identifies a restaurant command or read.
    pub fn is_catering(&self) -> bool {
        matches!(self.key, SHIFT | KITCHEN | INVENTORY | DELTA)
    }
    /// Validate the dispatch context before reserving a writer.
    pub fn check(&self, ctx: &TenantCtx, cmd: &CommandEnvelope) -> Result<()> {
        if self.ctx != *ctx
            || self.key != cmd.command_key
            || self.digest != jcs_sha256_hex(&cmd.payload).map_err(invalid)?
        {
            return Err(denied());
        }
        aifina_tax::adapters::dispatch::authorize(
            ctx,
            super::sibling::command_ability(self.key),
            false,
        )
    }
}
/// Apply using the native fenced writer's connection.
pub fn local_write(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    a: &Admission,
    now: i64,
) -> Result<CommandReceipt> {
    let conn = tx.conn().map_err(unavailable)?;
    verify_foreign_keys_barrier(conn).map_err(unavailable)?;
    let mut repo = Repository {
        conn,
        ctx,
        now,
        sandbox: false,
    };
    write(&mut repo, ctx, cmd, a, now)
        .now_or_never()
        .ok_or_else(|| unavailable("SQLite catering write yielded"))?
}
/// Read the recorded annual outcome and its frozen outbound instruction.
pub async fn decision(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<QueryPage> {
    let year = filters["year"].as_i64().ok_or_else(|| invalid("year"))?;
    let rows=db.rows("SELECT s.decision,s.valid_through,s.forecast_date,o.payload_jcs FROM resto_catering_149_status s LEFT JOIN sys_outbox o ON o.org_id=s.org_id AND o.event_id=s.id AND o.topic='catering.tax_delta' WHERE s.org_id=$1 AND s.tenant_id=$2 AND s.tax_year=$3",bind![ctx.org_id.as_str(),ctx.tenant_id.as_str(),year]).await?;
    let r = rows.first();
    let command: Option<Value> = r
        .and_then(|r| r.get("payload_jcs"))
        .map(|v| serde_json::from_str(v))
        .transpose()
        .map_err(invalid)?;
    Ok(QueryPage {
        data: json!({"decision":r.map_or("INDETERMINATE",|r|r["decision"].as_str()),"validThrough":r.and_then(|r|r.get("valid_through")),"forecastDate":r.and_then(|r|r.get("forecast_date")),"command":command}),
        next_cursor: None,
    })
}
#[cfg(any(test, feature = "sibling-test-fixtures"))]
pub mod fixtures;
#[cfg(test)]
mod smoke;
