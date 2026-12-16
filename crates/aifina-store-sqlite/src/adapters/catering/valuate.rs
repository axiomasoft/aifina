//! Idempotent `PENDING_VALUATION -> POSTED` transition for persisted catering stock documents.
use super::apply::{StoredReceipt, conflict, prepare_stock_valuation};
use super::*;
use aifina_core::Money;
use aifina_ports::DualDbSqlTx;
use journal::CateringTransaction;
use std::collections::BTreeMap;

type Row = BTreeMap<String, String>;

const DOC_COLS: &str = "SELECT id,event_kind,external_doc_ref,CAST(economic_date AS TEXT) AS economic_date,original_doc_ref,source_digest,lines_jcs,valuation_status,CAST(cost_minor AS TEXT) AS cost_minor,currency,valuation_ref,journal_id FROM resto_kitchen_consumption_doc";
const UPDATE_SQL: &str = "UPDATE resto_kitchen_consumption_doc SET valuation_status='POSTED',cost_minor=$1,currency=$2,valuation_ref=$3,journal_id=$4 WHERE org_id=$5 AND tenant_id=$6 AND id=$7 AND valuation_status='PENDING_VALUATION' RETURNING id";

fn optional_event_kind(v: &Value) -> Result<Option<&str>> {
    match v.get("eventKind") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(k)) if matches!(k.as_str(), KITCHEN_SCHEMA | INVENTORY_SCHEMA) => {
            Ok(Some(k.as_str()))
        }
        Some(_) => Err(invalid("eventKind")),
    }
}

fn check_identity_conflicts(v: &Value, doc: &Row) -> Result<()> {
    for (field_name, col) in [
        ("originalDocRef", "original_doc_ref"),
        ("economicDate", "economic_date"),
    ] {
        if let Some(val) = v.get(field_name).filter(|x| !x.is_null()) {
            let s = val.as_str().ok_or_else(|| invalid(field_name))?;
            if s != doc[col] {
                return Err(conflict());
            }
        }
    }
    if let Some(lines) = v.get("lines").filter(|x| !x.is_null())
        && canonicalize_jcs_string(lines).map_err(invalid)? != doc["lines_jcs"]
    {
        return Err(conflict());
    }
    Ok(())
}

fn response_data(
    doc: &Row,
    journal_id: &str,
    cost: Money,
    valuation_ref: &str,
    inst: &str,
) -> Value {
    json!({
        "documentId": doc["id"], "externalDocRef": doc["external_doc_ref"],
        "eventKind": doc["event_kind"], "status": "POSTED",
        "journalId": journal_id, "valuationRef": valuation_ref,
        "cost": { "minor": cost.minor.to_string(), "currency": cost.currency.as_str() },
        "installation": inst,
    })
}

async fn journal_matches_legs(
    db: &mut impl TaxStorePort,
    org: &str,
    journal_id: &str,
    legs: &[crate::engines::catering::posting::Entry<'_>],
) -> Result<bool> {
    let rows = db
        .rows(
            "SELECT d.code AS dr,c.code AS cr,CAST(p.base_amount_minor AS TEXT) AS amt FROM fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id AND d.org_id=p.org_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id AND c.org_id=p.org_id WHERE p.org_id=$1 AND p.entry_id=$2",
            bind![org, journal_id],
        )
        .await?;
    for leg in legs {
        let [base, tax] = leg.amounts;
        if base == 0 && tax == 0 {
            continue;
        }
        let [dr, cr] = if base < 0 || (base == 0 && tax < 0) {
            [leg.accounts[1], leg.accounts[0]]
        } else {
            leg.accounts
        };
        let amt = base.unsigned_abs().to_string();
        if !rows
            .iter()
            .any(|r| r["dr"] == dr && r["cr"] == cr && r["amt"] == amt)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Apply an idempotent `PENDING_VALUATION -> POSTED` transition on a persisted stock document.
pub(super) async fn apply_valuation(
    tx: &mut impl CateringTransaction,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    a: &Admission,
    now: i64,
) -> Result<CommandReceipt> {
    let (v, org, tenant) = (&cmd.payload, ctx.org_id.as_str(), ctx.tenant_id.as_str());
    let (ext_ref, event_kind) = (field(v, "externalDocRef")?, optional_event_kind(v)?);

    let mut db = tx.data();
    evidence::one(db.rows("SELECT functional_currency FROM core_organization WHERE id=$1 AND tenant_account_id=$2 AND deleted_at IS NULL AND write_fence_state='ACTIVE'", bind![org, tenant]).await?).map_err(|_| denied())?;
    db.lock(org, &format!("catering.doc.{ext_ref}")).await?;
    db.lock(org, &format!("catering.receipt.{}", cmd.idempotency_key))
        .await?;

    let receipts = db.rows("SELECT r.result_json,r.command_type,r.payload_sha256 FROM cmd_receipt r JOIN core_organization g ON g.id=r.org_id WHERE r.org_id=$1 AND g.tenant_account_id=$2 AND (r.idempotency_key=$3 OR (r.command_type=$4 AND r.payload_sha256=$5))", bind![org, tenant, cmd.idempotency_key.as_str(), VALUATE, a.digest.as_str()]).await?;
    if !receipts.is_empty() {
        if receipts
            .iter()
            .any(|r| r["command_type"] != VALUATE || r["payload_sha256"] != a.digest)
        {
            return Err(conflict());
        }
        let StoredReceipt { receipt: mut r, .. } =
            serde_json::from_str(&receipts[0]["result_json"]).map_err(invalid)?;
        if r.data["installation"] != a.external_system {
            return Err(denied());
        }
        r.idempotency_replayed = true;
        return Ok(r);
    }

    let docs = match event_kind {
        Some(kind) => db.rows(&format!("{DOC_COLS} WHERE org_id=$1 AND tenant_id=$2 AND external_doc_ref=$3 AND event_kind=$4 ORDER BY id DESC LIMIT 2"), bind![org, tenant, ext_ref, kind]).await?,
        None => db.rows(&format!("{DOC_COLS} WHERE org_id=$1 AND tenant_id=$2 AND external_doc_ref=$3 ORDER BY id DESC LIMIT 2"), bind![org, tenant, ext_ref]).await?,
    };
    drop(db);

    if docs.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.resource.not_found",
            format!("catering document `{ext_ref}` not found"),
        ));
    }
    if docs.len() > 1 {
        return Err(ProblemDetails::from_code(
            "aifina.state.conflict",
            format!("multiple catering event kinds match externalDocRef `{ext_ref}`"),
        )
        .with_status(409)
        .with_hint(
            "Pass eventKind=resto.kitchen_consumption.v1 or resto.inventory_sheet.finalized.v1.",
        ));
    }
    let doc = &docs[0];
    check_identity_conflicts(v, doc)?;

    let doc_kind = doc["event_kind"].as_str();
    let date: BusinessDate = doc["economic_date"].parse().map_err(invalid)?;
    let config = evidence::settings(&mut tx.data(), ctx, date, now).await?;
    let (costs_key, has_inline) = if doc_kind == KITCHEN_SCHEMA {
        ("kitchenValuations", v.get("cost").is_some())
    } else {
        ("inventoryValuations", v.get("shortage").is_some())
    };
    let valuation = if has_inline {
        v
    } else {
        config[costs_key]
            .get(doc["original_doc_ref"].as_str())
            .ok_or_else(|| invalid("missing valuation"))?
    };

    let (_, data) = evidence::pack(&mut tx.data(), ctx, date, field(&config, "region")?).await?;
    let (legs, req_cost, req_ref) = prepare_stock_valuation(&data, date, doc_kind, valuation, v)?;

    if doc["valuation_status"] == "POSTED" {
        let existing_journal = doc
            .get("journal_id")
            .map(String::as_str)
            .ok_or_else(conflict)?;
        let same = doc.get("cost_minor").map(String::as_str)
            == Some(req_cost.minor.to_string().as_str())
            && doc.get("currency").map(String::as_str) == Some(req_cost.currency.as_str())
            && doc.get("valuation_ref").map(String::as_str) == Some(req_ref.as_str());
        if !same || !journal_matches_legs(&mut tx.data(), org, existing_journal, &legs).await? {
            return Err(conflict());
        }
        return Ok(CommandReceipt {
            cmd_receipt_id: ctx.correlation_id.clone(),
            status_code: 200,
            data: response_data(
                doc,
                existing_journal,
                req_cost,
                &req_ref,
                &a.external_system,
            ),
            idempotency_replayed: true,
        });
    }
    if doc["valuation_status"] != "PENDING_VALUATION" {
        return Err(conflict());
    }

    let journal_id = journal::seal(tx, ctx, date, &legs, now).await?;
    let updated = tx
        .data()
        .rows(
            UPDATE_SQL,
            bind![
                req_cost.minor,
                req_cost.currency.as_str(),
                req_ref.as_str(),
                journal_id.as_str(),
                org,
                tenant,
                doc["id"].as_str()
            ],
        )
        .await?;
    if updated.len() != 1 {
        return Err(conflict());
    }

    let stored = StoredReceipt {
        receipt: CommandReceipt {
            cmd_receipt_id: ctx.correlation_id.clone(),
            status_code: 200,
            data: response_data(doc, &journal_id, req_cost, &req_ref, &a.external_system),
            idempotency_replayed: false,
        },
        fiscal_receipts: Vec::new(),
    };
    tx.data().execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at) VALUES($1,$2,$3,$4,$5,'COMPLETED',200,$6,$7,$7)", bind![org, ctx.correlation_id.as_str(), VALUATE, cmd.idempotency_key.as_str(), a.digest.as_str(), canonicalize_jcs_string(&stored).map_err(invalid)?, now]).await?;
    Ok(stored.receipt)
}
