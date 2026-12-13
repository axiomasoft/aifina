//! Shared Dual-DB payroll settlement workflows: HR vault custody, K3-70 summary, and FSSP garnishment.

use std::collections::{BTreeMap, BTreeSet};

use aifina_config_payroll::{
    payroll_adjustment::{self, AdjustmentTransaction, require_slot},
    payroll_settlement::{retention::resolve_retention, summary::plan_summary_legs},
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_org::pii_vault::{
    BlindIndexFieldKind, CipherSlot, CreateSubjectInput, PiiEnvelopeCrypto, PiiVaultError,
    PreparedSubjectBundle, RetentionBasis, SubjectCategory, compute_release_retain_until,
    retention::utc_date_from_epoch_secs,
};
use aifina_ports::ExternalRetentionKeyringPort;
use aifina_ports::ports::payroll::{
    FiscalYearPayrollRow, PayrollCommandHandler, PayrollRepo, PayrollRepoAnswer,
    PayrollRepoMutation, PayrollRepoQuery, PayrollRepoReceipt, SensitivePayrollPosting,
};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    domain::pack::PackData,
    ports::{DualDbSqlTx, TaxStorePort},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{
    SqlitePayrollRepo, accrual,
    adjustment::{Result, amount, bind, conflict, field, invalid, one},
    benefit_case, db_err,
};

mod garnishment;
#[cfg(test)]
mod privacy_smoke;

pub use garnishment::apply_tranche_garnishment;

pub(crate) const GARNISH_REGISTER: &str = "payroll.garnishment.register";
pub(crate) const GARNISH_REVOKE: &str = "payroll.garnishment.revoke";

/// Extended ability map adding garnishment order commands under `payroll.run.post`.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    match key {
        GARNISH_REGISTER | GARNISH_REVOKE => Some("payroll.run.post"),
        _ => aifina_ports::ports::payroll::command_ability(key),
    }
}

mod custody;
pub use custody::{
    HirePiiInput, check_payout_tax_hold, extract_hire_pii, prepare_hr_subject_bundle,
    resolve_termination_retention,
};

/// Returns `true` when `key`/`payload` belongs to a settlement command.
#[must_use]
pub fn handles(key: &str, payload: &Value) -> bool {
    matches!(key, GARNISH_REGISTER | GARNISH_REVOKE)
        || (key == "payroll.run.post" && payload["operation"] == "post_summary")
}

pub(super) fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "Payroll settlement outside admitted scope",
    )
    .with_status(403)
}

pub(super) fn dir_visible(ctx: &TenantCtx, dir: &str) -> bool {
    ctx.visible_direction_ids == "*"
        || ctx
            .visible_direction_ids
            .split(',')
            .any(|d| d.trim() == dir)
}

pub(super) async fn load_active_pack(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    now: i64,
    group: &str,
) -> Result<(PackData, String)> {
    let mut found = None;
    for row in db
        .rows("SELECT content_sha256, pack_data_jcs FROM tax_pack_install WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND installed_at_ms<=$3",
              bind![ctx.tenant_id.as_str(), ctx.org_id.as_str(), now])
        .await?
    {
        let pack: PackData = serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
        if pack.catalog_attrs.contains_key(group) && found.replace((pack, row["content_sha256"].clone())).is_some() {
            return Err(invalid("ambiguous active payroll pack"));
        }
    }
    found.ok_or_else(|| invalid("missing active payroll pack"))
}

pub(super) async fn admit_full_mode(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    key: &str,
    all_dirs: bool,
) -> Result<()> {
    authorize(ctx, command_ability(key), repo.is_local_store())?;
    if !ctx.read_sensitive || (all_dirs && ctx.visible_direction_ids != "*") {
        return Err(denied());
    }
    verify_org(&mut repo.data(), ctx).await?;
    if !matches!(repo.payroll().query(PayrollRepoQuery::LoadEngineMode).await?, PayrollRepoAnswer::EngineMode(m) if m == "ZUP_FULL")
    {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.m1_retro_forbidden",
            "ERR_PAY_M1_RETRO_FORBIDDEN",
        )
        .with_status(422));
    }
    require_slot(repo, ctx.org_id.as_str()).await
}

pub(super) async fn org_currency(db: &mut impl TaxStorePort, org: &str) -> Result<CurrencyCode> {
    one(db
        .rows(
            "SELECT functional_currency FROM core_organization WHERE id=$1",
            bind![org],
        )
        .await?)?["functional_currency"]
        .parse()
        .map_err(invalid)
}

pub(super) async fn latest_policy(
    db: &mut impl TaxStorePort,
    org: &str,
    date: BusinessDate,
    now: i64,
) -> Result<Value> {
    let rows = db.rows("SELECT policy_jcs FROM fin_statutory_policy_version WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3 ORDER BY valid_from DESC, recorded_at DESC, id DESC LIMIT 1",
        bind![org, date.to_string(), now]).await?;
    Ok(rows
        .first()
        .map(|r| serde_json::from_str(&r["policy_jcs"]))
        .transpose()
        .map_err(invalid)?
        .unwrap_or(Value::Null))
}

/// Executes `payroll.run.post (operation=post_summary)`, `payroll.garnishment.register`, or `revoke`.
pub async fn run(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    now: i64,
) -> Result<(String, bool)> {
    match key {
        GARNISH_REGISTER => garnishment::register(repo, ctx, payload, now).await,
        GARNISH_REVOKE => garnishment::revoke(repo, ctx, payload, now).await,
        "payroll.run.post" => post_summary(repo, ctx, payload, now).await,
        _ => Err(invalid("unexpected settlement command")),
    }
}

async fn post_summary(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    p: &Value,
    now: i64,
) -> Result<(String, bool)> {
    let org = ctx.org_id.as_str();
    if p.get("orgId").is_some_and(|v| v != org) {
        return Err(denied());
    }
    admit_full_mode(repo, ctx, "payroll.run.post", true).await?;
    let month = field(p, "inPeriodMonth")?;
    let first = BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    let occurred =
        BusinessDate::parse(&first.inner().last_of_month().to_string()).map_err(invalid)?;
    repo.lock_period_close().await?;
    let (currency, pack, digest, policy, reg_rows) = {
        let mut db = repo.data();
        db.lock(org, &format!("summary:{month}")).await?;
        if !db.rows("SELECT period_id FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2 AND lock_status<>'OPEN'", bind![org, month]).await?.is_empty() {
            return Err(conflict("posting period is closed"));
        }
        let currency = org_currency(&mut db, org).await?;
        let (pack, digest) = load_active_pack(&mut db, ctx, now, "payroll_summary_profile").await?;
        let policy = latest_policy(&mut db, org, occurred, now).await?;
        let jan = format!("{:04}-01", first.inner().year());
        let rows = db.rows(
            "SELECT r.id, r.in_period_month, COALESCE(r.direction_id, '') AS reg_dir, e.direction_id AS emp_dir, \
             r.person_id, CAST(r.amount_minor AS TEXT) AS amt, CASE WHEN e.is_executive_secret THEN '1' ELSE '0' END AS is_exec, \
             CASE WHEN r.posted_entry_id IS NOT NULL OR EXISTS (SELECT 1 FROM pay_gl_subledger_link l \
             WHERE l.org_id=r.org_id AND l.register_id=r.id AND l.leg_kind='SUMMARY_ACCRUAL') THEN '1' ELSE '0' END AS posted \
             FROM pay_calc_register r JOIN hr_employment e ON e.org_id=r.org_id AND e.id=r.employment_id \
             WHERE r.org_id=$1 AND r.in_period_month>=$2 AND r.in_period_month<=$3 AND NOT r.is_superseded ORDER BY r.in_period_month, r.id",
            bind![org, jan, month],
        ).await?;
        (currency, pack, digest, policy, rows)
    };
    let profile = p
        .get("profile")
        .and_then(Value::as_str)
        .or_else(|| policy["payrollSummary"]["profile"].as_str())
        .unwrap_or("default");
    let cost_acc = policy["payrollAccounts"]["RSBU"]["expense"]["code"]
        .as_str()
        .unwrap_or("20.01");
    let (mut plan_rows, mut reg_meta) = (Vec::with_capacity(reg_rows.len()), BTreeMap::new());
    for r in &reg_rows {
        let dir = (!r["reg_dir"].is_empty()).then(|| r["reg_dir"].clone());
        reg_meta.insert(
            r["id"].clone(),
            (
                r["person_id"].clone(),
                dir.clone().unwrap_or_else(|| r["emp_dir"].clone()),
            ),
        );
        plan_rows.push((
            PrefixedUlid::parse(&r["id"]).map_err(invalid)?,
            FiscalYearPayrollRow {
                org_id: ctx.org_id.clone(),
                in_period_month: r["in_period_month"].clone(),
                direction_id: dir,
                cost_account: cost_acc.into(),
                person_id: r["person_id"].clone(),
                gross_minor: amount(r, "amt")?,
                is_executive_secret: r["is_exec"] == "1",
            },
            r["posted"] == "1",
        ));
    }
    let plan = plan_summary_legs(
        ctx,
        &pack.catalog_attrs,
        profile,
        month,
        currency,
        &plan_rows,
    )?;
    if plan.legs.is_empty() {
        let prior = repo.data().rows(
            "SELECT l.journal_entry_id, CAST(l.amount_minor AS TEXT) AS amt FROM pay_gl_subledger_link l \
             JOIN pay_calc_register r ON r.org_id=l.org_id AND r.id=l.register_id \
             WHERE l.org_id=$1 AND r.in_period_month=$2 AND l.leg_kind='SUMMARY_ACCRUAL' ORDER BY l.journal_entry_id, l.id",
            bind![org, month],
        ).await?;
        let (mut entries, mut total) = (BTreeSet::new(), 0i64);
        for row in &prior {
            entries.insert(row["journal_entry_id"].clone());
            total = total
                .checked_add(amount(row, "amt")?)
                .ok_or_else(|| invalid("sum overflow"))?;
        }
        return Ok((
            canonicalize_jcs_string(&json!({
                "inPeriodMonth": month, "entryIds": entries.into_iter().collect::<Vec<_>>(),
                "linkCount": prior.len(), "total": Money::new(total, currency).map_err(invalid)?,
                "basisRef": plan.basis_ref, "packSha256": digest,
            }))
            .map_err(invalid)?,
            false,
        ));
    }
    let (mut entry_ids, mut total_minor) = (Vec::with_capacity(plan.legs.len()), 0i64);
    for leg in &plan.legs {
        total_minor = total_minor
            .checked_add(leg.amount.minor)
            .ok_or_else(|| invalid("summary overflow"))?;
        let post = SensitivePayrollPosting {
            occurred_on: occurred,
            currency,
            debit_account_code: leg.debit_account.clone(),
            credit_account_code: leg.credit_account.clone(),
            amount_minor: leg.amount.minor,
            direction_id: leg.direction_id.clone(),
            article_id: None,
            party_id: None,
            contract_id: None,
            description: format!("Payroll summary {month}"),
        };
        let PayrollRepoReceipt::Entry(eid) = repo
            .payroll()
            .mutate(PayrollRepoMutation::PostSensitiveEntry(post), now)
            .await?
        else {
            return Err(invalid("missing sealed summary entry"));
        };
        entry_ids.push(eid);
    }
    let mut db = repo.data();
    for (reg_id, leg_kind, leg_idx, amt) in &plan.links {
        let (person_id, dir_id) = reg_meta
            .get(reg_id.as_str())
            .ok_or_else(|| invalid("missing register metadata"))?;
        let eid = entry_ids
            .get(*leg_idx)
            .ok_or_else(|| invalid("missing leg entry"))?;
        db.execute(
            "INSERT INTO pay_gl_subledger_link (org_id,id,person_id,direction_id,register_id,leg_kind,journal_entry_id,currency,amount_minor,created_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            bind![org, PrefixedUlid::generate("psl").map_err(invalid)?.to_string(), person_id.as_str(),
                  dir_id.as_str(), reg_id.as_str(), *leg_kind, eid.as_str(), currency.as_str(), amt.minor, now],
        ).await?;
    }
    Ok((
        canonicalize_jcs_string(&json!({
            "inPeriodMonth": month, "entryIds": entry_ids, "linkCount": plan.links.len(),
            "total": Money::new(total_minor, currency).map_err(invalid)?,
            "basisRef": plan.basis_ref, "packSha256": digest,
        }))
        .map_err(invalid)?,
        true,
    ))
}

/// Dispatches an HR/payroll command inside SQLite `BEGIN IMMEDIATE` with optional external keyring custody.
#[expect(
    clippy::too_many_arguments,
    reason = "dispatcher carries handler, SQLite TX, tenant context, command envelope, and external keyring"
)]
pub fn dispatch_with_keyring(
    handler: Option<&dyn PayrollCommandHandler>,
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now_ms: i64,
    keyring: Option<&dyn ExternalRetentionKeyringPort>,
) -> Result<Option<String>> {
    if command_ability(key).is_none() {
        return Ok(None);
    }
    if conn.is_autocommit() {
        return Err(db_err("payroll write requires active BEGIN IMMEDIATE TX"));
    }
    let Some(h) = handler else {
        return Err(ProblemDetails::from_code(
            "aifina.payroll.handler_not_configured",
            "payroll handler not registered",
        )
        .with_status(503));
    };
    let (req_hash, raw, hire_pii) = (
        jcs_sha256_hex(payload).map_err(db_err)?,
        canonicalize_jcs_string(payload).map_err(db_err)?,
        extract_hire_pii(key, payload)?,
    );
    let mut repo = SqlitePayrollRepo {
        conn,
        ctx,
        req_hash,
        idempotency,
        group_seq: 0,
        keyring,
        hire_pii,
    };
    use futures_util::FutureExt;
    if key == accrual::POST {
        authorize(ctx, command_ability(key), true)?;
        return accrual::order(&mut repo, ctx, payload, now_ms)
            .now_or_never()
            .ok_or_else(|| db_err("local earnings yielded"))?
            .map(Some);
    }
    if matches!(key, benefit_case::EVENT | benefit_case::REPLY) {
        return benefit_case::run(&mut repo, ctx, h, key, payload, now_ms)
            .now_or_never()
            .ok_or_else(|| db_err("local event yielded"))?
            .map(Some);
    }
    let (out, record) = if handles(key, payload) {
        let (res, rec) = run(&mut repo, ctx, key, payload, now_ms)
            .now_or_never()
            .ok_or_else(|| db_err("SQLite settlement yielded"))??;
        (Some(res), rec)
    } else if payroll_adjustment::handles(key, payload) {
        let (res, rec) = payroll_adjustment::run(&mut repo, ctx, h, key, payload, now_ms)
            .now_or_never()
            .ok_or_else(|| db_err("SQLite payroll yielded"))??;
        let res = if key == "payroll.tranche.post" {
            apply_tranche_garnishment(&mut repo, ctx, payload, res, rec, now_ms)
                .now_or_never()
                .ok_or_else(|| db_err("SQLite garnishment yielded"))??
        } else {
            res
        };
        (Some(res), rec)
    } else {
        (h.dispatch_sync(ctx, &mut repo, key, &raw, now_ms)?, true)
    };
    if record && let Some(res) = &out {
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now_ms,
                idempotency,
                key,
                ctx.org_id.as_str(),
                res
            ],
        )
        .map_err(db_err)?;
    }
    Ok(out)
}
