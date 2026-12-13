//! Dual-DB transactional construction contract, KS-2/KS-3 acceptance, retainage, and M-15 adapter.

use super::tax::transaction::Transaction;
use crate::standalone_db_opener::{LocalImmediateTx, verify_foreign_keys_barrier};
use aifina_bridges::{
    construction::{ConstructionRoleWire, KsPackageEnvelope, M15OperationWire, M15ReportEnvelope},
    sibling::{deal::invalid, denied, unavailable},
};
use aifina_config_construction::{
    RuConstructionPolicy,
    domain::{
        AcceptanceKind,
        acceptance::{AcceptanceInput, PriorUnbilled},
        progress::{EstimateRevision, ProgressBalances},
    },
    posting::{Pbu18CloseCtx, plan_ru_acceptance, plan_ru_progress, plan_ru_tolling_off_balance},
};
use aifina_core::{
    CommandReceiptId, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx,
    apply_rational_rate, canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::domain::month_close::inputs::{Pbu18Origin, PriorDeferredTaxBalance};
use aifina_ports::{CommandEnvelope, CommandReceipt};
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Command key for signed KS-2/KS-3 package admission.
pub const CMD_KS_PACKAGE: &str = "seams.construction.ks_package.apply";
/// Command key for signed M-15 tolling report admission.
pub const CMD_M15_REPORT: &str = "seams.construction.m15_report.apply";
/// Command key for period-end PBU 2/2008 progress recognition.
pub const CMD_PROGRESS_CLOSE: &str = "construction.progress.close";

type Result<T> = std::result::Result<T, ProblemDetails>;
macro_rules! bind {
    ($($x:expr),* $(,)?) => { vec![$($x.into()),*] };
}

/// Verified request-bound admission context for construction commands.
#[derive(Debug, Clone)]
pub struct Admission {
    /// Authenticated tenant and service actor context.
    pub ctx: TenantCtx,
    /// Verified external system code stored in `ext_identity_link`.
    pub external_system: String,
    /// Canonical JCS SHA-256 hex digest of the signed payload.
    pub digest: String,
    /// Verified `.atcp` pack digest pinned for statutory calculations.
    pub pack_sha256: String,
}

impl Admission {
    /// Binds a verified wire payload to its tenant context and pack digest.
    pub fn signed(ctx: &TenantCtx, system: &str, raw: &[u8], pack_sha256: &str) -> Result<Self> {
        Ok(Self {
            ctx: ctx.clone(),
            external_system: system.to_owned(),
            digest: jcs_digest(raw)?,
            pack_sha256: pack_sha256.to_owned(),
        })
    }
}

/// Parameters for creating a construction contract header and initial estimate revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContractSetup {
    /// Internal `cat_contract.id`.
    pub contract_id: PrefixedUlid,
    /// Optional external UUIDv7 bound into `ext_identity_link`.
    pub external_uuid: Option<String>,
    /// External system name for `ext_identity_link`.
    pub external_system: String,
    /// Party role (`GENERAL_CONTRACTOR`, `SUBCONTRACTOR`, `DEVELOPER`).
    pub contractor_role: String,
    /// Initial estimate effective period (`YYYY-MM`).
    pub effective_period: String,
    /// Net contract price in minor units.
    pub contract_price_net_minor: i64,
    /// Expected total direct cost in minor units (`> 0`).
    pub expected_total_cost_minor: i64,
    /// Guarantee retainage rate in basis points (`0..=3000`).
    pub retainage_rate_bps: i64,
    /// Estimate package SHA-256 digest (64 hex chars).
    pub smeta421_digest: String,
}

/// Persisted balances returned after a period-end PBU 2/2008 close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressSummary {
    /// Stage of completion in basis points (`0..=10000`).
    pub completion_bps: i64,
    /// Closing gross unbilled asset (`46.02`), deferred VAT (`76.N`), ONO (`77`), and ONA (`09`).
    pub balances: [i64; 4],
    /// Number of Sales Book entries (strictly `0` before KS-2 acceptance).
    pub sales_book_count: usize,
}

/// Borrows a SQLite immediate transaction as a [`TaxStorePort`] after verifying foreign keys.
pub fn local_tx(tx: &LocalImmediateTx) -> Result<impl TaxStorePort + '_> {
    let conn = tx.conn().map_err(unavailable)?;
    verify_foreign_keys_barrier(conn).map_err(unavailable)?;
    Ok(Transaction(conn))
}

fn col(r: &BTreeMap<String, String>, k: &str) -> Result<i64> {
    r.get(k).ok_or_else(|| invalid(k))?.parse().map_err(invalid)
}
fn rub(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}
fn uid(p: &str) -> Result<PrefixedUlid> {
    PrefixedUlid::generate(p).map_err(invalid)
}
fn jcs_digest(raw: &[u8]) -> Result<String> {
    jcs_sha256_hex(&serde_json::from_slice::<Value>(raw).map_err(invalid)?).map_err(invalid)
}
fn pdt(cat: &str, pol: &RuConstructionPolicy<'_>, ona: i64, ono: i64) -> PriorDeferredTaxBalance {
    PriorDeferredTaxBalance {
        pbu18_category: cat.into(),
        pbu18_origin: Pbu18Origin::Pnl99,
        rate: pol.profit_tax_rate,
        opening_ona_09_minor: ona,
        opening_ono_77_minor: ono,
    }
}

/// Registers `cns_contract_pbu2`, initial WORM `cns_contract_estimate_rev`, and optional `ext_identity_link`.
pub async fn register_contract_and_revision(
    db: &mut impl TaxStorePort,
    org: &str,
    s: &ContractSetup,
    now: i64,
) -> Result<PrefixedUlid> {
    let (pid, rid) = (uid("cns")?, uid("rev")?);
    let (ps, rs, cs) = (pid.as_str(), rid.as_str(), s.contract_id.as_str());
    db.execute(
        "INSERT INTO cns_contract_pbu2(id,org_id,contract_id,contractor_role,total_contract_rev_net_minor,expected_total_cost_minor,retainage_rate_bps,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        bind! { ps, org, cs, s.contractor_role.as_str(), s.contract_price_net_minor, s.expected_total_cost_minor, s.retainage_rate_bps, now },
    ).await?;
    db.execute(
        "INSERT INTO cns_contract_estimate_rev(id,org_id,pbu2_contract_id,contract_id,rev_no,effective_period,contract_price_net_minor,expected_total_cost_minor,smeta421_digest,created_at) VALUES($1,$2,$3,$4,1,$5,$6,$7,$8,$9)",
        bind! { rs, org, ps, cs, s.effective_period.as_str(), s.contract_price_net_minor, s.expected_total_cost_minor, s.smeta421_digest.as_str(), now },
    ).await?;
    if let Some(ext) = &s.external_uuid {
        let lid = uid("ext")?;
        db.execute(
            "INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id) VALUES($1,$2,$3,$4,$5,'contract',$6)",
            bind! { lid.as_str(), org, now, s.external_system.as_str(), ext.as_str(), cs },
        ).await?;
    }
    Ok(pid)
}

async fn check_receipt(
    db: &mut impl TaxStorePort,
    org: &str,
    cmd: &str,
    key: &str,
    dig: &str,
) -> Result<Option<CommandReceipt>> {
    let scoped = format!("{cmd}/{key}");
    db.lock(org, &scoped).await?;
    let rows = db
        .rows(
            "SELECT result_json,payload_sha256 FROM cmd_receipt WHERE org_id=$1 AND command_type=$2 AND idempotency_key=$3",
            bind! { org, cmd, scoped },
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if row.get("payload_sha256").map(String::as_str) != Some(dig) {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.fingerprint_mismatch",
            "conflict",
        )
        .with_status(409));
    }
    let mut r: CommandReceipt = serde_json::from_str(&row["result_json"]).map_err(invalid)?;
    r.idempotency_replayed = true;
    Ok(Some(r))
}

async fn store_receipt(
    db: &mut impl TaxStorePort,
    meta: (&str, &str, &str, &str, i64),
    data: Value,
) -> Result<CommandReceipt> {
    let (org, cmd, key, dig, now) = meta;
    let r = CommandReceipt {
        cmd_receipt_id: CommandReceiptId::generate(),
        idempotency_replayed: false,
        status_code: 200,
        data,
    };
    let jcs = canonicalize_jcs_string(&r).map_err(invalid)?;
    db.execute(
        "INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',200,$6,$7,$7)",
        bind! { org, r.cmd_receipt_id.as_str(), cmd, format!("{cmd}/{key}"), dig, jcs, now },
    ).await?;
    Ok(r)
}

const COLS: &str = "p.id,p.contract_id,CAST(p.total_contract_rev_net_minor AS TEXT) AS total_rev,CAST(p.expected_total_cost_minor AS TEXT) AS exp_cost,CAST(p.incurred_direct_cost_minor AS TEXT) AS incurred,CAST(p.cum_billed_net_minor AS TEXT) AS cum_billed,CAST(p.unbilled_asset_minor AS TEXT) AS unbilled_asset,CAST(p.unbilled_net_minor AS TEXT) AS unbilled_net,CAST(p.overbilled_liab_minor AS TEXT) AS overbilled,CAST(p.deferred_vat_minor AS TEXT) AS def_vat,CAST(p.loss_provision_minor AS TEXT) AS loss_prov,CAST(p.tax_wip_minor AS TEXT) AS tax_wip";

async fn resolve_pbu2(
    db: &mut impl TaxStorePort,
    org: &str,
    sys: &str,
    u: &str,
) -> Result<BTreeMap<String, String>> {
    let sql = format!(
        "SELECT {COLS} FROM ext_identity_link l JOIN cns_contract_pbu2 p ON p.org_id=l.org_id AND p.contract_id=l.internal_id WHERE l.org_id=$1 AND l.external_system=$2 AND l.entity_kind='contract' AND l.external_id=$3"
    );
    db.rows(&sql, bind! { org, sys, u })
        .await?
        .into_iter()
        .next()
        .ok_or_else(denied)
}

/// Runs period-end PBU 2/2008 recognition and persists updated contract balances.
pub async fn run_progress_close(
    db: &mut impl TaxStorePort,
    pol: &RuConstructionPolicy<'_>,
    org: &str,
    pbu2_id: &str,
    cost_delta: i64,
    pack_sha: &str,
) -> Result<ProgressSummary> {
    let sql = format!("SELECT {COLS} FROM cns_contract_pbu2 p WHERE p.org_id=$1 AND p.id=$2");
    let row = db
        .rows(&sql, bind! { org, pbu2_id })
        .await?
        .into_iter()
        .next()
        .ok_or_else(denied)?;
    let cid = PrefixedUlid::parse(&row["contract_id"]).map_err(invalid)?;
    let rev = EstimateRevision {
        effective_period: "2026-01".into(),
        contract_price_net: rub(col(&row, "total_rev")?),
        expected_total_cost: rub(col(&row, "exp_cost")?),
    };
    let (inc, wip) = (
        col(&row, "incurred")? + cost_delta,
        col(&row, "tax_wip")? + cost_delta,
    );
    let prior = ProgressBalances {
        unbilled_asset: rub(col(&row, "unbilled_asset")?),
        overbilled_liability: rub(col(&row, "overbilled")?),
        deferred_vat: rub(col(&row, "def_vat")?),
        loss_provision: rub(col(&row, "loss_prov")?),
    };
    let ebt = (inc * rev.contract_price_net.minor / rev.expected_total_cost.minor) - cost_delta;
    let pbu18 = Pbu18CloseCtx {
        contract_ulid: &cid,
        period_amounts: (ebt, 0, wip),
        opening_tds: (0, 0, 0),
        prior_pbu18: &[],
        pack_sha256: pack_sha,
    };
    let b = plan_ru_progress(
        pol,
        pbu2_id,
        &rev,
        (rub(inc), rub(cost_delta), rub(col(&row, "cum_billed")?)),
        prior,
        &pbu18,
    )?;
    let t = &b.plan.targets;
    db.execute(
        "UPDATE cns_contract_pbu2 SET incurred_direct_cost_minor=$3,unbilled_asset_minor=$4,unbilled_net_minor=$5,overbilled_liab_minor=$6,deferred_vat_minor=$7,loss_provision_minor=$8,tax_wip_minor=$9 WHERE org_id=$1 AND id=$2",
        bind! { org, pbu2_id, inc, t.unbilled_asset.minor, b.plan.unbilled_net.minor, t.overbilled_liability.minor, t.deferred_vat.minor, t.loss_provision.minor, wip },
    ).await?;
    let ono = b
        .deferred_tax
        .balances
        .iter()
        .map(|x| x.snapshot.target_ono_77_minor)
        .sum();
    let ona = b
        .deferred_tax
        .balances
        .iter()
        .map(|x| x.snapshot.target_ona_09_minor)
        .sum();
    Ok(ProgressSummary {
        completion_bps: b.plan.completion_bps,
        balances: [t.unbilled_asset.minor, t.deferred_vat.minor, ono, ona],
        sales_book_count: b.sales_book.len(),
    })
}

mod acceptance;
pub use acceptance::apply_ks_package;

/// Applies a signed M-15 tolling material report with idempotent `cmd_receipt` replay.
pub async fn apply_m15_report(
    db: &mut impl TaxStorePort,
    pol: &RuConstructionPolicy<'_>,
    ctx: &TenantCtx,
    sys: &str,
    key: &str,
    raw: &[u8],
    now: i64,
) -> Result<CommandReceipt> {
    let (org, dig) = (ctx.org_id.as_str(), jcs_digest(raw)?);
    if let Some(rep) = check_receipt(db, org, CMD_M15_REPORT, key, &dig).await? {
        return Ok(rep);
    }
    let env = M15ReportEnvelope::parse(raw)?;
    let pid = resolve_pbu2(db, org, sys, &env.contract_uuid).await?["id"].clone();
    let amt = env.amount.minor_in(CurrencyCode::RUB).map_err(invalid)?;
    let entry = plan_ru_tolling_off_balance(pol, env.operation, rub(amt))?;
    let mid = match env.operation {
        M15OperationWire::ReceiptM15 => {
            let id = uid("mat")?;
            let side = if matches!(env.role, ConstructionRoleWire::Developer) {
                "CUSTOMER_TOLLING"
            } else {
                "CONTRACTOR_OFF_BALANCE"
            };
            db.execute(
                "INSERT INTO cns_davalsky_m15(id,org_id,pbu2_contract_id,accounting_side,m15_number,transfer_date,item_code,transferred_qty_micro,collateral_value_minor,created_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                bind! { id.as_str(), org, pid.as_str(), side, env.m15_doc_ref.as_str(), env.reported_on.to_string(), env.item_code.as_str(), env.qty_micro.0, amt, now },
            ).await?;
            id.to_string()
        }
        op => {
            let rid = db
                .rows(
                    "SELECT id FROM cns_davalsky_m15 WHERE org_id=$1 AND pbu2_contract_id=$2 AND item_code=$3",
                    bind! { org, pid.as_str(), env.item_code.as_str() },
                )
                .await?
                .first()
                .ok_or_else(denied)?["id"]
                .clone();
            let col = match op {
                M15OperationWire::UsageReportApproved => Some("consumed_qty_micro"),
                M15OperationWire::ReturnUnused => Some("returned_qty_micro"),
                M15OperationWire::M15BoughtOut => Some("bought_out_qty_micro"),
                M15OperationWire::M15OverrunCompensated => Some("overrun_qty_micro"),
                _ => None,
            };
            if let Some(c) = col {
                let sql =
                    format!("UPDATE cns_davalsky_m15 SET {c}={c}+$3 WHERE org_id=$1 AND id=$2");
                db.execute(&sql, bind! { org, rid.as_str(), env.qty_micro.0 })
                    .await?;
            }
            rid
        }
    };
    let data = json!({"m15Id": mid, "tag": entry.tag, "accounts": entry.accounts, "offBalance": entry.off_balance});
    store_receipt(db, (org, CMD_M15_REPORT, key, &dig, now), data).await
}

/// Dispatches a verified construction [`CommandEnvelope`] inside an active Dual-DB transaction.
pub async fn apply_command(
    db: &mut impl TaxStorePort,
    pol: &RuConstructionPolicy<'_>,
    a: &Admission,
    cmd: &CommandEnvelope,
    now: i64,
) -> Result<CommandReceipt> {
    let raw = canonicalize_jcs_bytes(&cmd.payload).map_err(invalid)?;
    match cmd.command_key.as_str() {
        CMD_KS_PACKAGE => {
            apply_ks_package(
                db,
                pol,
                &a.ctx,
                &a.external_system,
                &cmd.idempotency_key,
                &raw,
                0,
                &a.pack_sha256,
                now,
            )
            .await
        }
        CMD_M15_REPORT => {
            apply_m15_report(
                db,
                pol,
                &a.ctx,
                &a.external_system,
                &cmd.idempotency_key,
                &raw,
                now,
            )
            .await
        }
        _ => Err(denied()),
    }
}
