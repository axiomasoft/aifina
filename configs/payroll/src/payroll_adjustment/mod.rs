//! Transaction-bound admission and posting for ZUP revisions and installments.
use aifina_core::{
    BusinessDate, CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex,
};
use aifina_ports::ports::payroll::{
    HrEmploymentRecord, PayrollCommandHandler, PayrollRepo, PayrollRepoAnswer, PayrollRepoQuery,
    adjustment::{Adjustment, AdjustmentPlan, AdjustmentSnapshot},
    command_ability,
};
use aifina_tax::{adapters::dispatch::PackHost, domain::pack::PackData, ports::TaxStorePort};
use serde_json::Value;
use std::{collections::BTreeMap, future::Future};

type Result<T> = std::result::Result<T, ProblemDetails>;
type Fields = BTreeMap<String, String>;
fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.invalid_adjustment", e.to_string()).with_status(422)
}
fn conflict(e: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.payroll.conflict", e).with_status(409)
}
fn one(mut rows: Vec<Fields>) -> Result<Fields> {
    rows.pop()
        .filter(|_| rows.is_empty())
        .ok_or_else(|| invalid("expected one scoped payroll record"))
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().ok_or_else(|| invalid(k))
}
fn amount(row: &Fields, k: &str) -> Result<i64> {
    row[k].parse().map_err(invalid)
}
macro_rules! bind {
    ($($value:expr),* $(,)?) => {
        vec![$(aifina_tax::ports::Param::from($value)),*]
    };
}

mod revision;
mod statutory_post;
mod tranche;

/// Selects revision and installment writes handled on the current payroll transaction.
#[must_use]
pub fn handles(key: &str, p: &Value) -> bool {
    matches!(key, "payroll.retro.recalculate" | "payroll.tranche.post")
        || key == "payroll.run.post"
            && (p["operation"] == "settle_contributions"
                || p["isRetroDelta"] == true
                || !p["displacesEntryId"].is_null()
                || p["inPeriodMonth"] != p["forPeriodMonth"]
                || !p["revisionId"].is_null())
}

struct Scope<'a> {
    ctx: &'a TenantCtx,
    emp: HrEmploymentRecord,
    currency: CurrencyCode,
    pack: PackData,
    digest: [u8; 32],
    policy: Value,
    handler: &'a dyn PayrollCommandHandler,
}
/// Applies the adjustment or returns its saved receipt. A new result needs an outbox record.
pub async fn run(
    repo: &mut impl AdjustmentTransaction,
    ctx: &TenantCtx,
    handler: &dyn PayrollCommandHandler,
    key: &str,
    p: &Value,
    now: i64,
) -> Result<(String, bool)> {
    let org = ctx.org_id.as_str();
    if !ctx.read_sensitive {
        return Err(denied());
    }
    let tranche = key == "payroll.tranche.post";
    let settle = key == "payroll.run.post" && p["operation"] == "settle_contributions";
    let statutory = tranche || settle;
    if statutory {
        aifina_tax::adapters::dispatch::authorize(
            ctx,
            command_ability(key),
            repo.is_local_store(),
        )?;
        if p.get("orgId").is_some_and(|v| v != org) || settle && ctx.visible_direction_ids != "*" {
            return Err(denied());
        }
        aifina_tax::adapters::dispatch::verify_org(&mut repo.data(), ctx).await?;
    }
    let mode = repo
        .payroll()
        .query(PayrollRepoQuery::LoadEngineMode)
        .await?;
    if !matches!(mode, PayrollRepoAnswer::EngineMode(name) if name == "ZUP_FULL") {
        return Err(if key == "payroll.run.post" {
            ProblemDetails::from_code(
                "aifina.payroll.m1_retro_forbidden",
                "ERR_PAY_M1_RETRO_FORBIDDEN",
            )
            .with_status(422)
        } else {
            denied()
        });
    }
    require_slot(repo, org).await?;
    let (source_key, period_key) = if tranche {
        ("payoutId", "accrualMonth")
    } else if settle {
        ("calculationId", "forPeriodMonth")
    } else {
        ("revisionId", "inPeriodMonth")
    };
    let source = PrefixedUlid::parse(field(p, source_key)?).map_err(invalid)?;
    let month = field(p, period_key)?;
    let first = BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    let date = if tranche {
        BusinessDate::parse(field(p, "cashDate")?).map_err(invalid)?
    } else if settle {
        BusinessDate::parse(&first.inner().last_of_month().to_string()).map_err(invalid)?
    } else {
        first
    };
    let eid = if settle {
        let person = PrefixedUlid::parse(field(p, "personId")?).map_err(invalid)?;
        let rows = repo
            .data()
            .rows(
                "SELECT (SELECT e.id FROM hr_employment e
                 JOIN pay_calc_register r ON r.org_id=e.org_id AND r.employment_id=e.id AND r.person_id=e.person_id
                 WHERE e.org_id=h.org_id AND e.person_id=h.id AND r.for_period_month=$3 ORDER BY e.hired_on,e.id LIMIT 1) AS employment_id
                 FROM hr_person h WHERE h.org_id=$1 AND h.id=$2",
                bind![org, person.as_str(), month],
            )
            .await?;
        rows.first()
            .ok_or_else(denied)?
            .get("employment_id")
            .ok_or_else(|| invalid("missing person/month accruals"))?
            .clone()
    } else if tranche {
        field(p, "employmentId")?.to_owned()
    } else {
        one(repo
            .data()
            .rows(
                "SELECT employment_id FROM pay_retro_recalc_queue WHERE org_id=$1 AND id=$2",
                bind![org, source.as_str()],
            )
            .await?)?["employment_id"]
            .clone()
    };
    let PayrollRepoAnswer::Employment(Some(emp)) = repo
        .payroll()
        .query(PayrollRepoQuery::LoadEmployment(
            PrefixedUlid::parse(&eid).map_err(invalid)?,
        ))
        .await?
    else {
        return Err(denied());
    };
    if !(ctx.visible_direction_ids == "*"
        || ctx
            .visible_direction_ids
            .split(',')
            .any(|d| d.trim() == emp.direction_id.as_str()))
    {
        return Err(denied());
    }
    if p.get("directionId")
        .is_some_and(|v| v != emp.direction_id.as_str())
        || p.get("employmentId").is_some_and(|v| v != &eid)
        || p.get("personId")
            .is_some_and(|v| v != emp.person_id.as_str())
        || p.get("orgId").is_some_and(|v| v != org)
    {
        return Err(denied());
    }
    repo.lock_period_close().await?;
    if statutory {
        repo.data().lock(org, emp.person_id.as_str()).await?;
        repo.data().lock(org, source.as_str()).await?;
    }
    let (table, hash) = if tranche {
        ("hr_pay_period_tranche", "request_sha256")
    } else if settle {
        ("pay_earnings_posting", "source_sha256")
    } else {
        ("pay_revision_result", "request_sha256")
    };
    let replay_sql = format!(
        "SELECT employment_id,direction_id,{hash} AS request_sha256,result_jcs FROM {table} WHERE org_id=$1 AND id=$2"
    );
    let replay = repo
        .data()
        .rows(&replay_sql, bind![org, source.as_str()])
        .await?;
    if let Some(row) = replay.first() {
        if ctx.visible_direction_ids != "*"
            && !ctx
                .visible_direction_ids
                .split(',')
                .any(|d| d.trim() == row["direction_id"])
        {
            return Err(denied());
        }
        if tranche && ctx.visible_direction_ids != "*" {
            let receipt: Value = serde_json::from_str(&row["result_jcs"]).map_err(invalid)?;
            if receipt.get("withholding").is_some() {
                return Err(denied());
            }
        }
        // The calculation belongs to the person even if the representative contract changes.
        return if (settle || row["employment_id"] == eid)
            && row["request_sha256"] == repo.request_hash()
        {
            Ok((row["result_jcs"].clone(), false))
        } else {
            Err(conflict(
                "adjustment source already used with different parameters",
            ))
        };
    }
    if statutory && ctx.visible_direction_ids != "*" {
        return Err(denied());
    }
    let posting = date.to_string();
    if !repo
        .data()
        .rows(
            "SELECT period_id
             FROM fin_period_lock
             WHERE org_id=$1 AND book_code='RSBU' AND period_id=$2 AND lock_status<>'OPEN'",
            bind![org, &posting[..7]],
        )
        .await?
        .is_empty()
    {
        return Err(conflict("posting period is closed"));
    }
    let currency = one(repo
        .data()
        .rows(
            "SELECT functional_currency FROM core_organization WHERE id=$1",
            bind![org],
        )
        .await?)?["functional_currency"]
        .parse()
        .map_err(invalid)?;
    let mut active = None;
    for row in repo
        .data()
        .rows(
            "SELECT content_sha256, pack_data_jcs
             FROM tax_pack_install
             WHERE tenant_id=$1 AND org_id=$2 AND status='ACTIVE' AND installed_at_ms<=$3",
            bind![ctx.tenant_id.as_str(), org, now],
        )
        .await?
    {
        let pack: PackData = serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?;
        if pack.catalog_attrs.contains_key("payroll_events") {
            let mut digest = [0; 32];
            hex::decode_to_slice(&row["content_sha256"], &mut digest).map_err(invalid)?;
            if active.replace((pack, digest)).is_some() {
                return Err(invalid("ambiguous active payroll pack"));
            }
        }
    }
    let (pack, digest) = active.ok_or_else(|| invalid("missing active payroll pack"))?;
    if statutory
        && p.get("packSha256")
            .is_some_and(|v| v != hex::encode(digest).as_str())
    {
        return Err(conflict("payroll pack version changed"));
    }
    let policy = repo
        .data()
        .rows(
            "SELECT policy_jcs
             FROM fin_statutory_policy_version
             WHERE org_id=$1 AND valid_from<=$2 AND recorded_at<=$3
             ORDER BY valid_from DESC, recorded_at DESC, id DESC LIMIT 1",
            bind![org, date.to_string(), now],
        )
        .await?;
    let policy = policy
        .first()
        .map(|r| serde_json::from_str(&r["policy_jcs"]))
        .transpose()
        .map_err(invalid)?
        .unwrap_or(Value::Null);
    let s = Scope {
        ctx,
        emp,
        currency,
        pack,
        digest,
        policy,
        handler,
    };
    let result = if tranche {
        tranche::post(repo, &s, p, &source, date, now).await?
    } else if settle {
        statutory_post::settle(repo, &s, &source, date, now).await?
    } else {
        revision::apply(repo, &s, p, &source, month, now).await?
    };
    Ok((result, true))
}
fn denied() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.authz.access_denied",
        "Payroll adjustment outside admitted scope",
    )
    .with_status(403)
}

/// The host verifies the envelope on admission. Bind the mode to the same org's
/// activated envelope and its paired, monotonically versioned verification records.
pub async fn require_slot(repo: &mut impl AdjustmentTransaction, org: &str) -> Result<()> {
    let rows = repo
        .data()
        .rows(
            "SELECT s.signed_envelope_jcs AS envelope, s.payload_sha256 AS digest, b.account_id
             FROM lic_org_scope_binding b
             JOIN lic_scope_state s ON b.scope_key=s.scope_key
             JOIN lic_clock_anchor c ON c.scope_key=s.scope_key
             JOIN lic_state l ON l.id=s.lic_state_id
             WHERE b.org_id=$1 AND NOT b.over_quota_demoted AND NOT s.tamper_detected AND NOT
               c.tamper_detected AND NOT l.tamper_detected AND
               c.envelope_seq=s.last_accepted_envelope_seq AND l.envelope_seq=c.envelope_seq AND
               l.payload_sha256=s.payload_sha256 AND l.signed_envelope_jcs=s.signed_envelope_jcs
               AND l.verification_state<>'UNVERIFIED_LOCKED' AND s.plane_a_state IN ('VALID',
               'EXPIRING_WARN', 'GRACE')",
            bind![org],
        )
        .await?;
    if let [r] = rows.as_slice() {
        let signed: Value = serde_json::from_str(&r["envelope"]).map_err(invalid)?;
        let payload = &signed["payload"];
        if payload["accountId"] == r["account_id"]
            && jcs_sha256_hex(payload).map_err(invalid)? == r["digest"]
            && payload["planeCTariffler"]["activeSlots"]
                .as_array()
                .is_some_and(|slots| slots.iter().any(|slot| slot == "conf:payroll_zup"))
        {
            return Ok(());
        }
    }
    Err(ProblemDetails::from_code(
        "aifina.lic.slot_payroll_zup_required",
        "Verified payroll configuration required",
    )
    .with_status(402))
}

impl Scope<'_> {
    fn plan(&self, op: Adjustment<'_>) -> Result<AdjustmentPlan> {
        let org = &self.ctx.org_id;
        let plan = self.handler.plan_adjustment(&AdjustmentSnapshot {
            org,
            employment: &self.emp,
            active_policy: (org, self.digest, &self.pack.catalog_attrs),
            operation: op,
        })?;
        if plan.pack_sha256 != self.digest {
            return Err(invalid("adjustment pack digest mismatch"));
        }
        Ok(plan)
    }
}

/// All storage operations in an adjustment borrow the admitted payroll writer.
pub trait AdjustmentTransaction {
    /// Host executing signed country-pack procedures.
    type Host: PackHost;
    /// True for local SQLite writers, false for server PostgreSQL writers.
    fn is_local_store(&self) -> bool;
    /// Country-pack host used for statutory payroll procedures.
    fn pack_host(&self) -> Self::Host;
    /// Canonical request digest used for replay and journal posting.
    fn request_hash(&self) -> &str;
    /// SQL adapter on the writer's existing connection.
    fn data(&mut self) -> impl TaxStorePort;
    /// Serialize with period close before checking the posting month.
    fn lock_period_close(&mut self) -> impl Future<Output = Result<()>>;
    /// Query payroll facts and apply register or journal mutations through the same writer.
    fn payroll(&mut self) -> impl PayrollRepo;
}
