//! Payment orders in the caller's tenant transaction. Upload inputs come from the saved form.
use crate::engines::bank::treasury_shield::order as admit;
use crate::engines::bank::{
    bic_key_515::{valid_customer_account, valid_inn},
    order_58n_builder::BudgetPaymentOrder,
    order_58n_loader::{PaymentRules, invalid},
    proxyma, storage,
};
use aifina_core::{PartyId, PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::{BankDraftUploadReceipt, ValidatedPaymentOrder58n};
use aifina_tax::ports::TaxStorePort;
use aifina_treasury::{payments::commands::PaymentOrderState, sync_worker::Operation};
use serde::Deserialize;
use serde_json::{Value, json};

pub use aifina_treasury::adapters::bank::payment_orders::{CREATE, VIEW};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    account_id: PaymentId,
    payee_party_id: PartyId,
    form: Value,
}

struct Form {
    order: ValidatedPaymentOrder58n,
    kind: String,
    budget: Option<BudgetPaymentOrder>,
    jcs: String,
}

impl Form {
    async fn load(
        db: &mut impl super::statement::StatementStore,
        ctx: &TenantCtx,
        value: &Value,
    ) -> Result<Self, ProblemDetails> {
        let rules = if value["kind"] == "COMMERCIAL" {
            PaymentRules::bundled()?
        } else {
            PaymentRules::active(db, ctx).await?
        };
        Self::parse(value, &rules)
    }

    fn parse(value: &Value, rules: &PaymentRules) -> Result<Self, ProblemDetails> {
        let kind = value["kind"]
            .as_str()
            .ok_or_else(|| invalid("missing payment kind"))?
            .to_owned();
        let (order, budget, jcs) = match kind.as_str() {
            "BUDGET_ENP_58N"
            | "BUDGET_THIRD_PARTY_ENP"
            | "BUDGET_SFR_TRAUMA_6911"
            | "BUDGET_OTHER_UIN"
            | "FSSP_GARNISHMENT" => {
                let draft: BudgetPaymentOrder =
                    Deserialize::deserialize(value).map_err(|_| invalid("invalid budget form"))?;
                // Only reached after treasury_shield has matched the approved instruction.
                if super::treasury_shield::protected_budget(
                    &kind,
                    value["22"].as_str(),
                    value["purpose"].as_str(),
                ) {
                    let code = &draft.fields.uin;
                    let purpose = &rules.0.enp.fields.purpose;
                    if !matches!(code.len(), 20 | 25)
                        || !code.bytes().all(|b| b.is_ascii_digit())
                        || draft.order.purpose != format!("ИГК {code} {purpose}")
                        || draft.fields.purpose != draft.order.purpose
                    {
                        return Err(invalid("invalid protected payment"));
                    }
                    let mut ordinary = draft.clone();
                    ordinary.fields.uin = "0".into();
                    ordinary.fields.purpose.clone_from(purpose);
                    ordinary.order.purpose.clone_from(purpose);
                    rules.validate_enp(&ordinary)?;
                } else {
                    rules.validate_budget(&draft)?;
                }
                let jcs = storage::encode(&draft)?;
                (draft.order.clone(), Some(draft), jcs)
            }
            "COMMERCIAL" => {
                let order: ValidatedPaymentOrder58n = Deserialize::deserialize(value)
                    .map_err(|_| invalid("invalid commercial form"))?;
                if !valid_customer_account(&order.payee_bik9, &order.payee_account20)
                    || !valid_inn(&order.payee_inn)
                    || order.payee_name.trim().is_empty()
                    || order.vat_code.trim().is_empty()
                    || rules.withheld_amount(&order.purpose)?.is_some()
                    || value.get("24").is_some_and(|p| p != &order.purpose)
                    || value.get("22").is_some_and(|v| {
                        !v.as_str().is_some_and(|s| {
                            super::bic_key_515::valid_uin(s)
                                || (matches!(s.len(), 20 | 25)
                                    && s.bytes().all(|b| b.is_ascii_digit())
                                    && order.purpose.starts_with(&format!("ИГК {s} ")))
                        })
                    })
                    || value.get("payerBic").is_some_and(|v| {
                        !v.as_str()
                            .is_some_and(|bic| valid_customer_account(bic, &order.payer_account20))
                    })
                {
                    return Err(invalid("invalid commercial requisites"));
                }
                let mut form = serde_json::to_value(&order).map_err(storage::invalid)?;
                form["kind"] = json!(kind);
                for key in ["22", "24", "payerBic"] {
                    if let Some(v) = value.get(key) {
                        form[key] = v.clone();
                    }
                }
                (order, None, storage::encode_value(&form)?)
            }
            _ => return Err(invalid("unsupported payment kind")),
        };
        if storage::encode_value(value)? != jcs {
            return Err(invalid("unexpected or noncanonical payment fields"));
        }
        let number = &order.document_number;
        if order.order_id.prefix() != PaymentId::PREFIX
            || order.amount.minor <= 0
            || !(1..=6).contains(&number.len())
            || !number.bytes().all(|b| b.is_ascii_digit())
            || number.ends_with("000")
            || order.purpose.trim().is_empty()
            || order.purpose.chars().count() > 210
            || !(1..=5).contains(&order.priority_58n)
        {
            return Err(invalid("invalid payment header"));
        }
        Ok(Self {
            order,
            kind,
            budget,
            jcs,
        })
    }
}

pub(crate) fn validated_form(
    value: &Value,
    rules: &PaymentRules,
) -> Result<ValidatedPaymentOrder58n, ProblemDetails> {
    Ok(Form::parse(value, rules)?.order)
}

/// Creates a new unsigned local payment order draft inside the active transaction.
pub async fn create(
    db: &mut impl crate::engines::bank::statement::StatementStore,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<String, ProblemDetails> {
    let c: Create = serde_json::from_str(raw).map_err(storage::invalid)?;
    let account = c.account_id.as_str();
    admit(db, ctx, account, c.payee_party_id.as_str(), &c.form, None).await?;
    let form = Form::load(db, ctx, &c.form).await?;
    let o = &form.order;
    let rows = db.rows(
        "SELECT bik_9 FROM bnk_account WHERE org_id=$1 AND id=$2 AND account_20=$3 AND currency_code=$4",
        vec![ctx.org_id.as_str().into(),c.account_id.as_str().into(),o.payer_account20.as_str().into(),o.amount.currency.as_str().into()],
    ).await?;
    let bic = rows
        .first()
        .and_then(|r| r.get("bik_9"))
        .ok_or_else(|| invalid("unknown payer account"))?;
    if !valid_customer_account(bic, &o.payer_account20)
        || form.budget.as_ref().is_some_and(|b| b.payer_bic != *bic)
    {
        return Err(invalid("payer account routing mismatch"));
    }
    crate::engines::ocr::check_destination(db, ctx, c.payee_party_id.as_str(), &o.payee_account20)
        .await?;
    let b = form.budget.as_ref();
    let sql = "INSERT INTO bnk_payment_order_58n (
        org_id,id,account_id,payee_party_id,order_kind,document_number,document_date,amount_minor,
        currency_code,state,purpose_24,payee_account,payee_bic,payer_status_101,payer_kpp_102,
        payee_kpp_103,kbk_104,municipality_105,uin_22,order_jcs)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'DRAFT',$10,$11,$12,nullif($13,''),
        nullif($14,''),nullif($15,''),nullif($16,''),nullif($17,''),nullif($18,''),$19)
        ON CONFLICT(org_id,id) DO NOTHING";
    let args = vec![
        ctx.org_id.as_str().into(),
        o.order_id.as_str().into(),
        c.account_id.as_str().into(),
        c.payee_party_id.as_str().into(),
        form.kind.into(),
        o.document_number.as_str().into(),
        o.document_date.to_string().into(),
        o.amount.minor.into(),
        o.amount.currency.as_str().into(),
        o.purpose.as_str().into(),
        o.payee_account20.as_str().into(),
        o.payee_bik9.as_str().into(),
        b.map_or("", |b| &b.fields.status).into(),
        b.map_or("", |b| &b.fields.payer_kpp).into(),
        b.map_or("", |b| &b.payee_kpp).into(),
        b.map_or("", |b| &b.fields.kbk).into(),
        b.map_or("", |b| &b.fields.municipality).into(),
        b.map_or_else(
            || c.form["22"].as_str().unwrap_or(""),
            |d| d.fields.uin.as_str(),
        )
        .into(),
        form.jcs.into(),
    ];
    let num = db.execute(sql, args).await?;
    if num != 1 {
        return Err(conflict());
    }
    storage::encode_value(&json!({"aggregateId":o.order_id,"status":"DRAFT"}))
}

fn conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.bank.payment_order_conflict",
        "payment order already exists or was submitted",
    )
    .with_status(409)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    order_id: PaymentId,
}

async fn row(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &PaymentId,
) -> Result<storage::Row, ProblemDetails> {
    let sql = "SELECT o.account_id,o.order_jcs,o.state,o.external_draft_id,o.bank_signoff_url,o.payee_party_id,a.connection_id
        FROM bnk_payment_order_58n o JOIN bnk_account a ON a.org_id=o.org_id AND a.id=o.account_id
        WHERE o.org_id=$1 AND o.id=$2";
    storage::optional_row(
        db,
        sql,
        vec![ctx.org_id.as_str().into(), id.as_str().into()],
    )
    .await?
    .ok_or_else(|| {
        ProblemDetails::from_code("aifina.bank.payment_order_missing", "unknown payment order")
            .with_status(404)
    })
}

pub(crate) async fn view(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    storage::scope(db, ctx).await?;
    let target: Target = serde_json::from_str(filters).map_err(storage::invalid)?;
    let row = row(db, ctx, &target.order_id).await?;
    let form: Value = serde_json::from_str(&row["order_jcs"]).map_err(storage::invalid)?;
    storage::encode_value(
        &json!({"form":form,"status":row["state"],"externalDraftId":row.get("external_draft_id"),"bankSignoffUrl":row.get("bank_signoff_url")}),
    )
}

pub(crate) async fn enqueue(
    db: &mut impl crate::engines::bank::statement::StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    idem: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let target: Target = serde_json::from_str(raw).map_err(storage::invalid)?;
    let id = target.order_id.as_str();
    db.lock(ctx.org_id.as_str(), id).await?;
    if !db.rows("SELECT id FROM trs_payment_request WHERE org_id=$1 AND id=$2 AND state<>'APPROVED_IN_CALENDAR'",vec![ctx.org_id.as_str().into(),id.into()]).await?.is_empty(){
        return Err(conflict());
    }
    let row = row(db, ctx, &target.order_id).await?;
    let org = ctx.org_id.as_str();
    let reauthorize = row["state"] == "VALIDATED";
    if reauthorize {
        // Lock order: order -> connection -> account. The dispatcher claim (refresh_recovery)
        // takes connection then account via admit; locking the connection after admit
        // deadlocked with it on PG (40P01 surfaced as 500 storage_error).
        db.lock_entity(org, &row["connection_id"]).await?;
    }
    let saved = serde_json::from_str(&row["order_jcs"]).map_err(storage::invalid)?;
    let account = &row["account_id"];
    admit(db, ctx, account, &row["payee_party_id"], &saved, None).await?;
    let form = Form::load(db, ctx, &saved).await?;
    let approval = proxyma::approval(ctx, &form.order, now / 1000)?;
    let fields: Value = serde_json::from_str(raw).map_err(storage::invalid)?;
    if fields
        .get("amount")
        .is_some_and(|v| v != &json!(form.order.amount))
        || ["bankAccount", "payeeAccount20"].iter().any(|k| {
            fields
                .get(k)
                .is_some_and(|v| v != &form.order.payee_account20)
        })
    {
        return Err(ProblemDetails::from_code(
            "aifina.auth.ai_execution_forbidden",
            "draft approval differs from saved order",
        )
        .with_status(403));
    }
    if form.jcs != row["order_jcs"] || form.order.order_id.as_str() != id {
        return Err(invalid("stored order mismatch"));
    }
    crate::engines::ocr::check_destination(
        db,
        ctx,
        &row["payee_party_id"],
        &form.order.payee_account20,
    )
    .await?;
    let payee = row["payee_party_id"].parse().map_err(storage::invalid)?;
    crate::engines::bank::payment_preflight::check(
        &approval.registry_dir,
        ctx,
        &payee,
        &form.order,
        now,
    )?;
    if reauthorize {
        // A crash before claim or an explicitly unused attempt can be reauthorized.
        // Preserve the gateway key (order ID), never replace a dispatch in flight.
        let issued = approval
            .proof
            .issued_at_epoch_seconds
            .checked_mul(1000)
            .ok_or_else(conflict)?;
        if db.execute(
            "UPDATE bnk_sync_job SET request_key=$3, dispatch_until_ms=0 WHERE org_id=$1 AND id=$2 AND state='QUEUED'
             AND job_kind='DRAFT' AND connection_id=$4 AND request_jcs=$5 AND dispatch_until_ms > 0 AND dispatch_until_ms < $6",
            vec![org.into(),id.into(),idem.into(),row["connection_id"].as_str().into(),form.jcs.into(),issued.into()]
        ).await? != 1 {
            return Err(conflict());
        }
        return storage::encode_value(
            &json!({"aggregateId":id,"jobId":id,"status":"QUEUED","payment":"unconfirmed"}),
        );
    }
    let validate = "UPDATE bnk_payment_order_58n SET state='VALIDATED'
        WHERE org_id=$1 AND id=$2 AND state='DRAFT'";
    if db.execute(validate, vec![org.into(), id.into()]).await? != 1 {
        return Err(conflict());
    }
    let queue =
        "INSERT INTO bnk_sync_job (org_id,id,connection_id,request_key,job_kind,request_jcs,state,dispatch_until_ms)
        VALUES ($1,$2,$3,$4,'DRAFT',$5,'QUEUED',$6)";
    db.execute(
        queue,
        vec![
            org.into(),
            id.into(),
            row["connection_id"].as_str().into(),
            idem.into(),
            form.jcs.into(),
            now.into(),
        ],
    )
    .await?;
    storage::encode_value(
        &json!({"aggregateId":id,"jobId":id,"status":"QUEUED","payment":"unconfirmed"}),
    )
}

pub(crate) async fn operation(
    db: &mut impl super::statement::StatementStore,
    ctx: &TenantCtx,
    id: &PaymentId,
    raw: &str,
) -> Result<Operation, ProblemDetails> {
    let saved = row(db, ctx, id).await?;
    if saved["order_jcs"] != raw || saved["state"] != "VALIDATED" {
        return Err(invalid("queued form differs from validated order"));
    }
    let value = serde_json::from_str(raw).map_err(|_| invalid("invalid queued form"))?;
    admit(
        db,
        ctx,
        &saved["account_id"],
        &saved["payee_party_id"],
        &value,
        None,
    )
    .await?;
    let form = Form::load(db, ctx, &value).await?;
    if form.jcs != raw || form.order.order_id.as_str() != id.as_str() {
        return Err(invalid("invalid queued payment"));
    }
    Ok(Operation::Draft {
        order: Box::new(form.order),
        form_jcs: form.jcs,
    })
}

pub(crate) async fn complete(
    db: &mut impl TaxStorePort,
    org: &str,
    work: &aifina_treasury::sync_worker::Reservation,
    receipt: &BankDraftUploadReceipt,
) -> Result<u64, ProblemDetails> {
    proxyma::validate_receipt(receipt)?;
    PaymentOrderState::Validated.acknowledge(receipt)?;
    let id = &work.job;
    let form_jcs = match &work.operation {
        Operation::Draft { form_jcs, order } if order.order_id.as_str() == id.as_str() => form_jcs,
        Operation::DraftStatus(saved) => saved,
        _ => return Err(conflict()),
    };
    let finish = "UPDATE bnk_sync_job SET state='DONE' WHERE org_id=$1 AND id=$2 AND job_kind='DRAFT' AND state='DISPATCHING' AND connection_id=$3 AND request_jcs=$4 AND dispatch_fence=$5";
    let n = db
        .execute(
            finish,
            vec![
                org.into(),
                id.as_str().into(),
                work.connection.as_str().into(),
                form_jcs.as_str().into(),
                work.dispatch_fence.into(),
            ],
        )
        .await?;
    if n == 1 {
        let export = "UPDATE bnk_payment_order_58n SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK', external_draft_id=$3, bank_signoff_url=$4
            WHERE org_id=$1 AND id=$2 AND state='VALIDATED' AND order_jcs=$5";
        let args = vec![
            org.into(),
            id.as_str().into(),
            receipt.bank_draft_id.as_str().into(),
            receipt.bank_signoff_url.as_str().into(),
            form_jcs.as_str().into(),
        ];
        if db.execute(export, args).await? != 1 {
            return Err(conflict());
        }
    }
    Ok(n)
}
