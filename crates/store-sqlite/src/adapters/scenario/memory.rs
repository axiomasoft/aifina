//! One statement snapshot for the lexical and optional semantic channels.
use super::*;
use aifina_core::PartyId;
use aifina_ports::{scenario::CategorizationMemory, sql::SqlCell};
use aifina_treasury::categorization_memory::{Embedding, TenantCategorizationMemoryRrf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Lookup {
    pub account_id: PrefixedUlid,
    pub party_id: PartyId,
    pub purpose: String,
    pub embedding: Option<Embedding>,
}

type Candidate = (CategorizationMemory, Option<i64>);

impl Lookup {
    pub(super) async fn candidates<D: ScenarioJournal>(
        &self,
        db: &mut D,
        ctx: &TenantCtx,
        lock: bool,
    ) -> Result<Vec<Candidate>, ProblemDetails> {
        let mut args = bind![ctx.org_id.as_str(), self.account_id.as_str()];
        let (projection, join) = if let Some(vector) = &self.embedding {
            let values = vector.projection().map_err(invalid)?;
            if D::PG {
                let ready = db.query_rows(
                    "SELECT 1 WHERE to_regclass('public.org_categorization_embedding') IS NOT NULL",
                    vec![],
                ).await?;
                if ready.is_empty() {
                    return Err(ProblemDetails::from_code(
                        "aifina.scenario.embedding_unavailable",
                        "Install pgvector and run data-plane migrations",
                    )
                    .with_status(503));
                }
                args.push(canonicalize_jcs_string(values).map_err(invalid)?.into());
            }
            (
                D::SIMILARITY,
                "LEFT JOIN org_categorization_embedding e ON (e.org_id,e.id)=(m.org_id,m.id)",
            )
        } else {
            ("CAST(NULL AS BIGINT)", "")
        };
        // Preserve the narrow lock set of signed plans without embeddings.
        let filter = if lock && self.embedding.is_none() {
            args.extend(bind![self.party_id.as_str(), self.purpose.as_str()]);
            " AND (m.party_id=$3 OR m.purpose_key=$4)"
        } else {
            ""
        };
        let share = if D::PG && lock { " FOR SHARE OF m" } else { "" };
        // Native readers already hold a snapshot. Page the BLOBs by key so
        // only a bounded batch of projections is resident during the scan.
        let scan = !D::PG && self.embedding.is_some();
        let page = if scan {
            " AND m.id>$3 ORDER BY m.id LIMIT 128"
        } else {
            ""
        };
        let sql = format!(
            "SELECT m.id,m.party_id,m.category,m.purpose_key,m.confirmed_count,
             {projection} AS evidence FROM org_categorization_memory m {join}
             WHERE m.org_id=$1 AND m.account_id=$2 AND m.confirmed_count>0{filter}{page}{share}"
        );
        let mut candidates = Vec::new();
        let mut cursor = String::new();
        loop {
            let mut params = args.clone();
            if scan {
                params.push(cursor.into());
            }
            let rows = db.query_rows(&sql, params).await?;
            let more = scan && rows.len() == 128;
            cursor = match rows.last() {
                Some(r) if more => r.s("id")?,
                _ => String::new(),
            };
            for r in rows {
                let dot = match (r.0.get("evidence"), &self.embedding) {
                    (None, _) => None,
                    (Some(SqlCell::Int(score)), _) if D::PG => Some(*score),
                    (Some(SqlCell::Blob(bytes)), Some(query)) => {
                        Some(query.similarity(bytes).map_err(invalid)?)
                    }
                    _ => return Err(invalid("unexpected embedding representation")),
                };
                let row = CategorizationMemory {
                    org_id: ctx.org_id.clone(),
                    account_id: self.account_id.clone(),
                    party_id: r.text("party_id")?.parse().map_err(invalid)?,
                    category: r.s("category")?,
                    purpose_key: r.s("purpose_key")?,
                    confirmed_count: u32::try_from(r.i("confirmed_count")?).map_err(invalid)?,
                };
                candidates.push((row, dot));
            }
            if !more {
                return Ok(candidates);
            }
        }
    }

    pub(super) fn rank<'a>(&self, ctx: &TenantCtx, rows: &'a [Candidate]) -> Vec<(&'a str, i64)> {
        TenantCategorizationMemoryRrf::hybrid(
            &ctx.org_id,
            &self.account_id,
            &self.party_id,
            &self.purpose,
            rows.iter().map(|(row, dot)| (row, *dot)),
        )
    }
}

pub(super) async fn read(
    db: &mut impl ScenarioJournal,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    let lookup: Lookup = serde_json::from_str(raw).map_err(invalid)?;
    let rows = lookup.candidates(db, ctx, false).await?;
    let categories: Vec<_> = lookup
        .rank(ctx, &rows)
        .into_iter()
        .map(|(category, score)| json!({"category":category,"score":score}))
        .collect();
    Ok(QueryPage {
        data: json!({"categories":categories}),
        next_cursor: None,
    })
}
