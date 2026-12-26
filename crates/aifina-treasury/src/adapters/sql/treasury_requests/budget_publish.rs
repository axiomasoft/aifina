//! Versioned budget limit publication, idempotent replay, optimistic concurrency, and history reads.
use super::super::helpers::{encode, field, inaccessible, invalid, optional_row, query_text_rows};
use super::{TreasurySqlHost, budget, identity};
use crate::bdds_guard::LimitPolicy;
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex,
};
use aifina_ports::{DualDbSqlTx, SqlParam};
use serde::Deserialize;
use serde_json::{Value, json};

/// Supported schema contract version for budget revisioning commands and projections.
pub const SUPPORTED_BUDGET_SCHEMA_VERSION: i64 = 1;

const MAX_MINOR: i64 = 999_999_999_999_999;

fn conflict(code: &str, detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.to_string()).with_status(409)
}

fn policy_str(policy: LimitPolicy) -> &'static str {
    match policy {
        LimitPolicy::Signal => "SIGNAL",
        LimitPolicy::BlockingEscalate => "BLOCKING_ESCALATE",
    }
}

fn parse_period_month(month: &str) -> Result<(), ProblemDetails> {
    if month.len() != 7 || month.as_bytes().get(4) != Some(&b'-') {
        return Err(invalid("periodMonth must be YYYY-MM"));
    }
    BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    Ok(())
}

fn require_prefix(id: &PrefixedUlid, prefix: &str, label: &str) -> Result<(), ProblemDetails> {
    if !id.as_str().starts_with(prefix) {
        return Err(invalid(format!("{label} must use prefix {prefix}")));
    }
    Ok(())
}

fn is_direction_visible(ctx: &TenantCtx, direction_id: &str) -> bool {
    let raw = ctx.visible_direction_ids.trim();
    if raw == "*" {
        return true;
    }
    raw.split(',').map(str::trim).any(|d| d == direction_id)
}

fn validate_money_opt(
    currency: CurrencyCode,
    limit: Option<Money>,
    policy: Option<LimitPolicy>,
) -> Result<(Option<i64>, Option<&'static str>), ProblemDetails> {
    match (limit, policy) {
        (None, None) => Ok((None, None)),
        (Some(m), Some(p)) => {
            if m.minor < 0 || m.minor > MAX_MINOR || m.currency != currency {
                return Err(invalid(
                    "executionLimit must be nonnegative, within bounds, and match currency",
                ));
            }
            Ok((Some(m.minor), Some(policy_str(p))))
        }
        _ => Err(invalid(
            "executionLimit and executionPolicy must both be provided or both omitted",
        )),
    }
}

/// Request payload for versioned budget publication (`treasury.bdds_limit.publish`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishInput {
    id: PrefixedUlid,
    revision_id: PrefixedUlid,
    operation_id: PrefixedUlid,
    direction_id: PrefixedUlid,
    article_id: PrefixedUlid,
    period_month: String,
    period_start_day: BusinessDate,
    period_end_day: BusinessDate,
    limit: Money,
    policy: LimitPolicy,
    #[serde(default)]
    execution_limit: Option<Money>,
    #[serde(default)]
    execution_policy: Option<LimitPolicy>,
    basis_ref: String,
    expected_revision_no: Option<i64>,
    attempt_key: String,
    schema_version: i64,
    #[serde(default)]
    policy_epoch: Option<i64>,
}

/// Atomically publish a new immutable budget revision, advance the active link, and record the receipt.
pub(super) async fn publish(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let input: PublishInput = serde_json::from_str(raw).map_err(invalid)?;
    if input.schema_version != SUPPORTED_BUDGET_SCHEMA_VERSION {
        let detail = json!({
            "error": "unsupported_schema_version",
            "requestedSchemaVersion": input.schema_version,
            "supportedSchemaVersion": SUPPORTED_BUDGET_SCHEMA_VERSION,
            "writeAllowed": false,
            "actionPrompt": "Upgrade client or use supported schemaVersion=1 entry"
        });
        return Err(ProblemDetails::from_code(
            "aifina.treasury.unsupported_schema_version",
            detail.to_string(),
        )
        .with_status(426));
    }
    let author = identity(ctx)?;
    let attempt_key = input.attempt_key.trim();
    if attempt_key.len() < 8 || attempt_key.len() > 128 {
        return Err(invalid("attemptKey must be 8..=128 characters"));
    }
    let basis_ref = input.basis_ref.trim();
    if basis_ref.is_empty() {
        return Err(invalid("basisRef must not be empty"));
    }
    let policy_epoch = i64::try_from(ctx.policy_epoch).map_err(invalid)?;
    if policy_epoch < 1 {
        return Err(invalid("policyEpoch must be >= 1"));
    }
    if let Some(requested) = input.policy_epoch
        && requested != policy_epoch
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            json!({
                "requestedPolicyEpoch": requested,
                "currentPolicyEpoch": policy_epoch,
                "reason": "policyEpoch must match server TenantCtx.policy_epoch"
            })
            .to_string(),
        )
        .with_status(409));
    }
    require_prefix(&input.revision_id, "brv_", "revisionId")?;
    require_prefix(&input.operation_id, "bop_", "operationId")?;
    parse_period_month(&input.period_month)?;
    if !input
        .period_start_day
        .to_string()
        .starts_with(&input.period_month)
        || input.period_end_day <= input.period_start_day
    {
        return Err(invalid(
            "periodStartDay must fall in periodMonth and precede periodEndDay",
        ));
    }
    if input.limit.minor < 0 || input.limit.minor > MAX_MINOR {
        return Err(invalid("Budget ceiling must be between 0 and max minor"));
    }
    let (exec_minor, exec_policy) = validate_money_opt(
        input.limit.currency,
        input.execution_limit,
        input.execution_policy,
    )?;
    if input.expected_revision_no.is_some_and(|n| n < 1) {
        return Err(invalid("expectedRevisionNo must be >= 1 when present"));
    }

    let org = ctx.org_id.as_str();
    let id = input.id.as_str();
    let digest_hex = jcs_sha256_hex(&json!({
        "orgId": org,
        "limitId": id,
        "directionId": input.direction_id.as_str(),
        "articleId": input.article_id.as_str(),
        "periodMonth": input.period_month,
        "periodStartDay": input.period_start_day.to_string(),
        "periodEndDay": input.period_end_day.to_string(),
        "limit": input.limit,
        "policy": input.policy,
        "executionLimit": input.execution_limit,
        "executionPolicy": input.execution_policy,
        "basisRef": basis_ref,
        "expectedRevisionNo": input.expected_revision_no,
        "schemaVersion": input.schema_version,
    }))
    .map_err(invalid)?;
    let intent_digest = format!("sha256:{digest_hex}");

    if !is_direction_visible(ctx, input.direction_id.as_str()) {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "Direction is outside caller visibility",
        )
        .with_status(403));
    }

    let presence = query_text_rows(
        db,
        "SELECT a.id FROM ref_direction d JOIN ref_article a ON a.org_id=d.org_id
         WHERE d.org_id=$1 AND d.id=$2 AND a.id=$3 AND ($4 OR NOT a.is_sensitive)",
        vec![
            org.into(),
            input.direction_id.as_str().into(),
            input.article_id.as_str().into(),
            SqlParam::Bool(ctx.read_sensitive),
        ],
    )
    .await?;
    if presence.is_empty() {
        return Err(inaccessible());
    }

    db.lock_budget(org, id).await?;

    // Idempotent replay check before any mutation.
    if let Some(op_row) = optional_row(
        db,
        "SELECT intent_digest, outcome, result_jcs FROM trs_budget_operation_log WHERE org_id=$1 AND attempt_key=$2",
        vec![org.into(), attempt_key.into()],
    )
    .await?
    .map(|r| r.to_text_map())
    {
        if field(&op_row, "intent_digest")? != intent_digest {
            return Err(conflict(
                "aifina.idempotency.payload_mismatch",
                json!({
                    "attemptKey": attempt_key,
                    "reason": "attempt_key_reused_with_different_body"
                }),
            ));
        }
        let mut replayed: Value =
            serde_json::from_str(field(&op_row, "result_jcs")?).map_err(invalid)?;
        replayed["idempotencyReplayed"] = json!(true);
        return encode(&replayed);
    }

    let policy = policy_str(input.policy);
    let created = db
        .execute(
            "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
             VALUES ($1,$2,$3,$4,0,0,$5) ON CONFLICT DO NOTHING",
            vec![
                org.into(),
                id.into(),
                input.limit.currency.as_str().into(),
                input.limit.minor.into(),
                policy.into(),
            ],
        )
        .await?;
    let scope_period_month = if created == 1 {
        db.execute(
            "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES($1,$2,$3,$4,$5)",
            vec![
                org.into(),
                id.into(),
                input.direction_id.as_str().into(),
                input.article_id.as_str().into(),
                input.period_month.as_str().into(),
            ],
        )
        .await?;
        db.execute(
            "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
             VALUES($1,$2,$3,1,NULL,NULL,0,0,0,NULL,'VERIFIED',$4)",
            vec![
                id.into(),
                org.into(),
                input.limit.currency.as_str().into(),
                now.into(),
            ],
        )
        .await?;
        input.period_month.clone()
    } else {
        let existing = budget::locked(db, ctx, id).await?;
        let f = |k| field(&existing, k);
        if f("direction_id")? != input.direction_id.as_str()
            || f("article_id")? != input.article_id.as_str()
        {
            return Err(invalid(
                "Cannot move an existing budget line to another direction or article",
            ));
        }
        if f("currency_code")? != input.limit.currency.as_str() {
            return Err(invalid(
                "ERR_BUDGET_CURRENCY_MISMATCH: currency does not match budget line",
            ));
        }
        let anchored_month = f("period_month")?.to_owned();
        // Ensure a counter row exists for pre-0018 rows created without reserved balances.
        let ctr_exists = optional_row(
            db,
            "SELECT id FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
            vec![org.into(), id.into()],
        )
        .await?;
        if ctr_exists.is_none() {
            let legacy_res: i64 = f("reserved")?.parse().map_err(invalid)?;
            let legacy_done: i64 = f("consumed")?.parse().map_err(invalid)?;
            if legacy_res > 0 {
                db.execute(
                    "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
                     VALUES($1,$2,$3,1,NULL,NULL,NULL,NULL,NULL,$4,'UNSPLIT_LEGACY_HOLD',$5)",
                    vec![
                        id.into(),
                        org.into(),
                        input.limit.currency.as_str().into(),
                        legacy_res.into(),
                        now.into(),
                    ],
                )
                .await?;
            } else {
                db.execute(
                    "INSERT INTO trs_budget_counter(id,org_id,currency_code,schema_version,active_revision_id,active_revision_no,request_reserved_minor,execution_reserved_minor,executed_minor,legacy_unsplit_reserved_minor,split_status,updated_at_ms)
                     VALUES($1,$2,$3,1,NULL,NULL,0,0,$4,NULL,'VERIFIED',$5)",
                    vec![
                        id.into(),
                        org.into(),
                        input.limit.currency.as_str().into(),
                        legacy_done.into(),
                        now.into(),
                    ],
                )
                .await?;
            }
        }
        anchored_month
    };

    let ctr = optional_row(
        db,
        "SELECT split_status, active_revision_id, CAST(active_revision_no AS TEXT) AS active_revision_no
         FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), id.into()],
    )
    .await?
    .map(|r| r.to_text_map())
    .ok_or_else(inaccessible)?;

    if field(&ctr, "split_status")? == "UNSPLIT_LEGACY_HOLD" {
        return Err(conflict(
            "aifina.treasury.budget_unsplit_legacy_hold",
            json!({
                "limitId": id,
                "attemptKey": attempt_key,
                "reason": "Open legacy reserve must be provably split before publishing a revision"
            }),
        ));
    }

    let current_rev_no: Option<i64> = ctr
        .get("active_revision_no")
        .map(|s| s.parse())
        .transpose()
        .map_err(invalid)?;
    let current_rev_id = ctr.get("active_revision_id").cloned();

    if input.expected_revision_no != current_rev_no {
        let accepted = json!({
            "attemptKey": attempt_key,
            "expectedRevisionNo": input.expected_revision_no,
            "confirmedRevisionNo": current_rev_no,
            "activeRevisionId": current_rev_id,
            "limitId": id,
            "result": "conflict",
            "effects": 0
        });
        return Err(conflict(
            "aifina.treasury.budget_revision_conflict",
            accepted,
        ));
    }

    let next_rev_no = current_rev_no.unwrap_or(0) + 1;
    let rev_id = input.revision_id.as_str();
    let op_id = input.operation_id.as_str();

    db.execute(
        "INSERT INTO trs_budget_revision(
            id,org_id,limit_id,revision_no,schema_version,period_month,period_start_day,period_end_day,
            currency_code,plan_limit_minor,execution_limit_minor,policy,execution_policy,
            author_principal_id,basis_ref,policy_epoch,attempt_key,intent_digest,published_at_ms
         ) VALUES($1,$2,$3,$4,1,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)",
        vec![
            rev_id.into(),
            org.into(),
            id.into(),
            next_rev_no.into(),
            input.period_month.as_str().into(),
            input.period_start_day.to_string().into(),
            input.period_end_day.to_string().into(),
            input.limit.currency.as_str().into(),
            input.limit.minor.into(),
            SqlParam::OptInt(exec_minor),
            policy.into(),
            SqlParam::OptText(exec_policy.map(str::to_owned)),
            author.as_str().into(),
            basis_ref.into(),
            policy_epoch.into(),
            attempt_key.into(),
            intent_digest.as_str().into(),
            now.into(),
        ],
    )
    .await?;

    db.execute(
        "UPDATE trs_budget_counter SET active_revision_id=$3, active_revision_no=$4, updated_at_ms=$5 WHERE org_id=$1 AND id=$2",
        vec![org.into(), id.into(), rev_id.into(), next_rev_no.into(), now.into()],
    )
    .await?;

    // Keep the legacy projection aligned ONLY for its anchored period_month so
    // publishing a subsequent month (e.g. Jan v2) never overwrites Dec v1.
    if created == 0 && input.period_month == scope_period_month {
        db.execute(
            "UPDATE trs_bdds_limit SET limit_minor=$3, policy=$4 WHERE org_id=$1 AND id=$2",
            vec![
                org.into(),
                id.into(),
                input.limit.minor.into(),
                policy.into(),
            ],
        )
        .await?;
    }

    let receipt = json!({
        "contractVersion": "1",
        "schemaVersion": SUPPORTED_BUDGET_SCHEMA_VERSION,
        "orgId": org,
        "aggregateId": id,
        "limitId": id,
        "revisionId": rev_id,
        "revisionNo": next_rev_no,
        "previousRevisionNo": current_rev_no,
        "periodMonth": input.period_month,
        "periodStartDay": input.period_start_day.to_string(),
        "periodEndDay": input.period_end_day.to_string(),
        "planLimit": input.limit,
        "policy": input.policy,
        "executionLimit": input.execution_limit,
        "executionPolicy": input.execution_policy,
        "authorPrincipalId": author.as_str(),
        "basisRef": basis_ref,
        "policyEpoch": policy_epoch,
        "attemptKey": attempt_key,
        "intentDigest": intent_digest,
        "result": "published",
        "effects": 1,
        "idempotencyReplayed": false
    });
    let result_jcs = encode(&receipt)?;

    db.execute(
        "INSERT INTO trs_budget_operation_log(
            id,org_id,limit_id,schema_version,attempt_key,intent_digest,operation_kind,
            revision_id,expected_revision_no,confirmed_revision_no,outcome,request_id,
            actor_principal_id,policy_epoch,result_jcs,recorded_at_ms
         ) VALUES($1,$2,$3,1,$4,$5,'PUBLISH_REVISION',$6,$7,$8,'APPLIED',NULL,$9,$10,$11,$12)",
        vec![
            op_id.into(),
            org.into(),
            id.into(),
            attempt_key.into(),
            intent_digest.as_str().into(),
            rev_id.into(),
            SqlParam::OptInt(input.expected_revision_no),
            SqlParam::OptInt(Some(next_rev_no)),
            author.as_str().into(),
            policy_epoch.into(),
            result_jcs.as_str().into(),
            now.into(),
        ],
    )
    .await?;

    Ok(result_jcs)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoryFilter {
    limit_id: PrefixedUlid,
    #[serde(default)]
    schema_version: Option<i64>,
    #[serde(default)]
    period_month: Option<String>,
    #[serde(default)]
    confirmed_fact: Option<Money>,
}

/// Read version history, active pointer, split counters, and optional period plan-vs-fact variance.
pub(super) async fn history(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let filter: HistoryFilter = serde_json::from_str(filters).map_err(invalid)?;
    if let Some(v) = filter.schema_version
        && v != SUPPORTED_BUDGET_SCHEMA_VERSION
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.unsupported_schema_version",
            "Unsupported budget schemaVersion",
        )
        .with_status(426));
    }
    let id = filter.limit_id.as_str();
    let mut args = budget::scope_args(ctx);
    args.push(id.into());
    let head_sql = format!(
        "{} SELECT l.id,l.currency_code,c.split_status,c.active_revision_id,
         CAST(c.schema_version AS TEXT) AS schema_version,
         CAST(c.active_revision_no AS TEXT) AS active_revision_no,
         CAST(c.request_reserved_minor AS TEXT) AS request_reserved_minor,
         CAST(c.execution_reserved_minor AS TEXT) AS execution_reserved_minor,
         CAST(c.executed_minor AS TEXT) AS executed_minor,
         CAST(c.legacy_unsplit_reserved_minor AS TEXT) AS legacy_unsplit_reserved_minor
         FROM trs_bdds_limit l
         JOIN visible v ON v.org_id=l.org_id AND v.id=l.id
         LEFT JOIN trs_budget_counter c ON c.org_id=l.org_id AND c.id=l.id
         WHERE l.id=$4",
        budget::VISIBLE
    );
    let head = optional_row(db, &head_sql, args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(inaccessible)?;
    let currency: CurrencyCode = field(&head, "currency_code")?.parse().map_err(invalid)?;
    let opt_money = |k: &str| -> Result<Option<Money>, ProblemDetails> {
        head.get(k)
            .map(|v| {
                let minor: i64 = v.parse().map_err(invalid)?;
                Money::new(minor, currency).map_err(invalid)
            })
            .transpose()
    };

    let mut rev_args = budget::scope_args(ctx);
    rev_args.push(id.into());
    let revs_sql = format!(
        "{} SELECT r.id,CAST(r.revision_no AS TEXT) AS revision_no,r.period_month,
         r.period_start_day,r.period_end_day,r.currency_code,
         CAST(r.plan_limit_minor AS TEXT) AS plan_limit_minor,
         CAST(r.execution_limit_minor AS TEXT) AS execution_limit_minor,
         r.policy,r.execution_policy,r.author_principal_id,r.basis_ref,
         CAST(r.policy_epoch AS TEXT) AS policy_epoch,r.attempt_key,
         CAST(r.published_at_ms AS TEXT) AS published_at_ms
         FROM trs_budget_revision r
         JOIN visible v ON v.org_id=r.org_id AND v.id=r.limit_id
         WHERE r.limit_id=$4 ORDER BY r.revision_no ASC",
        budget::VISIBLE
    );
    let rev_rows = query_text_rows(db, &revs_sql, rev_args).await?;
    let mut revisions = Vec::with_capacity(rev_rows.len());
    for r in rev_rows {
        let plan_minor: i64 = field(&r, "plan_limit_minor")?.parse().map_err(invalid)?;
        let exec_limit = r
            .get("execution_limit_minor")
            .map(|v| Money::new(v.parse().map_err(invalid)?, currency).map_err(invalid))
            .transpose()?;
        revisions.push(json!({
            "revisionId": field(&r, "id")?,
            "revisionNo": field(&r, "revision_no")?.parse::<i64>().map_err(invalid)?,
            "periodMonth": field(&r, "period_month")?,
            "periodStartDay": field(&r, "period_start_day")?,
            "periodEndDay": field(&r, "period_end_day")?,
            "planLimit": Money::new(plan_minor, currency).map_err(invalid)?,
            "executionLimit": exec_limit,
            "policy": field(&r, "policy")?,
            "executionPolicy": r.get("execution_policy"),
            "authorPrincipalId": field(&r, "author_principal_id")?,
            "basisRef": field(&r, "basis_ref")?,
            "policyEpoch": field(&r, "policy_epoch")?.parse::<i64>().map_err(invalid)?,
            "attemptKey": field(&r, "attempt_key")?,
            "publishedAtMs": field(&r, "published_at_ms")?.parse::<i64>().map_err(invalid)?,
        }));
    }

    let mut op_args = budget::scope_args(ctx);
    op_args.push(id.into());
    let ops_sql = format!(
        "{} SELECT o.id,o.attempt_key,o.intent_digest,o.operation_kind,o.revision_id,
         CAST(o.expected_revision_no AS TEXT) AS expected_revision_no,
         CAST(o.confirmed_revision_no AS TEXT) AS confirmed_revision_no,
         o.outcome,o.request_id,o.actor_principal_id,
         CAST(o.policy_epoch AS TEXT) AS policy_epoch,
         CAST(o.recorded_at_ms AS TEXT) AS recorded_at_ms
         FROM trs_budget_operation_log o
         JOIN visible v ON v.org_id=o.org_id AND v.id=o.limit_id
         WHERE o.limit_id=$4 ORDER BY o.recorded_at_ms ASC, o.id ASC",
        budget::VISIBLE
    );
    let mut operations = Vec::new();
    for o in query_text_rows(db, &ops_sql, op_args).await? {
        operations.push(json!({
            "operationId": field(&o, "id")?,
            "attemptKey": field(&o, "attempt_key")?,
            "intentDigest": field(&o, "intent_digest")?,
            "operationKind": field(&o, "operation_kind")?,
            "revisionId": o.get("revision_id"),
            "expectedRevisionNo": o.get("expected_revision_no").map(|s| s.parse::<i64>()).transpose().map_err(invalid)?,
            "confirmedRevisionNo": o.get("confirmed_revision_no").map(|s| s.parse::<i64>()).transpose().map_err(invalid)?,
            "outcome": field(&o, "outcome")?,
            "requestId": o.get("request_id"),
            "actorPrincipalId": field(&o, "actor_principal_id")?,
            "policyEpoch": field(&o, "policy_epoch")?.parse::<i64>().map_err(invalid)?,
            "recordedAtMs": field(&o, "recorded_at_ms")?.parse::<i64>().map_err(invalid)?,
        }));
    }

    let plan_fact = if let Some(month) = filter.period_month.as_deref() {
        Some(plan_fact_for_period(db, ctx, &filter.limit_id, month, filter.confirmed_fact).await?)
    } else {
        None
    };

    encode(&json!({
        "schemaVersion": SUPPORTED_BUDGET_SCHEMA_VERSION,
        "limitId": id,
        "currency": currency,
        "splitStatus": head.get("split_status"),
        "activeRevisionId": head.get("active_revision_id"),
        "activeRevisionNo": head.get("active_revision_no").map(|s| s.parse::<i64>()).transpose().map_err(invalid)?,
        "counters": {
            "requestReserved": opt_money("request_reserved_minor")?,
            "executionReserved": opt_money("execution_reserved_minor")?,
            "executed": opt_money("executed_minor")?,
            "legacyUnsplitReserved": opt_money("legacy_unsplit_reserved_minor")?,
        },
        "revisions": revisions,
        "operations": operations,
        "planFact": plan_fact,
    }))
}

/// Compute `fact - plan` for the latest immutable revision of a specific period month.
/// Returns `plan: null, variance: null` when no revision has been published for that period.
pub async fn plan_fact_for_period(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    limit_id: &PrefixedUlid,
    period_month: &str,
    confirmed_fact: Option<Money>,
) -> Result<Value, ProblemDetails> {
    parse_period_month(period_month)?;
    let mut args = budget::scope_args(ctx);
    args.push(limit_id.as_str().into());
    args.push(period_month.into());
    let sql = format!(
        "{} SELECT r.id,CAST(r.revision_no AS TEXT) AS revision_no,r.currency_code,
         CAST(r.plan_limit_minor AS TEXT) AS plan_limit_minor,r.author_principal_id,r.basis_ref
         FROM trs_budget_revision r
         JOIN visible v ON v.org_id=r.org_id AND v.id=r.limit_id
         WHERE r.limit_id=$4 AND r.period_month=$5
         ORDER BY r.revision_no DESC LIMIT 1",
        budget::VISIBLE
    );
    let Some(row) = optional_row(db, &sql, args).await?.map(|r| r.to_text_map()) else {
        return Ok(json!({
            "periodMonth": period_month,
            "revisionId": Value::Null,
            "revisionNo": Value::Null,
            "plan": Value::Null,
            "fact": confirmed_fact,
            "factMinusPlan": Value::Null,
        }));
    };
    let currency: CurrencyCode = field(&row, "currency_code")?.parse().map_err(invalid)?;
    let plan = Money::new(
        field(&row, "plan_limit_minor")?.parse().map_err(invalid)?,
        currency,
    )
    .map_err(invalid)?;
    let variance = if let Some(fact) = confirmed_fact {
        if fact.currency != currency {
            return Err(invalid(
                "ERR_BUDGET_CURRENCY_MISMATCH: fact currency does not match plan",
            ));
        }
        Some(fact.checked_sub(plan).map_err(invalid)?)
    } else {
        None
    };
    Ok(json!({
        "periodMonth": period_month,
        "revisionId": field(&row, "id")?,
        "revisionNo": field(&row, "revision_no")?.parse::<i64>().map_err(invalid)?,
        "authorPrincipalId": field(&row, "author_principal_id")?,
        "basisRef": field(&row, "basis_ref")?,
        "plan": plan,
        "fact": confirmed_fact,
        "factMinusPlan": variance,
    }))
}
