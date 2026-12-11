//! Shared Dual-DB payroll settlement workflows: HR vault custody, K3-70 summary, and FSSP garnishment.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_org::pii_vault::{
    BlindIndexFieldKind, CipherSlot, CreateSubjectInput, PiiEnvelopeCrypto, PiiVaultError,
    PreparedSubjectBundle, RetentionBasis, SubjectCategory, compute_release_retain_until,
    retention::utc_date_from_epoch_secs,
};
use aifina_pack_ru_connector::{
    payroll_adjustment::{self, AdjustmentTransaction, require_slot},
    payroll_settlement::{retention::resolve_retention, summary::plan_summary_legs},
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

/// Extracted HR PII fields from `hr.order.hire` used to build a real `PreparedSubjectBundle`.
#[derive(Clone)]
pub struct HirePiiInput {
    /// Statutory archive JSON bytes (`CORE_PII` allowlist only).
    pub core_pii_json: Zeroizing<Vec<u8>>,
    /// Operational contact/payment JSON bytes (`OPERATIONAL_PII`).
    pub operational_pii_json: Zeroizing<Vec<u8>>,
    /// Blind-index fields (`SNILS_11`, optional `INN_FL_12`).
    pub blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    /// Hire date (used for initial 50/75y archival horizon).
    pub hired_on: BusinessDate,
    /// Subject category (`Employee` or `GphContractor`).
    pub subject_category: SubjectCategory,
}

/// Extracts dual-slot HR PII payloads from `hr.order.hire`.
pub fn extract_hire_pii(key: &str, p: &Value) -> Result<Option<HirePiiInput>> {
    if key != "hr.order.hire" {
        return Ok(None);
    }
    let (snils, name) = (
        p["snilsRaw"].as_str().unwrap_or(""),
        p["fullNamePii"].as_str().unwrap_or(""),
    );
    if snils.is_empty() || name.is_empty() {
        return Ok(None);
    }
    let inn = p.get("innRaw").and_then(Value::as_str);
    let mut core = serde_json::Map::from_iter([
        ("fullName".into(), json!(name)),
        ("snils".into(), json!(snils)),
    ]);
    if let Some(v) = inn {
        core.insert("inn".into(), json!(v));
    }
    for k in ["birthDate", "identityDoc", "passport"] {
        if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
            core.insert(k.into(), v.clone());
        }
    }
    let mut op = serde_json::Map::new();
    for (s, d) in [
        ("operationalContactPii", "contact"),
        ("paymentDetails", "paymentDetails"),
    ] {
        if let Some(v) = p.get(s).filter(|v| !v.is_null()) {
            op.insert(d.into(), v.clone());
        }
    }
    let mut fields = vec![(BlindIndexFieldKind::Snils11, Zeroizing::new(snils.into()))];
    if let Some(v) = inn {
        fields.push((BlindIndexFieldKind::InnFl12, Zeroizing::new(v.into())));
    }
    let hired_on = p
        .get("hiredOn")
        .and_then(Value::as_str)
        .map(BusinessDate::parse)
        .transpose()
        .map_err(invalid)?
        .ok_or_else(|| invalid("hiredOn"))?;
    let subject_category = if p["employmentKind"] == "GPH_SERVICE" {
        SubjectCategory::GphContractor
    } else {
        SubjectCategory::Employee
    };
    Ok(Some(HirePiiInput {
        core_pii_json: Zeroizing::new(
            canonicalize_jcs_string(&Value::Object(core))
                .map_err(invalid)?
                .into_bytes(),
        ),
        operational_pii_json: Zeroizing::new(
            canonicalize_jcs_string(&Value::Object(op))
                .map_err(invalid)?
                .into_bytes(),
        ),
        blind_index_fields: fields,
        hired_on,
        subject_category,
    }))
}

/// Builds a dual-slot [`PreparedSubjectBundle`] wrapped under the external retention keyring
/// and returns `(bundle, op_ciphertext, arch_ciphertext)`.
pub fn prepare_hr_subject_bundle(
    keyring: Option<&dyn ExternalRetentionKeyringPort>,
    org_id: &OrgId,
    subject_id: &str,
    input: Option<&HirePiiInput>,
    now_ms: i64,
) -> Result<(PreparedSubjectBundle, Option<Vec<u8>>, Vec<u8>)> {
    let kr = keyring.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.pii_vault.external_custody_required",
            "External retention keyring custody required before storing HR PII",
        )
        .with_status(503)
    })?;
    let inp = input.ok_or_else(|| invalid("missing hire PII payload"))?;
    let root = kr
        .get_or_create_bucket_key(&format!("ORG_BIK_ROOT:{}", org_id.as_str()))
        .map_err(|e| {
            ProblemDetails::from_code("aifina.pii_vault.custody_error", e.to_string())
                .with_status(503)
        })?;
    let bik =
        PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), &root, 1, b"aifina-org-bik-salt-v1")
            .map_err(db_err)?;
    let (_, basis, until) = resolve_termination_retention(None, inp.hired_on)?;
    let bundle = PreparedSubjectBundle::encrypt(
        kr,
        CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: subject_id.to_owned(),
            party_id: None,
            subject_category: inp.subject_category,
            max_retention_basis: basis,
            effective_retain_until: Some(until),
            active_fz402_hold: false,
            litigation_hold: false,
            core_pii_json: inp.core_pii_json.clone(),
            operational_pii_json: inp.operational_pii_json.clone(),
            blind_index_fields: inp.blind_index_fields.clone(),
            kek_version: 1,
            active_biks: vec![(1, bik)],
            created_at_ms: now_ms,
            creation_date_utc: utc_date_from_epoch_secs(now_ms / 1000),
        },
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.pii_vault.bundle_encrypt_failed", e.to_string())
            .with_status(500)
    })?;
    let slot = |s| {
        bundle
            .ciphers
            .iter()
            .find(|c| c.cipher_slot == s)
            .and_then(|c| c.ciphertext_blob.clone())
    };
    let op = slot(CipherSlot::OperationalPii);
    let arch = slot(CipherSlot::CorePii).ok_or_else(|| db_err("missing archive ciphertext"))?;
    Ok((bundle, op, arch))
}

/// Resolves archival lock state, `RetentionBasis`, and `effective_retain_until` for a case date.
pub fn resolve_termination_retention(
    pack_data_jcs: Option<&str>,
    case_date: BusinessDate,
) -> Result<(String, RetentionBasis, String)> {
    if let Some(raw) = pack_data_jcs
        && let Ok(pack) = serde_json::from_str::<PackData>(raw)
        && pack.catalog_attrs.contains_key("payroll_retention")
    {
        let pol = resolve_retention(&pack.catalog_attrs, case_date)?;
        let basis = if pol.retention_years >= 75 {
            RetentionBasis::Fz125Hr75y
        } else {
            RetentionBasis::Fz125Hr50y
        };
        return Ok((pol.archive_lock_state, basis, pol.retain_until.to_string()));
    }
    let (state, basis, years) = if case_date.inner().year() < 2003 {
        (
            "ARCHIVED_LOCKED_125FZ_75Y",
            RetentionBasis::Fz125Hr75y,
            75u16,
        )
    } else {
        (
            "ARCHIVED_LOCKED_125FZ_50Y",
            RetentionBasis::Fz125Hr50y,
            50u16,
        )
    };
    Ok((
        state.into(),
        basis,
        compute_release_retain_until(case_date.inner().year(), years).map_err(db_err)?,
    ))
}

/// Verifies that the 5-year HR payout tax hold has elapsed by `today_utc_iso`.
pub fn check_payout_tax_hold(
    payout_iso: &str,
    today_utc_iso: &str,
) -> std::result::Result<(), PiiVaultError> {
    let payout =
        BusinessDate::parse(payout_iso).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    let as_of =
        BusinessDate::parse(today_utc_iso).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    let d = payout.inner();
    let hold_end = BusinessDate::new(
        d.year().saturating_add(5),
        d.month(),
        if d.month() == 2 && d.day() == 29 {
            28
        } else {
            d.day()
        },
    )
    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    if as_of < hold_end {
        return Err(PiiVaultError::LegalHoldLocked(format!(
            "5-year HR payout tax hold active until {hold_end}"
        )));
    }
    Ok(())
}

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
