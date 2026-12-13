//! Persist scope and lock the budget row before reading mutable balances.
use super::super::helpers::{
    Row, encode, inaccessible, invalid, money, optional_row, query_text_rows,
};
use super::TreasurySqlHost;
use crate::bdds_guard::{BddsBudgetGuard, LimitPolicy};
use aifina_core::{BusinessDate, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::SqlParam;
use serde::Deserialize;
use serde_json::json;

pub(super) const VISIBLE: &str = "WITH visible AS (
    SELECT s.org_id,s.id,s.direction_id,s.article_id,s.period_month FROM trs_budget_scope s
    JOIN ref_article a ON a.org_id=s.org_id AND a.id=s.article_id
    WHERE s.org_id=$1 AND ($3 OR NOT a.is_sensitive)
    AND ($2='*' OR replace(',' || $2 || ',', ',' || s.direction_id || ',', '') <> ',' || $2 || ',')
)";

pub(super) fn scope_args(ctx: &TenantCtx) -> Vec<SqlParam> {
    vec![
        ctx.org_id.as_str().into(),
        ctx.visible_direction_ids
            .split(',')
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(",")
            .into(),
        SqlParam::Bool(ctx.read_sensitive),
    ]
}

pub(super) const BALANCES: &str = "SELECT l.org_id,l.id,v.direction_id,v.article_id,v.period_month,l.policy,l.currency_code,
    CAST(l.limit_minor AS TEXT) AS ceiling,CAST(l.reserved_minor AS TEXT) AS reserved,CAST(l.consumed_minor AS TEXT) AS consumed
    FROM trs_bdds_limit l JOIN visible v ON v.org_id=l.org_id AND v.id=l.id";

pub(super) async fn locked(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    id: &str,
) -> Result<Row, ProblemDetails> {
    db.lock_budget(ctx.org_id.as_str(), id).await?;
    let mut args = scope_args(ctx);
    args.push(id.into());
    optional_row(db, &format!("{VISIBLE} {BALANCES} WHERE l.id=$4"), args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(inaccessible)
}

pub(super) fn guard(ctx: &TenantCtx, row: &Row) -> Result<BddsBudgetGuard, ProblemDetails> {
    BddsBudgetGuard::new(
        ctx.org_id.clone(),
        super::super::helpers::field(row, "id")?
            .parse()
            .map_err(invalid)?,
        money(row, "ceiling")?,
        money(row, "reserved")?,
        money(row, "consumed")?,
        serde_json::from_value(json!(super::super::helpers::field(row, "policy")?))
            .map_err(invalid)?,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Limit {
    id: PrefixedUlid,
    direction_id: PrefixedUlid,
    article_id: PrefixedUlid,
    period_month: String,
    limit: Money,
    policy: LimitPolicy,
}

pub(super) async fn manage(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let line: Limit = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let id = line.id.as_str();
    BusinessDate::parse(&format!("{}-01", line.period_month)).map_err(invalid)?;
    if line.limit.minor < 0 {
        return Err(invalid("Budget ceiling must be nonnegative"));
    }
    let presence = query_text_rows(
        db,
        "SELECT a.id FROM ref_direction d JOIN ref_article a ON a.org_id=d.org_id
         WHERE d.org_id=$1 AND d.id=$2 AND a.id=$3 AND ($4 OR NOT a.is_sensitive)",
        vec![
            org.into(),
            line.direction_id.as_str().into(),
            line.article_id.as_str().into(),
            SqlParam::Bool(ctx.read_sensitive),
        ],
    )
    .await?;
    if presence.is_empty() {
        return Err(inaccessible());
    }
    let policy = match line.policy {
        LimitPolicy::Signal => "SIGNAL",
        LimitPolicy::BlockingEscalate => "BLOCKING_ESCALATE",
    };
    let args = vec![
        org.into(),
        id.into(),
        line.limit.currency.as_str().into(),
        line.limit.minor.into(),
        policy.into(),
    ];
    // The primary key is the only unique key. Naming its columns as an
    // arbiter requires SELECT visibility on PG before the scope exists.
    let created = db
        .execute(
            "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
             VALUES ($1,$2,$3,$4,0,0,$5) ON CONFLICT DO NOTHING",
            args,
        )
        .await?;
    if created == 1 {
        db.execute(
            "INSERT INTO trs_budget_scope(org_id,id,direction_id,article_id,period_month) VALUES($1,$2,$3,$4,$5)",
            vec![
                org.into(),
                id.into(),
                line.direction_id.as_str().into(),
                line.article_id.as_str().into(),
                line.period_month.into(),
            ],
        )
        .await?;
    } else {
        let existing = locked(db, ctx, id).await?;
        let f = |k| super::super::helpers::field(&existing, k);
        if f("direction_id")? != line.direction_id.as_str()
            || f("article_id")? != line.article_id.as_str()
            || f("period_month")? != line.period_month
            || f("currency_code")? != line.limit.currency.as_str()
        {
            return Err(invalid("Cannot move an existing budget line"));
        }
        db.execute(
            "UPDATE trs_bdds_limit SET limit_minor=$3,policy=$4 WHERE org_id=$1 AND id=$2",
            vec![
                org.into(),
                id.into(),
                line.limit.minor.into(),
                policy.into(),
            ],
        )
        .await?;
    }
    encode(&json!({"aggregateId":id,"limit":line.limit}))
}
