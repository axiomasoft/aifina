//! Admission and statement reconciliation on the account writer's transaction.
use super::helpers::{Row, invalid, query_text_rows};
use crate::{
    categorizer::rule_engine::{Category, L2RuleEngine, RuleFacts},
    payment_request::PaymentRequestDraft,
};
use aifina_core::{CurrencyCode, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::{DualDbSqlTx, RawBankStatementEntry, ValidatedPaymentOrder58n};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn denied(reason: &str) -> ProblemDetails {
    aifina_core::problem_from_code("aifina.treasury.earmarked_igk_violation", reason)
        .with_status(422)
        .with_hint("Сверьте договор, статью, реквизиты и назначение с согласованной заявкой.")
}

pub(crate) fn mismatch(d: &PaymentRequestDraft, reason: &str) -> ProblemDetails {
    if d.earmarked_contract.is_some() {
        denied(reason)
    } else {
        invalid(reason)
    }
}

const UNMATCHED: &str = "UNMATCHED_INSTRUCTION";
const MUTATION: &str = "PAYMENT_PURPOSE_MUTATION";

/// Contract-approved budget article and optional special-account destination.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpenseGrant {
    article_id: PrefixedUlid,
    code: String,
    recipient_special_account: Option<String>,
    recipient_bik: Option<String>,
}

/// Normalized terms shared by procurement posting and treasury debit admission.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Terms {
    /// Applicable procurement regime.
    pub regime: String,
    /// Earmarked account mode.
    pub mode: String,
    /// Contractor role.
    pub role: String,
    /// EIS registry number.
    pub registry_number: String,
    /// Government contract identifier.
    pub igk: String,
    /// Organization-owned special account.
    pub account_id: Option<PrefixedUlid>,
    /// Full consideration.
    pub total: Money,
    /// Planned advance.
    pub advance_target: Money,
    /// Security pledged at bid.
    pub bid_security: Money,
    /// Approved recipient and article grants.
    pub grants: Vec<ExpenseGrant>,
}

impl Terms {
    /// Check amounts and approved articles against the dated release.
    pub fn validate(&self, allowed: &str) -> Result<(), ProblemDetails> {
        let unknown = |g: &ExpenseGrant| !allowed.split(',').any(|code| code == g.code);
        if !self.mode.ends_with(&self.regime)
            || !matches!(self.igk.len(), 20 | 25)
            || !self.igk.bytes().all(|b| b.is_ascii_digit())
            || self.registry_number.is_empty()
            || [self.total, self.advance_target, self.bid_security]
                .iter()
                .any(|m| m.currency != CurrencyCode::RUB || m.minor < 0)
            || self.total.minor <= 0
            || self.advance_target.minor > self.total.minor
            || self.grants.iter().any(unknown)
        {
            return Err(denied("invalid procurement terms"));
        }
        Ok(())
    }
}

struct Debit<'a> {
    contract: &'a str,
    article: &'a str,
    order: &'a ValidatedPaymentOrder58n,
    date: String,
}

fn decide(
    r: &Row,
    d: &Debit<'_>,
    actual: Option<&RawBankStatementEntry>,
) -> Result<(), &'static str> {
    let get = |k| r.get(k).map(String::as_str);
    let o = d.order;
    if get("local_contract_id") != Some(d.contract)
        || get("account_20") != Some(&o.payer_account20)
        || get("currency_code") != Some(o.amount.currency.as_str())
        || o.amount.minor <= 0
        || !matches!(
            get("status"),
            Some("ACTIVE_EXECUTION" | "EIS_ACCEPTED" | "CLOSED")
        )
        || get("effective_on").is_none_or(|day| day > d.date.as_str())
    {
        return Err(UNMATCHED);
    }
    let rules: Vec<ExpenseGrant> =
        serde_json::from_str(get("allowlist_jcs").ok_or(UNMATCHED)?).map_err(|_| UNMATCHED)?;
    let mut matching = rules.iter().filter(|g| g.article_id.as_str() == d.article);
    let grant = matching.next().ok_or(UNMATCHED)?;
    if matching.next().is_some()
        || (get("own_operating") == Some("1") && grant.code != "POST_EIS_PROFIT_SWEEP")
    {
        return Err(UNMATCHED);
    }
    match grant.code.as_str() {
        "POST_EIS_PROFIT_SWEEP" => {
            if !matches!(get("status"), Some("EIS_ACCEPTED" | "CLOSED"))
                || get("accepted_on").is_none_or(|day| day > d.date.as_str())
                || get("own_operating") != Some("1")
                || get("remaining_profit")
                    .and_then(|s| s.parse::<i64>().ok())
                    .is_none_or(|n| n < o.amount.minor)
                || rules.iter().filter(|r| r.code == grant.code).count() != 1
            {
                return Err(UNMATCHED);
            }
        }
        "TAXES_ON_CONTRACT" | "BANK_FEES" => (),
        _ if get("mode") == Some("SPECIAL_55_IGK_275FZ")
            && (grant.recipient_special_account.as_deref() != Some(&o.payee_account20)
                || grant.recipient_bik.as_deref() != Some(&o.payee_bik9)) =>
        {
            return Err(UNMATCHED);
        }
        _ => (),
    }
    if let Some(e) = actual {
        if e.purpose != o.purpose {
            return Err(MUTATION);
        }
        if e.amount != o.amount
            || e.counterparty_inn != o.payee_inn
            || e.booking_date < o.document_date
            || e.is_credit
        {
            return Err(UNMATCHED);
        }
    }
    Ok(())
}

async fn binding(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    i: &Instruction<'_>,
    destination: [&str; 2],
) -> Result<Vec<Row>, ProblemDetails> {
    let [payee, bik] = destination;
    let sql = format!(
        "SELECT a.account_20,a.bik_9,c.igk_contract_id,p.local_contract_id,p.igk_code,p.mode,p.status,p.currency_code,
        CAST(p.effective_on AS TEXT) AS effective_on,CAST(p.accepted_on AS TEXT) AS accepted_on,p.allowlist_jcs,s.article_id,
        CAST(p.confirmed_profit_minor-COALESCE((SELECT SUM(CASE WHEN q.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID') THEN q.amount_minor ELSE q.paid_minor END)
        FROM trs_payment_request q JOIN trs_budget_scope b ON b.org_id=q.org_id AND b.id=q.limit_id
        WHERE q.org_id=p.org_id AND q.earmarked_contract=p.local_contract_id AND q.id<>$4 AND b.article_id=s.article_id),0) AS TEXT) AS remaining_profit,
        (SELECT '1' FROM bnk_account a JOIN core_organization o ON o.id=a.org_id JOIN fin_account gl ON gl.org_id=a.org_id AND gl.id={bank_ledger_account}
         WHERE a.org_id=$1 AND a.account_20=$6 AND a.bik_9=$7 AND (gl.code='51' OR gl.code LIKE '51.%') AND a.id<>$3 AND NOT EXISTS (SELECT 1 FROM procurement_contract pc WHERE pc.org_id=a.org_id AND pc.account_id=a.id) AND NOT EXISTS (SELECT 1 FROM bnk_connection bc WHERE bc.org_id=a.org_id AND bc.id=a.connection_id AND bc.igk_contract_id IS NOT NULL) LIMIT 1) AS own_operating
        FROM bnk_account a JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
        LEFT JOIN procurement_contract p ON p.org_id=a.org_id AND p.account_id=a.id AND p.tenant_id=$2
        LEFT JOIN trs_budget_scope s ON s.org_id=a.org_id AND s.id=$5 WHERE a.org_id=$1 AND a.id=$3"
    );
    let (org, tenant) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
    let keys = [org, tenant, i.account, i.id, i.limit, payee, bik];
    query_text_rows(db, &sql, keys.map(Into::into).into()).await
}

struct Instruction<'a> {
    account: &'a str,
    id: &'a str,
    limit: &'a str,
    contract: &'a str,
}

async fn check(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    i: Instruction<'_>,
    form: Option<&mut Value>,
    actual: Option<&RawBankStatementEntry>,
) -> Result<bool, ProblemDetails> {
    let value = form.as_deref();
    db.lock_entity(ctx.org_id.as_str(), i.account).await?;
    let field = |k: &str| value.and_then(|v| v[k].as_str()).unwrap_or("");
    let destination = [field("payeeAccount20"), field("payeeBik9")];
    let rows = binding(db, ctx, bank_ledger_account, &i, destination).await?;
    if rows.len() == 1
        && !rows[0].contains_key("igk_contract_id")
        && !rows[0].contains_key("local_contract_id")
    {
        if value.is_some_and(|v| {
            protected_budget(
                v["kind"].as_str().unwrap_or(""),
                v["22"].as_str(),
                v["purpose"].as_str(),
            )
        }) {
            return Err(denied(UNMATCHED));
        }
        return Ok(false);
    }
    let belongs = |r: &&Row| r.get("local_contract_id").map(String::as_str) == Some(i.contract);
    let r = rows.iter().find(belongs).ok_or_else(|| denied(UNMATCHED))?;
    let form = form.ok_or_else(|| denied(UNMATCHED))?;
    let o: ValidatedPaymentOrder58n =
        serde_json::from_value(form.clone()).map_err(|_| denied(UNMATCHED))?;
    let d = Debit {
        contract: i.contract,
        article: r.get("article_id").ok_or_else(|| denied(UNMATCHED))?,
        date: actual
            .map_or(o.document_date, |e| e.booking_date)
            .to_string(),
        order: &o,
    };
    decide(r, &d, actual).map_err(denied)?;
    let code = &r["igk_code"];
    let prefix = format!("ИГК {code} ");
    if form
        .get("payerBic")
        .is_some_and(|v| v.as_str() != Some(&r["bik_9"]))
        || form.get("22").is_some_and(|v| v != code)
        || form.get("24").is_some_and(|v| v != &o.purpose)
        || (o.purpose.starts_with("ИГК ") && !o.purpose.starts_with(&prefix))
    {
        return Err(denied(MUTATION));
    }
    let purpose = if o.purpose.starts_with(&prefix) {
        o.purpose
    } else {
        format!("{prefix}{}", o.purpose)
    };
    form["purpose"] = json!(purpose);
    form["24"] = json!(purpose);
    form["22"] = json!(code);
    form["payerBic"] = json!(r["bik_9"]);
    Ok(true)
}

/// Return true if a payment order payload carries a protected budget IGK marker.
pub fn protected_budget(kind: &str, field_22: Option<&str>, purpose: Option<&str>) -> bool {
    kind == "BUDGET_ENP_58N"
        && field_22.is_some_and(|s| s != "0")
        && purpose.is_some_and(|s| s.starts_with("ИГК "))
}

/// Validate an earmarked payment request and optional instruction form against contract rules.
pub(crate) async fn request(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    d: &PaymentRequestDraft,
    form: Option<&mut Value>,
) -> Result<(), ProblemDetails> {
    let i = Instruction {
        account: d.payer_account_id.as_str(),
        id: d.id.as_str(),
        limit: d.limit_id.as_str(),
        contract: d.earmarked_contract.as_ref().map_or("", |c| c.as_str()),
    };
    check(db, ctx, bank_ledger_account, i, form, None)
        .await
        .map(|_| ())
}

/// Validate a canonical JCS payment order against its approved request and earmarked contract rules.
pub async fn order(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    (account, payee): (&str, &str),
    order_jcs: &str,
    actual: Option<&RawBankStatementEntry>,
) -> Result<(), ProblemDetails> {
    let mut form = serde_json::from_str(order_jcs).map_err(invalid)?;
    order_form(
        db,
        ctx,
        bank_ledger_account,
        account,
        payee,
        &mut form,
        actual,
    )
    .await
}

async fn order_form(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    account: &str,
    payee: &str,
    form: &mut Value,
    actual: Option<&RawBankStatementEntry>,
) -> Result<(), ProblemDetails> {
    let order_id = form["orderId"].as_str().unwrap_or_default().to_owned();
    let id = order_id.as_str();
    let rows = query_text_rows(
        db,
        "SELECT p.limit_id,p.earmarked_contract,i.form_jcs FROM trs_payment_request p JOIN trs_payment_instruction i ON i.org_id=p.org_id AND i.id=p.id WHERE p.org_id=$1 AND p.id=$2 AND p.payer_account_id=$3 AND p.payee_id=$4 AND p.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID','PAID')",
        vec![ctx.org_id.as_str().into(), id.into(), account.into(), payee.into()],
    )
    .await?;
    let row = rows.first();
    let get = |k| row.and_then(|r| r.get(k)).map_or("", String::as_str);
    let expected = form.clone();
    let i = Instruction {
        account,
        id,
        limit: get("limit_id"),
        contract: get("earmarked_contract"),
    };
    let marked = check(db, ctx, bank_ledger_account, i, Some(form), actual).await?;
    if marked
        && (expected != *form
            || serde_json::from_str::<Value>(get("form_jcs")).ok().as_ref() != Some(form))
    {
        return Err(denied(UNMATCHED));
    }
    Ok(())
}

/// Check the same debit for import or review. Review requires a specific protected order.
pub async fn check_debit(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    account: &str,
    tx: &str,
    e: &RawBankStatementEntry,
    evidence: Option<&PaymentId>,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let orders = query_text_rows(
        db,
        "SELECT id,payee_party_id,order_jcs FROM bnk_payment_order_58n o WHERE org_id=$1 AND account_id=$2 AND (external_draft_id=$3 OR id=$3) AND state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK' AND NOT EXISTS(SELECT 1 FROM bnk_statement_tx t WHERE t.org_id=o.org_id AND t.account_id=o.account_id AND t.id<>$4 AND t.provider_tx_id IN (o.id,o.external_draft_id) AND NOT t.is_credit AND t.status='POSTED_SETTLED')",
        vec![org.into(), account.into(), e.external_entry_id.as_str().into(), tx.into()],
    )
    .await?;
    if let [o] = orders.as_slice() {
        let mut form: Value = serde_json::from_str(&o["order_jcs"]).map_err(invalid)?;
        if let Some(id) = evidence
            && (o["id"] != id.as_str()
                || form["orderId"] != id.as_str()
                || e.provider_tx_id_mutable
                || e.external_entry_id.is_empty()
                || e.status != aifina_ports::BankStatementEntryStatus::PostedSettled)
        {
            return Err(denied(UNMATCHED));
        }
        let payee = &o["payee_party_id"];
        order_form(
            db,
            ctx,
            bank_ledger_account,
            account,
            payee,
            &mut form,
            Some(e),
        )
        .await
    } else if evidence.is_some() {
        Err(denied(UNMATCHED))
    } else {
        let i = Instruction {
            account,
            id: "",
            limit: "",
            contract: "",
        };
        check(db, ctx, bank_ledger_account, i, None, Some(e))
            .await
            .map(|_| ())
    }
}

/// Reconcile a settled bank statement debit against approved orders and record violations.
pub async fn reconcile(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    bank_ledger_account: &str,
    account: &str,
    tx: &str,
    e: &RawBankStatementEntry,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let result = check_debit(db, ctx, bank_ledger_account, account, tx, e, None).await;
    if let Err(error) = result {
        if error.code != "aifina.treasury.earmarked_igk_violation" {
            return Err(error);
        }
        let facts = RuleFacts {
            restricted_external: true,
            ..Default::default()
        };
        if let Category::Violation(category) = L2RuleEngine::categorize(e, &facts) {
            let inserted = db.execute(
                "INSERT INTO treasury_shield_incident(org_id,id,statement_tx_id,reason,category,status) VALUES($1,$2,$3,$4,$5,'OPEN') ON CONFLICT(org_id,statement_tx_id) DO NOTHING",
                vec![
                    org.into(),
                    PaymentId::generate().as_str().into(),
                    tx.into(),
                    error.detail.into(),
                    category.into(),
                ],
            )
            .await?;
            // A new contradictory debit must not inherit a past review.
            if inserted == 0
                && !db
                    .query_rows(
                        "SELECT id FROM treasury_shield_incident
                 WHERE org_id=$1 AND statement_tx_id=$2 AND status='RESOLVED'",
                        vec![org.into(), tx.into()],
                    )
                    .await?
                    .is_empty()
            {
                return Err(denied(UNMATCHED));
            }
        }
    }
    Ok(())
}

/// Reject statement rows that have an open treasury shield violation incident.
pub async fn admitted(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    id: &str,
) -> Result<(), ProblemDetails> {
    if !db
        .query_rows(
            "SELECT id FROM treasury_shield_incident WHERE org_id=$1 AND statement_tx_id=$2 AND status='OPEN'",
            vec![ctx.org_id.as_str().into(), id.into()],
        )
        .await?
        .is_empty()
    {
        return Err(denied("IGK_EXTERNAL_VIOLATION"));
    }
    Ok(())
}

#[test]
fn earmarked_debit_and_statement_decision() -> Result<(), Box<dyn std::error::Error>> {
    let code = "00000000000000000001";
    let purpose = format!("ИГК {code} комиссия");
    let money = json!({"minor":"100","currency":"RUB"});
    let o: ValidatedPaymentOrder58n = serde_json::from_value(
        json!({"orderId":PaymentId::generate(),"documentNumber":"1","documentDate":"2026-11-02","payerAccount20":"40702810200000000001","payeeAccount20":"40702810200000000002","payeeBik9":"044525225","payeeInn":"7701234567","payeeName":"Получатель","amount":money,"vatCode":"NONE","purpose":purpose,"priority58n":5}),
    )?;
    let fee = PrefixedUlid::generate("art")?;
    let profit = PrefixedUlid::generate("art")?;
    let mut r: Row = serde_json::from_value(
        json!({"local_contract_id":"contract","account_20":o.payer_account20,"currency_code":"RUB","status":"ACTIVE_EXECUTION","effective_on":"2026-11-01","igk_code":code,"remaining_profit":"100","accepted_on":"2026-11-02","allowlist_jcs":json!([{"articleId":fee,"code":"BANK_FEES"},{"articleId":profit,"code":"POST_EIS_PROFIT_SWEEP"}]).to_string()}),
    )?;
    let mut d = Debit {
        contract: "contract",
        article: fee.as_str(),
        order: &o,
        date: o.document_date.to_string(),
    };
    assert_eq!(decide(&r, &d, None), Ok(()));
    d.article = profit.as_str();
    r.insert("own_operating".into(), "1".into());
    let error = decide(&r, &d, None)
        .map_err(denied)
        .expect_err("early profit sweep");
    assert_eq!(error.status, 422);
    assert_eq!(error.code, "aifina.treasury.earmarked_igk_violation");
    assert!(error.hint.is_some());
    r.insert("status".into(), "EIS_ACCEPTED".into());
    assert_eq!(decide(&r, &d, None), Ok(()));
    let changed: RawBankStatementEntry = serde_json::from_value(
        json!({"externalEntryId":"1","providerTxIdMutable":false,"status":"POSTED_SETTLED","bookingDate":o.document_date,"amount":money,"isCredit":false,"counterpartyInn":o.payee_inn,"counterpartyName":o.payee_name,"purpose":format!("ИГК {code} услуги"),"occurrenceSeq":0}),
    )?;
    assert_eq!(decide(&r, &d, Some(&changed)), Err(MUTATION));
    Ok(())
}
