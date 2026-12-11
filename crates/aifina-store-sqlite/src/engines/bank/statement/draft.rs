//! Draft-only classification. Trusted statement fields never come from the model.
use super::*;
use crate::engines::bank::storage::encode_value;
use aifina_authz::PiiScrubber;
use aifina_core::DocumentId;
use aifina_treasury::categorizer::{
    rule_engine::{Category, RuleFacts},
    tainted_ai::TaintedAiCategorizer,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Categorize {
    tx_id: PaymentId,
}

pub(crate) async fn categorize(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cmd: Categorize = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let tx = cmd.tx_id.as_str();
    db.lock(org, tx).await?;
    crate::engines::bank::treasury_shield::admitted(db, ctx, tx).await?;
    let prior=db.rows("SELECT id,proposed_fields FROM doc_draft_entry WHERE org_id=$1 AND source='BANK_STATEMENT' AND deal_fingerprint=$2",vec![org.into(),tx.into()]).await?;
    if let Some(r) = prior.first() {
        let fields: serde_json::Value =
            serde_json::from_str(&r["proposed_fields"]).map_err(invalid)?;
        return encode_value(&serde_json::json!({"aggregateId":r["id"],"draft":fields}));
    }
    let source = Source::load(db, ctx, tx).await?;
    let code = match source.decision(ctx)? {
        Decision::Rule(code) => serde_json::json!(code),
        Decision::Model(prompt) => serde_json::json!(super::model::accepted(&prompt)?),
    };
    let fields = serde_json::json!({"statementTxId":source.row.id,"bankAccountId":source.row.scope.account,"accountCode":code,"sourceEntry":source.row.entry});
    let id = DocumentId::generate();
    db.execute("INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) VALUES($1,$2,$3,'DRAFT','BANK_STATEMENT',$4,1,$5,FALSE)",vec![org.into(),id.as_str().into(),now.into(),encode_value(&fields)?.into(),tx.into()]).await?;
    encode_value(&serde_json::json!({"aggregateId":id,"draft":fields}))
}

struct Source {
    row: aifina_treasury::dedup::StatementRow,
    allowed: Vec<String>,
    custom: Option<usize>,
}
enum Decision<'a> {
    Rule(&'a str),
    Model(TaintedAiCategorizer<'a>),
}
impl Source {
    async fn load(
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        tx: &str,
    ) -> Result<Self, ProblemDetails> {
        let org = ctx.org_id.as_str();
        let row = rows::load(db, ctx, "AND id=$2", vec![org.into(), tx.into()])
            .await?
            .pop()
            .ok_or_else(|| invalid("unknown transaction"))?;
        if row.expired || row.journal_entry_id.is_some() {
            return Err(invalid("transaction ineligible for a draft"));
        }
        let entry = &row.entry;
        let date = entry.booking_date.to_string();
        let predicate =
            encode_value(&serde_json::json!({"counterpartyInn":entry.counterparty_inn}))?;
        let rows = db
            .rows(
                "SELECT DISTINCT code, CASE WHEN code=(
            SELECT account_code FROM bnk_cat_rule WHERE org_id=$1 AND predicate_jcs=$3
            AND priority=60 ORDER BY rule_code LIMIT 1) THEN '1' END AS matched
            FROM fin_account WHERE org_id=$1 AND book_scope IN ('RSBU','SHARED')
            AND opened_on<=$2 AND (closed_on IS NULL OR closed_on>$2) ORDER BY code",
                vec![org.into(), date.into(), predicate.into()],
            )
            .await?;
        let custom = rows
            .iter()
            .position(|r| !entry.counterparty_inn.is_empty() && r.contains_key("matched"));
        let allowed = rows
            .into_iter()
            .map(|mut r| {
                r.remove("code")
                    .ok_or_else(|| invalid("missing account code"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            row,
            custom,
            allowed,
        })
    }
    fn decision(&self, ctx: &TenantCtx) -> Result<Decision<'_>, ProblemDetails> {
        let entry = &self.row.entry;
        let facts = RuleFacts {
            custom_account: self.custom.map(|i| self.allowed[i].as_str()),
            ..Default::default()
        };
        let mut scrubber = PiiScrubber::new(ctx.session_id.clone(), &[&entry.counterparty_name])?;
        match TaintedAiCategorizer::prepare(entry, &facts, &self.allowed, &mut scrubber) {
            Err(Category::Account(_, code)) => Ok(Decision::Rule(code)),
            Err(_) => Err(invalid("transaction ineligible for classification")),
            Ok(prompt) => Ok(Decision::Model(prompt)),
        }
    }
}

pub(crate) async fn preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let cmd: Categorize = serde_json::from_str(raw).map_err(invalid)?;
    crate::engines::bank::treasury_shield::admitted(db, ctx, cmd.tx_id.as_str()).await?;
    let source = Source::load(db, ctx, cmd.tx_id.as_str()).await?;
    match source.decision(ctx)? {
        Decision::Rule(_) => Ok("null".into()),
        Decision::Model(prompt) => encode(&prompt),
    }
}
