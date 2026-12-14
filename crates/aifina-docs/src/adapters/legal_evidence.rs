//! Dated legal and counterparty projections on the caller's verified snapshot.
use super::hitl::{denied, invalid};
use crate::legal_rag::{LegalAsOf, sources::LegalSources};
use aifina_core::{BusinessDate, PartyId, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, QueryPage, QueryRequest};
use aifina_tax::adapters::dispatch::authorize;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;

/// Signed archive import.
pub const IMPORT: &str = "legal.sources.import";
/// Collect fresh evidence and seal the dossier.
pub const REFRESH: &str = "party.diligence.refresh";
/// Dated original source cards.
pub const SEARCH: &str = "legal.sources.search";
/// Organization-owned dossier and decision.
pub const CHECK: &str = "party.diligence.latest";
/// Restricted CRM projection.
pub const SUMMARY: &str = "party.diligence.summary";
/// Internal idempotency lookup before an external registry call.
pub const REQUEST: &str = "party.diligence.request";

/// Registered write capabilities.
pub fn command_ability(k: &str) -> Option<&'static str> {
    match k {
        IMPORT => Some("tax.regcontent.manage"),
        REFRESH => Some("org.party.upsert"),
        _ => None,
    }
}
/// Registered read capabilities.
pub fn query_ability(k: &str) -> Option<&'static str> {
    match k {
        SEARCH => Some("tax.register.read"),
        CHECK | SUMMARY => Some("org.party.read"),
        REQUEST => command_ability(REFRESH),
        _ => None,
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    economic_date: BusinessDate,
    knowledge_date: Option<BusinessDate>,
}
async fn dated<T: DeserializeOwned>(
    db: &mut impl DualDbSqlTx,
    table: &str,
    q: &Search,
) -> Result<Vec<T>, ProblemDetails> {
    let sql = format!(
        "SELECT evidence FROM {table} WHERE valid_from <= $1 AND (valid_to IS NULL OR valid_to > $1) AND ($2='' OR published_at <= $2)"
    );
    db.query_rows(
        &sql,
        vec![
            q.economic_date.to_string().into(),
            q.knowledge_date
                .map(|d| d.to_string())
                .unwrap_or_default()
                .into(),
        ],
    )
    .await?
    .iter()
    .map(|r| serde_json::from_str(r.text("evidence")?).map_err(invalid))
    .collect()
}
/// Evaluate on one consistent tenant snapshot.
pub async fn query(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: QueryRequest,
    local: bool,
) -> Result<QueryPage, ProblemDetails> {
    authorize(ctx, query_ability(&q.view_key), local)?;
    db.verify_org(ctx).await?;
    let data = if q.view_key == SEARCH {
        let s: Search = serde_json::from_value(q.filters).map_err(invalid)?;
        let corpus = LegalSources {
            revisions: dated(db, "kk_legal_doc_r0", &s).await?,
            norms: dated(db, "kk_legal_norm_r1", &s).await?,
            headings: dated(db, "kk_legal_toc_r2", &s).await?,
            edges: dated(db, "kk_legal_cross_ref_edges", &s).await?,
        };
        serde_json::to_value(corpus.search(
            LegalAsOf {
                economic_date: s.economic_date,
                knowledge_date: s.knowledge_date,
            },
            &s.query,
            usize::try_from(q.limit.clamp(1, 20)).map_err(invalid)?,
            ctx.session_id.clone(),
        )?)
        .map_err(invalid)?
    } else {
        let party =
            PartyId::parse(q.filters["party_id"].as_str().unwrap_or("")).map_err(invalid)?;
        let org = ctx.org_id.as_str();
        if q.view_key == REQUEST {
            let key = q.filters["key"].as_str().ok_or_else(denied)?;
            let digest = q.filters["digest"].as_str().ok_or_else(denied)?;
            let rows=db.query_rows("SELECT request_digest FROM pty_due_diligence_check WHERE org_id=$1 AND request_key=$2",vec![org.into(),key.into()]).await?;
            if rows
                .first()
                .map(|r| r.text("request_digest"))
                .transpose()?
                .is_some_and(|value| value != digest)
            {
                return Err(ProblemDetails::from_code(
                    "aifina.idempotency.payload_mismatch",
                    "Conflicting check request",
                )
                .with_status(409));
            }
            if db
                .query_rows(
                    "SELECT id FROM party_party WHERE org_id=$1 AND id=$2",
                    vec![org.into(), party.as_str().into()],
                )
                .await?
                .is_empty()
            {
                return Err(denied());
            }
            json!({"completed":!rows.is_empty()})
        } else {
            let rows=db.query_rows("SELECT id,checked_on,disposition,CAST(score AS TEXT) AS score,dossier_ref FROM pty_due_diligence_check WHERE org_id=$1 AND party_id=$2 ORDER BY checked_on DESC,id DESC LIMIT 1",vec![org.into(),party.as_str().into()]).await?;
            if let Some(r) = rows.first() {
                let mut result = json!({"partyId":party,"checkedOn":r.text("checked_on")?,"disposition":r.text("disposition")?});
                if q.view_key == CHECK {
                    result["score"] = json!(r.text("score")?.parse::<u8>().map_err(invalid)?);
                    result["dossierRef"] = json!(r.text("dossier_ref")?);
                    result["checkId"] = json!(r.text("id")?);
                }
                result
            } else {
                json!({"partyId":party,"disposition":"Incomplete"})
            }
        }
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
