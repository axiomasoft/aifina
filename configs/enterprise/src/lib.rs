//! Enterprise configuration for the data plane.
#![forbid(unsafe_code)]

use aifina_core::ProblemDetails;
/// Sales-order contract types and scalar re-exports backed by the single `erp-sdk-core` owner.
pub use aifina_sdk_contracts::{
    BusinessDate, ECONOMIC_DATE_DESCRIPTOR, QtyScaled11, SALES_ORDER_CONTRACT_DESCRIPTOR,
    SalesOrderDraftDto, SalesOrderLineDto, ValidatedSalesOrderDraft,
};
use std::sync::LazyLock;

/// Embedded YAML definition of the first-party Enterprise configuration.
pub const CONFIG_YAML: &str = include_str!("../enterprise-config.v2.yaml");
/// Embedded Typst template for the Enterprise sales order confirmation.
pub const ORDER_TEMPLATE: &str = include_str!("../templates/order.typ");

static SOURCE: LazyLock<Result<Value>> =
    LazyLock::new(|| serde_saphyr::from_str(CONFIG_YAML).map_err(invalid));

/// Parsed embedded Enterprise configuration YAML (shared with host-side DDL/package compilers).
pub fn config_source() -> Result<&'static Value> {
    SOURCE.as_ref().map_err(Clone::clone)
}

pub(crate) fn source() -> Result<&'static Value> {
    config_source()
}

type Result<T> = std::result::Result<T, ProblemDetails>;
const SLOT: &str = "conf:enterprise";
const EXT: &str = "ext_01J00000000000000000000ENT";
const CURRENT: &str = "9999-12-01";

fn invalid(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.enterprise.invalid", "Invalid Enterprise data")
        .with_status(422)
}

mod contracts;
mod orders;
mod pricing;
pub mod sdk_module;
mod views;
use aifina_core::{ActorKind, DocumentId, PrefixedUlid, TenantCtx};
use aifina_ports::{DualDbSqlTx, sql::SqlParam};
pub use contracts::{
    ApprovalGraph, ApprovalInstance, ApprovalNode, ContractVersion, EscalationEvent,
    OptionalCapabilityGuard, StepState, TransitionOutcome,
};
pub use pricing::{BitemporalPrice, PricedLine, compute_discounted_price};
use serde_json::Value;
pub use views::{query, query_ability};

pub(crate) fn authorize(ctx: &TenantCtx, ability: Option<&str>, standalone: bool) -> Result<()> {
    if standalone && ctx.active_role_id == "standalone_owner" {
        return Ok(());
    }
    let role = ctx.active_role_id.as_str();
    let allowed = match ability {
        Some("plugin.org.enable") => role == "org_admin",
        Some("doc.primary.draft") => matches!(
            role,
            "chief_accountant" | "primary_accountant" | "warehouse_marketplace"
        ),
        Some("doc.primary.read") => matches!(
            role,
            "cfo"
                | "chief_accountant"
                | "primary_accountant"
                | "bank_treasury_operator"
                | "warehouse_marketplace"
        ),
        _ => false,
    };
    if allowed {
        return Ok(());
    }
    let detail = match ability {
        Some(ability) => format!("role lacks capability {ability}"),
        None => "role lacks capability".to_owned(),
    };
    Err(ProblemDetails::from_code("aifina.authz.access_denied", detail).with_status(403))
}

fn conflict(code: &'static str) -> ProblemDetails {
    ProblemDetails::from_code(code, "Enterprise state conflict").with_status(409)
}
fn missing() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.enterprise.not_found",
        "Enterprise reference not found",
    )
    .with_status(404)
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code("aifina.authz.access_denied", "Enterprise access denied")
        .with_status(403)
}
fn key<'a>(v: &'a Value, field: &str, prefix: &'static str) -> Result<&'a str> {
    let raw = v[field].as_str().ok_or_else(|| invalid(field))?;
    PrefixedUlid::parse_with_prefix(prefix, raw).map_err(invalid)?;
    Ok(raw)
}
fn scope(ctx: &TenantCtx) -> Vec<SqlParam> {
    vec![ctx.tenant_id.as_str().into(), ctx.org_id.as_str().into()]
}

/// Required ability for each registered command. Administrators control the installation.
pub fn command_ability(command: &str) -> Option<&'static str> {
    match command {
        "ent.configure" => Some("plugin.org.enable"),
        "ent.project.create"
        | "ent.contract.create"
        | "ent.stage.create"
        | "ent.order.save"
        | "ent.price_list.post"
        | "ent.invoice.link" => Some("doc.primary.draft"),
        _ => None,
    }
}

/// Resolve the C0 source through the host's scoped document query in the same transaction.
pub fn invoice_source(command: &str, payload: &Value) -> Result<Option<DocumentId>> {
    if command != "ent.invoice.link" {
        return Ok(None);
    }
    DocumentId::parse(key(payload, "docId", "doc")?)
        .map(Some)
        .map_err(invalid)
}

async fn enabled(db: &mut impl DualDbSqlTx, ctx: &TenantCtx) -> Result<bool> {
    let rows = db.query_rows("SELECT o.enabled FROM ext_plugin_org o JOIN ext_plugin p ON p.id=o.id AND p.plugin_key=o.plugin_key
        WHERE o.org_id=$1 AND o.id=$2 AND p.plugin_key=$3 AND p.status='ACTIVE' AND NOT p.kill_switch_revoked",
        vec![ctx.org_id.as_str().into(),EXT.into(),SLOT.into()]).await?;
    Ok(rows.first().is_some_and(|r| r.b("enabled") == Ok(true)))
}

const CATALOGS: [(&str, &str, &str, &str); 3] = [
    ("ent.project.create", "ent_project", "prj", "name"),
    ("ent.contract.create", "ent_contract", "ctr", "project_id"),
    (
        "ent.stage.create",
        "ent_contract_stage",
        "csg",
        "contract_id",
    ),
];

async fn configure(db: &mut impl DualDbSqlTx, ctx: &TenantCtx, v: &Value, now: i64) -> Result<()> {
    let enable = v["enabled"].as_bool().ok_or_else(|| invalid("enabled"))?;
    if v["slot"] != SLOT {
        return Err(invalid(SLOT));
    }
    let installation = db
        .query_rows(
            "SELECT status,kill_switch_revoked FROM ext_plugin WHERE id=$1 AND plugin_key=$2",
            vec![EXT.into(), SLOT.into()],
        )
        .await?;
    let plugin = installation.first().ok_or_else(missing)?;
    if enable && (plugin.text("status")? != "ACTIVE" || plugin.b("kill_switch_revoked")?) {
        return Err(denied());
    }
    let org = ctx.org_id.as_str();
    if !enable {
        for (table, label) in CATALOGS
            .iter()
            .map(|(_, table, _, _)| {
                (
                    *table,
                    if *table == "ent_project" {
                        "name"
                    } else {
                        "id"
                    },
                )
            })
            .chain([("ent_sales_order", "id")])
        {
            let sql = format!("INSERT INTO axioma_ref_tombstone(tenant_id,ref_id,entity_type,display_code,display_name,archived_at,is_sensitive,direction_scope)
                SELECT tenant_id,id,'{table}',id,{label},$3,is_sensitive,direction_scope FROM {table} e
                WHERE tenant_id=$1 AND org_id=$2 AND NOT EXISTS
                (SELECT 1 FROM axioma_ref_tombstone t WHERE t.tenant_id=e.tenant_id AND t.ref_id=e.id)");
            db.execute(
                &sql,
                vec![ctx.tenant_id.as_str().into(), org.into(), now.into()],
            )
            .await?;
        }
    }
    db.execute("INSERT INTO ext_plugin_org(id,org_id,created_at,plugin_key,enabled,activated_by)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(org_id,id) DO UPDATE SET enabled=excluded.enabled,activated_by=excluded.activated_by",
        vec![EXT.into(),org.into(),now.into(),SLOT.into(),enable.into(),ctx.actor_id.as_str().into()]).await?;
    Ok(())
}

async fn exists(db: &mut impl DualDbSqlTx, ctx: &TenantCtx, table: &str, id: &str) -> Result<bool> {
    let mut args = scope(ctx);
    args.push(id.into());
    Ok(!db
        .query_rows(
            &format!("SELECT id FROM {table} WHERE tenant_id=$1 AND org_id=$2 AND id=$3"),
            args,
        )
        .await?
        .is_empty())
}

/// Execute inside the store's admitted command transaction, after C0 visibility resolution.
pub async fn dispatch(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    command: &str,
    v: &Value,
    now: i64,
    pg: bool,
    invoice: Option<&DocumentId>,
) -> Result<()> {
    authorize(ctx, command_ability(command), !pg)?;
    db.verify_org(ctx).await?;
    db.lock_entity(ctx.org_id.as_str(), SLOT).await?;
    if command == "ent.configure" {
        if ctx.actor_kind != ActorKind::Human {
            return Err(denied());
        }
        return configure(db, ctx, v, now).await;
    }
    if !enabled(db, ctx).await? {
        return Err(conflict("aifina.enterprise.read_only"));
    }
    if command == "ent.order.save" {
        return orders::save(db, ctx, v, pg).await;
    }
    if command == "ent.price_list.post" {
        return pricing::post(db, ctx, v, now, pg).await;
    }
    if command == "ent.invoice.link" {
        let project = key(v, "projectId", "prj")?;
        let doc = invoice.ok_or_else(missing)?.as_str();
        if doc != key(v, "docId", "doc")? || !exists(db, ctx, "ent_project", project).await? {
            return Err(missing());
        }
        let org = ctx.org_id.as_str();
        if !db.query_rows("SELECT id FROM cst_module_link WHERE org_id=$1 AND NOT is_sandbox AND source_entity='doc.sales_invoice' AND source_id=$2 AND link_name='ent_project'",
            vec![org.into(),doc.into()]).await?.is_empty(){return Err(conflict("aifina.enterprise.already_linked"));}
        db.execute("INSERT INTO cst_module_link(org_id,id,is_sandbox,source_entity,source_id,link_name,target_entity,target_id,ext_json,created_at)
            VALUES($1,$2,FALSE,'doc.sales_invoice',$3,'ent_project','ent_project',$4,'{}',$5)",
            vec![org.into(),PrefixedUlid::generate("cst").map_err(invalid)?.to_string().into(),doc.into(),project.into(),now.into()]).await?;
        return Ok(());
    }
    let i = CATALOGS
        .iter()
        .position(|c| c.0 == command)
        .ok_or_else(missing)?;
    let (_, table, prefix, column) = CATALOGS[i];
    let id = key(v, "id", prefix)?;
    let field = if i == 0 {
        v["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 256)
            .ok_or_else(|| invalid("name"))?
    } else {
        let (_, parent, expected, _) = CATALOGS[i - 1];
        let value = key(v, if i == 1 { "projectId" } else { "contractId" }, expected)?;
        if !exists(db, ctx, parent, value).await? {
            return Err(missing());
        }
        value
    };
    if exists(db, ctx, table, id).await? {
        return Err(conflict("aifina.enterprise.duplicate"));
    }
    let mut args = scope(ctx);
    args.extend([SqlParam::from(id), field.into()]);
    db.execute(
        &format!("INSERT INTO {table}(tenant_id,org_id,id,{column}) VALUES($1,$2,$3,$4)"),
        args,
    )
    .await?;
    Ok(())
}
