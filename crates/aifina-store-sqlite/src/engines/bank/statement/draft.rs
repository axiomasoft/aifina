//! Draft-only classification. Trusted statement fields never come from the model.
use super::*;
use crate::engines::bank::{
    ru_categorizer_rules as policy,
    storage::{encode_value, optional_row},
    treasury_shield,
};
use aifina_authz::PiiScrubber;
use aifina_core::DocumentId;
use aifina_parties::domain::BankAccountRef;
use aifina_treasury::{
    categorizer::{
        rule_engine::{Category, RuleFacts},
        tainted_ai::TaintedAiCategorizer,
    },
    dedup::StatementRow,
};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Categorize {
    tx_id: PaymentId,
    #[serde(default)]
    proposed_account_code: Option<String>,
}

/// Persisted draft link for a bank statement transaction.
pub(super) struct DraftLink {
    pub(super) draft_id: DocumentId,
    pub(super) status: String,
    pub(super) revision: i64,
    pub(super) journal_entry_id: Option<String>,
    pub(super) proposed_fields: Value,
}

/// Read the unique `BANK_STATEMENT` draft linked to `tx`, failing closed on duplicates.
pub(super) async fn read_draft_link(
    db: &mut impl TaxStorePort,
    org: &str,
    tx: &str,
) -> Result<Option<DraftLink>, ProblemDetails> {
    let rows = db
        .rows(
            "SELECT id,status,CAST(revision AS TEXT) AS revision,journal_entry_id,proposed_fields
             FROM doc_draft_entry
             WHERE org_id=$1 AND source='BANK_STATEMENT' AND deal_fingerprint=$2",
            vec![org.into(), tx.into()],
        )
        .await?;
    match rows.as_slice() {
        [] => Ok(None),
        [r] => {
            let draft_id: DocumentId = r["id"].parse().map_err(invalid)?;
            let revision: i64 = r["revision"].parse().map_err(invalid)?;
            let proposed_fields: Value =
                serde_json::from_str(&r["proposed_fields"]).map_err(invalid)?;
            let journal_entry_id = r.get("journal_entry_id").filter(|s| !s.is_empty()).cloned();
            Ok(Some(DraftLink {
                draft_id,
                status: r["status"].clone(),
                revision,
                journal_entry_id,
                proposed_fields,
            }))
        }
        _ => Err(ProblemDetails::from_code(
            "aifina.bank.ambiguous_draft_link",
            "Multiple accounting drafts exist for this statement row",
        )
        .with_status(409)),
    }
}

pub(crate) async fn categorize(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    super::dispute::require_ability(ctx, "bank.statement.post", false)?;
    let cmd: Categorize = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let tx = cmd.tx_id.as_str();
    // Match the importer's account -> transaction lock order. Shield validation
    // may reacquire the account lock for an approved restricted instruction.
    let account = optional_row(
        db,
        "SELECT account_id FROM bnk_statement_tx WHERE org_id=$1 AND id=$2",
        vec![org.into(), tx.into()],
    )
    .await?
    .ok_or_else(|| invalid("unknown transaction"))?;
    db.lock(org, &account["account_id"]).await?;
    db.lock(org, tx).await?;
    let source = Source::load(db, ctx, tx).await?;
    if let Some(link) = source.prior_link {
        let existing_code = link
            .proposed_fields
            .get("accountCode")
            .and_then(Value::as_str);
        let mut differences = Vec::new();
        if let Some(proposed) = cmd.proposed_account_code.as_deref()
            && existing_code != Some(proposed)
        {
            super::dispute::check_period_open(db, org, source.row.entry.booking_date).await?;
            differences.push(json!({
                "field": "accountCode",
                "existing": link.proposed_fields.get("accountCode").cloned().unwrap_or(Value::Null),
                "proposed": proposed
            }));
        }
        let mut body = json!({
            "aggregateId": link.draft_id,
            "draft": link.proposed_fields,
            "revision": link.revision,
            "status": link.status,
            "replayed": true
        });
        if !differences.is_empty() {
            body["differences"] = Value::Array(differences);
        }
        return encode_value(&body);
    }
    super::dispute::check_period_open(db, org, source.row.entry.booking_date).await?;
    let mut fields = json!({"statementTxId":source.row.id,"bankAccountId":source.row.scope.account,
        "accountCode":null,"sourceEntry":source.row.entry});
    match source.decision(ctx)? {
        Decision::Rule(priority, code, disposition) => {
            fields["accountCode"] = json!(code);
            fields["rulePriority"] = json!(priority);
            fields["disposition"] = json!(disposition);
            if priority == 40 {
                fields["contractId"] = json!(source.contract);
            }
        }
        Decision::Model(prompt) => {
            fields["accountCode"] = json!(super::model::accepted(&source.binding, &prompt)?);
        }
    }
    let id = DocumentId::generate();
    db.execute("INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) VALUES($1,$2,$3,'DRAFT','BANK_STATEMENT',$4,1,$5,FALSE)",vec![org.into(),id.as_str().into(),now.into(),encode_value(&fields)?.into(),tx.into()]).await?;
    encode_value(&json!({
        "aggregateId": id,
        "draft": fields,
        "revision": 1,
        "status": "DRAFT",
        "replayed": false
    }))
}

// The legacy projection has no fee or beneficiary columns. Bind supplementary
// register facts to the transaction and its current economic fingerprint.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Supplement {
    econ_fp_sha256: String,
    counterparty_account: Option<BankAccountRef>,
    kbk: Option<String>,
    fee_code: Option<String>,
    contract_id: Option<PrefixedUlid>,
}

struct Source {
    row: StatementRow,
    prior_link: Option<DraftLink>,
    allowed: Vec<String>,
    own: Option<String>,
    budget: Option<String>,
    transit: Option<String>,
    contract: Option<String>,
    fee: Option<String>,
    custom: Option<String>,
    binding: String,
}
enum Decision<'a> {
    Rule(u8, Option<&'a str>, &'static str),
    Model(TaintedAiCategorizer<'a>),
}

impl Source {
    async fn load<S: StatementStore>(
        db: &mut S,
        ctx: &TenantCtx,
        tx: &str,
    ) -> Result<Self, ProblemDetails> {
        let org = ctx.org_id.as_str();
        treasury_shield::admitted(db, ctx, tx).await?;
        let row = rows::load(db, ctx, "AND id=$2", vec![org.into(), tx.into()])
            .await?
            .pop()
            .ok_or_else(|| invalid("unknown transaction"))?;
        let entry = &row.entry;
        if row.expired || !row.needs_posting() || entry.amount.minor <= 0 {
            return Err(invalid("transaction ineligible for a draft"));
        }
        let date = entry.booking_date.to_string();
        let currency = entry.amount.currency.as_str();
        let bank = row.scope.account.as_str();
        let account = optional_row(db, &format!(
            "SELECT a.id,f.code,c.igk_contract_id,CASE WHEN EXISTS(
              SELECT 1 FROM procurement_contract p WHERE p.org_id=a.org_id AND p.account_id=a.id
            ) THEN '1' END AS restricted FROM bnk_account a
            JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
            JOIN core_organization o ON o.id=a.org_id
            LEFT JOIN fin_account f ON f.org_id=a.org_id AND f.id={} AND f.currency=a.currency_code
              AND f.book_scope IN ('RSBU','SHARED') AND f.opened_on<=$4 AND (f.closed_on IS NULL OR f.closed_on>$4)
            WHERE a.org_id=$1 AND a.id=$2 AND a.currency_code=$3",S::BANK_LEDGER_ACCOUNT),
            vec![org.into(),bank.into(),currency.into(),date.as_str().into()]).await?
            .ok_or_else(||invalid("bank account mismatch"))?;
        let orders = if !entry.is_credit
            && !entry.provider_tx_id_mutable
            && !entry.external_entry_id.is_empty()
        {
            db.rows("SELECT id,payee_account,payee_bic,payee_party_id,kbk_104,order_jcs FROM bnk_payment_order_58n o
                WHERE org_id=$1 AND account_id=$2 AND (id=$3 OR external_draft_id=$3)
                AND state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK' AND amount_minor=$4 AND currency_code=$5 AND document_date<=$6
                AND NOT EXISTS (SELECT 1 FROM bnk_statement_tx t
                  WHERE t.org_id=o.org_id AND t.account_id=o.account_id AND t.id<>$7
                  AND t.provider_tx_id IN (o.id,o.external_draft_id) AND NOT t.is_credit AND t.status='POSTED_SETTLED')",
                vec![
                    org.into(), bank.into(), entry.external_entry_id.as_str().into(),
                    entry.amount.minor.into(), currency.into(), date.as_str().into(), tx.into(),
                ]).await?
        } else {
            Vec::new()
        };
        let order = match orders.as_slice() {
            [o] => Some(o),
            _ => None,
        };
        if !entry.is_credit
            && (account.contains_key("igk_contract_id") || account.contains_key("restricted"))
        {
            let o = order.ok_or_else(|| {
                aifina_core::problem_from_code(
                    "aifina.treasury.earmarked_igk_violation",
                    "IGK_EXTERNAL_VIOLATION",
                )
                .with_status(422)
            })?;
            let form = serde_json::from_str(&o["order_jcs"]).map_err(invalid)?;
            treasury_shield::order(db, ctx, bank, &o["payee_party_id"], &form, Some(entry)).await?;
        }
        let prior_link = read_draft_link(db, org, tx).await?;
        let evidence = db.rows("SELECT id,CAST(value_json AS TEXT) AS facts FROM info_register_version
            WHERE org_id=$1 AND resource_id=$2 AND valid_from<=$3 AND (valid_to IS NULL OR valid_to>$3)
            AND superseded_at IS NULL",vec![org.into(),tx.into(),date.as_str().into()]).await?;
        let supplement = match evidence.as_slice() {
            [r] => serde_json::from_str::<Supplement>(&r["facts"])
                .ok()
                .filter(|s| s.econ_fp_sha256 == row.econ_fp_sha256),
            _ => None,
        }
        .unwrap_or_default();
        let destination = match &supplement.counterparty_account {
            Some(BankAccountRef::DomesticClearing {
                account,
                routing_code,
                currency,
                ..
            }) if *currency == entry.amount.currency => {
                Some((account.as_str(), routing_code.as_str()))
            }
            None => order.map(|o| (o["payee_account"].as_str(), o["payee_bic"].as_str())),
            _ => None,
        };
        let own_id = if let Some((number, bic)) = destination {
            optional_row(db,"SELECT id FROM bnk_account WHERE org_id=$1 AND id<>$2 AND account_20=$3 AND bik_9=$4 AND currency_code=$5",
                vec![org.into(),bank.into(),number.into(),bic.into(),currency.into()]).await?.and_then(|mut r|r.remove("id"))
        } else {
            None
        };
        let contract = policy::contract(db, org, entry, supplement.contract_id.as_ref()).await?;
        let chart = db.rows("SELECT id,code FROM fin_account WHERE org_id=$1 AND book_scope IN ('RSBU','SHARED')
            AND currency=$2 AND opened_on<=$3 AND (closed_on IS NULL OR closed_on>$3) ORDER BY code,id",
            vec![org.into(),currency.into(),date.as_str().into()]).await?;
        let mut allowed: Vec<_> = chart.iter().map(|r| r["code"].to_owned()).collect();
        allowed.dedup();
        let approved = |code: &str| allowed.iter().find(|c| *c == code).cloned();
        let own_predicate = own_id
            .map(|id| encode_value(&json!({"counterpartyAccountId":id})))
            .transpose()?;
        let fee_predicate = supplement
            .fee_code
            .filter(|s| !entry.is_credit && !s.trim().is_empty())
            .map(|code| encode_value(&json!({"feeCode":code})))
            .transpose()?;
        let custom_predicate = (!entry.counterparty_inn.trim().is_empty())
            .then(|| encode_value(&json!({"counterpartyInn":entry.counterparty_inn})))
            .transpose()?;
        // A missing predicate binds SQL NULL and cannot match a rule.
        let rules = db
            .rows(
                "SELECT id,CAST(priority AS TEXT) AS priority,account_code FROM bnk_cat_rule
             WHERE org_id=$1 AND ((priority=10 AND predicate_jcs=$2)
                OR (priority=50 AND predicate_jcs=$3) OR (priority=60 AND predicate_jcs=$4))
             ORDER BY rule_code",
                vec![
                    org.into(),
                    own_predicate.into(),
                    fee_predicate.into(),
                    custom_predicate.into(),
                ],
            )
            .await?;
        let matched = |priority: &str| {
            rules
                .iter()
                .find(|r| r["priority"] == priority)
                .and_then(|r| approved(&r["account_code"]))
        };
        let (own, fee, custom) = (matched("10"), matched("50"), matched("60"));
        let kbk = supplement
            .kbk
            .as_deref()
            .or_else(|| order.and_then(|o| o.get("kbk_104")).map(String::as_str));
        let policy = policy::resolve(
            db,
            ctx,
            entry.booking_date,
            kbk,
            account.get("code").map(String::as_str),
        )
        .await?;
        let budget = policy.budget.as_deref().and_then(approved);
        let transit = policy.transit.as_deref().and_then(approved);
        let binding = jcs_sha256_hex(&(
            (
                &ctx.tenant_id,
                &ctx.org_id,
                &ctx.actor_id,
                ctx.actor_kind,
                &ctx.session_id,
                &ctx.active_role_id,
                ctx.policy_epoch,
                ctx.staff_epoch,
            ),
            tx,
            bank,
            entry,
            &row.econ_fp_sha256,
            &row.dedup_slot_key,
            &chart,
            &account,
            &evidence,
            &orders,
            &rules,
            policy.digest,
        ))
        .map_err(invalid)?;
        Ok(Self {
            row,
            prior_link,
            allowed,
            own,
            budget,
            transit,
            contract,
            fee,
            custom,
            binding,
        })
    }

    fn decision(&self, ctx: &TenantCtx) -> Result<Decision<'_>, ProblemDetails> {
        let entry = &self.row.entry;
        let facts = RuleFacts {
            own_transfer: self.own.as_deref(),
            budget_account: self.budget.as_deref(),
            fx_transit_account: self.transit.as_deref(),
            has_contract: self.contract.is_some(),
            fee_account: self.fee.as_deref(),
            custom_account: self.custom.as_deref(),
            ..Default::default()
        };
        let mut scrubber = PiiScrubber::new(ctx.session_id.clone(), &[&entry.counterparty_name])?;
        match TaintedAiCategorizer::prepare(entry, &facts, &self.allowed, &mut scrubber) {
            Err(Category::Account(n, code)) => Ok(Decision::Rule(n, Some(code), "ACCOUNT")),
            Err(Category::FxRevaluation(code)) => {
                Ok(Decision::Rule(30, Some(code), "FX_REVALUATION"))
            }
            Err(Category::Settlement(_)) => Ok(Decision::Rule(40, None, "SETTLEMENT")),
            Err(_) => Err(invalid("transaction ineligible for classification")),
            Ok(prompt) => Ok(Decision::Model(prompt)),
        }
    }
}

pub(crate) async fn preview(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let cmd: Categorize = serde_json::from_str(raw).map_err(invalid)?;
    let source = Source::load(db, ctx, cmd.tx_id.as_str()).await?;
    if source.prior_link.is_some() || source.allowed.is_empty() {
        return Ok("null".into());
    }
    match source.decision(ctx)? {
        Decision::Rule(..) => Ok("null".into()),
        Decision::Model(prompt) => encode_value(&json!({"binding":source.binding,"prompt":prompt})),
    }
}

#[cfg(test)]
#[path = "draft_tests.rs"]
mod tests;
