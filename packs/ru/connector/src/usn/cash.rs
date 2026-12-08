use super::onboarding::{Decision, assessment_facts, income_windows};
use super::*;
use crate::vat::codec::mk_money;
use aifina_core::{BusinessDate, DocumentId};

pub(super) const CASH_TYPES: &str = "'cash_receipt','cash_refund','vat_advance_5','vat_advance_7','vat_advance_22','vat_advance_20'";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Commit {
    filing_unit_id: TaxId,
    source_doc_id: DocumentId,
    reporting_period: Option<String>,
}

pub(super) async fn commit(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    req: Commit,
    idem: &str,
    now: i64,
) -> Result<Option<String>> {
    let org = ctx.org_id.as_str();
    let unit = &req.filing_unit_id;
    let doc = req.source_doc_id.as_str();
    let sql = "SELECT d.doc_type,d.economic_date,d.currency,d.number,CAST(d.total_minor AS TEXT) AS gross,CAST(d.total_tax_minor AS TEXT) AS vat,CAST(o.settings AS TEXT) AS settings FROM doc_header d JOIN core_organization o ON o.id=d.org_id JOIN tax_filing_unit u ON u.org_id=d.org_id JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id WHERE u.id=$4 AND u.tenant_id=$5 AND substr(r.code,1,7)='ru_usn_' AND d.org_id=$1 AND d.id=$2 AND d.status='POSTED' AND d.posted_at<=$3";
    let rows = db
        .rows(
            sql,
            vec![
                org.into(),
                doc.into(),
                now.into(),
                unit.as_str().into(),
                ctx.tenant_id.as_str().into(),
            ],
        )
        .await?;
    let Some(source) = rows.first() else {
        return Ok(None);
    };
    let date = BusinessDate::parse(field(source, "economic_date")?).map_err(invalid)?;
    let pack_row = dated_pack(db, ctx, unit, &date.to_string(), now).await?;
    let Some(initial) = mode(field(&pack_row, "code")?) else {
        return Ok(None);
    };
    db.lock(org, unit.as_str()).await?;
    let period = open_period(db, ctx, unit, &date.to_string()).await?;
    let window = field(&period, "reporting_period")?;
    if req.reporting_period.as_deref().is_some_and(|p| p != window) {
        return Err(invalid("document outside requested period"));
    }
    let kind = field(source, "doc_type")?;
    let input = aifina_tax::ports::contracts::TaxContext {
        filing_unit_id: unit.clone(),
        source_doc_id: req.source_doc_id.clone(),
    };
    if !matches!(
        kind,
        "cash_receipt" | "cash_refund" | "vat_advance_5" | "vat_advance_7" | "vat_advance_22"
    ) {
        // The universal writer also updates turnover for accruals. Keep the cash-window projection intact.
        let prev=one(db,"SELECT CAST(gross_amount_minor AS TEXT) AS gross,CAST(tx_count AS TEXT) AS count,status,CAST(breached_at_ms AS TEXT) AS breached,CAST(updated_at_ms AS TEXT) AS updated FROM tax_threshold_state WHERE org_id=$1 AND filing_unit_id=$2 AND window_key=$3",vec![org.into(),unit.as_str().into(),window.into()]).await?;
        let event =
            aifina_tax::adapters::events::commit(db, ctx, &input, idem, Some(window), now).await?;
        db.execute("UPDATE tax_threshold_state SET gross_amount_minor=$4,tx_count=$5,status=$6,breached_at_ms=CAST(NULLIF($7,'') AS BIGINT),updated_at_ms=$8 WHERE org_id=$1 AND filing_unit_id=$2 AND window_key=$3",vec![org.into(),unit.as_str().into(),window.into(),number(&prev,"gross")?.into(),number(&prev,"count")?.into(),field(&prev,"status")?.into(),prev.get("breached").cloned().unwrap_or_default().into(),number(&prev,"updated")?.into()]).await?;
        return canonicalize_jcs_string(&event).map(Some).map_err(invalid);
    }
    let ccy = field(source, "currency")?;
    if ccy != field(&pack_row, "reporting_currency")?
        || field(&period, "pack_sha256")? != field(&pack_row, "content_sha256")?
    {
        return Err(invalid("cash currency or period release mismatch"));
    }
    let posting=one(db,"SELECT j.id FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id WHERE j.org_id=$1 AND j.document_id=$2 AND j.book_code='RSBU' AND s.sealed_at<=$3",
        vec![org.into(),doc.into(),now.into()]).await?;
    let entry = field(&posting, "id")?;
    let existing=db.rows("SELECT tax_event_id,filing_unit_id FROM ru_usn_kudir_entry WHERE org_id=$1 AND source_entry_id=$2 AND lot_lattice_id IS NULL",vec![org.into(),entry.into()]).await?;
    if let Some(row) = existing.first() {
        if field(row, "filing_unit_id")? != unit.as_str() {
            return Err(conflict("cash already booked by another filing unit"));
        }
        return receipt(field(row, "tax_event_id")?).map(Some);
    }
    let active = effective_mode(db, org, unit, date, initial).await?;
    let current = active.as_str();
    let settings: Value = parse(field(source, "settings")?)?;
    let choice = if current == "EXEMPT_145" {
        settings["usnVatElection"].as_str().unwrap_or(current)
    } else {
        current
    };
    let windows = income_windows(db, org, date, ccy, now, doc).await?;
    let income = |k| {
        windows
            .get(k)
            .map(|s| s.parse::<i64>().map_err(invalid))
            .transpose()
    };
    let gross = mk_money(number(source, "gross")?, ccy)?;
    let mut batch = json!({"operation":"ASSESS","event_date":date,"current_vat_mode":current,"chosen_vat_mode":choice,
        "cash_receipt":gross,"prior_year_income":income("prior")?.map(|v|mk_money(v,ccy)).transpose()?,
        "ytd_before_receipt":mk_money(income("current")?.unwrap_or_default(),ccy)?});
    assessment_facts(&settings, &mut batch, ccy)?;
    let pack = Installed::read(&pack_row)?;
    let decisions: Vec<Decision> = pack
        .run(db, host, ctx, now, "RU_USN_THRESHOLD_EVAL", batch)
        .await?;
    let [decision] = decisions.as_slice() else {
        return Err(invalid("expected one cash assessment"));
    };
    if decision.net_receipt.currency != gross.currency
        || decision.ytd_income_ex_vat.currency != gross.currency
    {
        return Err(invalid("pack cash currency mismatch"));
    }
    let vat = gross
        .minor
        .checked_sub(decision.net_receipt.minor)
        .ok_or_else(|| invalid("cash VAT overflow"))?;
    if vat != number(source, "vat")? {
        return Err(invalid("posted cash VAT differs from signed election"));
    }

    let expected = match current {
        "USN_VAT_5" => "vat_advance_5",
        "USN_VAT_7" => "vat_advance_7",
        "GENERAL_22" => "vat_advance_22",
        _ => "cash_receipt",
    };
    if kind != expected && !(kind == "cash_refund" && vat == 0 && gross.minor < 0) {
        return Err(invalid("cash document does not match effective VAT mode"));
    }
    let event =
        aifina_tax::adapters::events::commit(db, ctx, &input, idem, Some(window), now).await?;
    let effective = decision.effective_from.to_string();
    book::Line {
        unit,
        lot: None,
        event: event.aggregate_id.as_str(),
        source: entry,
        currency: ccy,
        date,
        document: field(source, "number")?,
        content: kind,
        category: if gross.minor < 0 {
            "REFUND_INCOME_STORNO"
        } else {
            "CASH_INCOME"
        },
        income: decision.net_receipt.minor,
        expense: 0,
        decision: Some((
            &decision.vat_mode,
            &effective,
            decision.ytd_income_ex_vat.minor,
        )),
    }
    .insert(db, ctx)
    .await?;
    // The universal commit counted gross cash. Replace that projection with the signed net YTD.
    let updated=db.execute("UPDATE tax_threshold_state SET gross_amount_minor=$4,status=CASE WHEN $4>threshold_minor THEN 'BREACHED' ELSE 'BELOW' END,breached_at_ms=CASE WHEN $4>threshold_minor THEN COALESCE(breached_at_ms,$5) ELSE NULL END WHERE org_id=$1 AND filing_unit_id=$2 AND window_key=$3",
        vec![org.into(),unit.as_str().into(),window.into(),decision.ytd_income_ex_vat.minor.into(),now.into()]).await?;
    if updated != 1 {
        return Err(invalid("missing or ambiguous threshold window"));
    }
    canonicalize_jcs_string(&event).map(Some).map_err(invalid)
}

pub(super) async fn effective_mode(
    db: &mut impl TaxStorePort,
    org: &str,
    unit: &TaxId,
    date: BusinessDate,
    initial: &str,
) -> Result<String> {
    let history=db.rows("SELECT vat_mode FROM ru_usn_kudir_entry WHERE org_id=$1 AND filing_unit_id=$2 AND effective_from<=$3 AND vat_mode IS NOT NULL ORDER BY effective_from DESC,operation_date DESC,id DESC LIMIT 1",vec![org.into(),unit.as_str().into(),date.to_string().into()]).await?;
    Ok(history
        .first()
        .map(|r| field(r, "vat_mode"))
        .transpose()?
        .unwrap_or(initial)
        .to_owned())
}

/// Replace the universal accrual figures with the historical cash projection for simplified units.
pub(super) async fn historical(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    raw: &str,
) -> Result<String> {
    let rows = db
        .rows(
            include_str!("sql/threshold_history.sql"),
            vec![
                ctx.org_id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                date.to_string().into(),
            ],
        )
        .await?;
    if rows.is_empty() {
        return Ok(raw.to_owned());
    }
    let mut scoped = BTreeMap::new();
    for row in &rows {
        scoped.insert(
            (
                field(row, "filing_unit_id")?,
                field(row, "window_key")?,
                field(row, "rule_id")?,
            ),
            row,
        );
    }
    let mut result: Vec<Value> = parse(raw)?;
    for item in &mut result {
        let key = (
            item["filingUnitId"].as_str(),
            item["windowKey"].as_str(),
            item["ruleId"].as_str(),
        );
        if let (Some(u), Some(w), Some(r)) = key
            && let Some(row) = scoped.get(&(u, w, r))
        {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Config {
                opening_income: Option<aifina_core::Money>,
            }
            let initial: Config = parse(field(row, "config")?)?;
            // Predecessor registrations have only the universal accrual history.
            let Some(opening) = initial.opening_income else {
                continue;
            };
            let minor = if row.contains_key("gross") {
                number(row, "gross")?
            } else {
                opening.minor
            };
            let gross = mk_money(minor, field(row, "reporting_currency")?)?;
            let count = number(row, "count")?;
            let status = if minor > number(row, "threshold")? {
                "BREACHED"
            } else {
                "BELOW"
            };
            let vat = json!(
                row.get("vat_mode")
                    .map(String::as_str)
                    .or_else(|| mode(row.get("code")?))
            );
            item["gross"] = json!(gross);
            item["txCount"] = json!(count);
            item["status"] = json!(status);
            item["vatMode"] = vat;
        }
    }
    canonicalize_jcs_string(&result).map_err(invalid)
}
