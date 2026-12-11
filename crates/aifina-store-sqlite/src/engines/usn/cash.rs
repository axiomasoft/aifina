use super::onboarding::{Decision, assessment_facts, income_windows};
use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, DocumentId, JournalEntryId, Money};
use aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate;
use aifina_tax::{
    adapters::records::{TaxContext, quote_document},
    domain::quote::{Rule, total},
};

pub(super) const CASH_TYPES: &str = "'cash_receipt','cash_refund','vat_advance_5','vat_advance_7','vat_advance_22','vat_advance_20'";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Commit {
    filing_unit_id: TaxId,
    source_doc_id: DocumentId,
    reporting_period: Option<String>,
}

/// Capture evidence supplied by the admitted apply transaction after journal sealing.
#[derive(Clone, Debug)]
pub struct SelectedCash {
    /// Effective simplified-tax filing unit.
    pub filing_unit: TaxId,
    /// Posted legal document resolved for this capture.
    pub document: DocumentId,
    /// Group returned by the ordinary cash posting.
    pub group: JournalEntryId,
    /// Statutory entry returned for that group.
    pub entry: JournalEntryId,
    /// Settlement channel from the authenticated capture.
    pub settlement_channel: String,
    /// Bank credit date from the projected income.
    pub bank_date: BusinessDate,
    /// Expected column four, net of advance VAT.
    pub income: Money,
    /// Dated VAT terms resolved by the posting transaction.
    pub policy: PinnedTaxRate,
}

impl SelectedCash {
    async fn posting(
        &self,
        db: &mut impl TaxStorePort,
        ctx: &TenantCtx,
        source: &Row,
        pack_row: &Row,
        period: &Row,
        now: i64,
    ) -> Result<Row> {
        let debit = match self.settlement_channel.as_str() {
            "bank_wire" => "51",
            "card_acquiring" | "sbp" => "57.03",
            _ => return Err(invalid("unknown capture settlement channel")),
        };
        let pin = &self.policy;
        let ccy = field(source, "currency")?;
        if self.bank_date.to_string() != field(source, "economic_date")?
            || self.income.currency.as_str() != ccy
            || pin.pack_sha256 != field(pack_row, "content_sha256")?
            || pin.rule_snapshot_hash != field(period, "rule_snapshot_hash")?
        {
            return Err(invalid("capture date, currency or policy pins differ"));
        }
        let row = one(
            db,
            include_str!("sql/selected_cash_entry.sql"),
            vec![
                ctx.org_id.as_str().into(),
                self.document.as_str().into(),
                now.into(),
                self.entry.as_str().into(),
                self.group.as_str().into(),
                debit.into(),
                number(source, "gross")?.into(),
                ccy.into(),
                pin.rule_version_id.as_str().into(),
                field(pack_row, "pack_id")?.into(),
                self.bank_date.to_string().into(),
            ],
        )
        .await?;
        let rule: Rule = parse(field(&row, "rule")?)?;
        let input = TaxContext {
            source_doc_id: self.document.clone(),
            filing_unit_id: self.filing_unit.clone(),
        };
        let quote = quote_document(db, ctx, &input, now).await?;
        if rule.rate_num != pin.rate.num()
            || rule.rate_den != pin.rate.den()
            || rule.rounding_mode != pin.rounding
            || quote.rule_snapshot_hash != pin.rule_snapshot_hash
            || quote.legs.is_empty()
            || total(self.income.currency, quote.legs.iter().map(|leg| leg.tax))?.minor
                != number(source, "vat")?
            || quote
                .legs
                .iter()
                .any(|leg| leg.rule_id.as_str() != pin.rule_version_id.as_str())
        {
            return Err(invalid(
                "selected VAT terms differ from the signed document rule",
            ));
        }
        Ok(row)
    }
}

/// Book the cash entry inside the caller's scoped writer transaction. The adapter supplies
/// its deployment mode and rolls the entire transaction back on error.
pub async fn commit_selected_cash(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    selected: &SelectedCash,
    idem: &str,
    now: i64,
    standalone: bool,
) -> Result<String> {
    dispatch::authorize(ctx, command_ability("tax.commit"), standalone)?;
    dispatch::verify_org(db, ctx).await?;
    let request = Commit {
        filing_unit_id: selected.filing_unit.clone(),
        source_doc_id: selected.document.clone(),
        reporting_period: None,
    };
    commit(db, host, ctx, request, Some(selected), idem, now)
        .await?
        .ok_or_else(|| invalid("selected document requires an effective cash filing unit"))
}

pub(super) async fn commit(
    db: &mut impl TaxStorePort,
    host: &impl PackHost,
    ctx: &TenantCtx,
    req: Commit,
    selected: Option<&SelectedCash>,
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
    let input = TaxContext {
        filing_unit_id: unit.clone(),
        source_doc_id: req.source_doc_id.clone(),
    };
    if !matches!(
        kind,
        "cash_receipt" | "cash_refund" | "vat_advance_5" | "vat_advance_7" | "vat_advance_22"
    ) {
        if selected.is_some() {
            return Err(invalid("selected document is not a cash capture"));
        }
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
    let posting = if let Some(cash) = selected {
        cash.posting(db, ctx, source, &pack_row, &period, now)
            .await?
    } else {
        one(db,"SELECT j.id FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id WHERE j.org_id=$1 AND j.document_id=$2 AND j.book_code='RSBU' AND s.sealed_at<=$3",
            vec![org.into(),doc.into(),now.into()]).await?
    };
    let entry = field(&posting, "id")?;
    let existing=db.rows("SELECT tax_event_id,filing_unit_id FROM ru_usn_kudir_entry WHERE org_id=$1 AND source_entry_id=$2 AND lot_lattice_id IS NULL",vec![org.into(),entry.into()]).await?;
    if let Some(row) = existing.first() {
        if field(row, "filing_unit_id")? != unit.as_str() {
            return Err(conflict("cash already booked by another filing unit"));
        }
        let event = field(row, "tax_event_id")?;
        if let Some(cash) = selected {
            let vat = number(source, "vat")?;
            let committed = one(db, "SELECT e.context_snapshot_jcs,
                CASE WHEN EXISTS (SELECT 1 FROM tax_ledger_entry l WHERE l.org_id=e.org_id
                     AND l.event_id=e.id AND l.rule_id=$14) THEN 'posted' ELSE 'absent' END AS movement
                FROM ru_usn_kudir_entry b JOIN tax_event e
                ON e.org_id=b.org_id AND e.filing_unit_id=b.filing_unit_id AND e.id=b.tax_event_id
                WHERE b.org_id=$1 AND b.source_entry_id=$2 AND b.lot_lattice_id IS NULL
                AND b.filing_unit_id=$3 AND e.tenant_id=$4 AND e.source_doc_id=$5 AND e.id=$6
                AND e.pack_sha256=$7 AND e.rule_snapshot_hash=$8 AND e.event_status='COMMITTED'
                AND b.operation_date=$9 AND b.currency_code=$10 AND b.income_gr4_minor=$11
                AND b.expense_gr5_minor=0 AND b.entry_category='CASH_INCOME' AND b.primary_doc_ref_text=$12
                AND e.recorded_at_ms<=$13",
                vec![org.into(),entry.into(),unit.as_str().into(),ctx.tenant_id.as_str().into(),
                     doc.into(),event.into(),cash.policy.pack_sha256.as_str().into(),
                     cash.policy.rule_snapshot_hash.as_str().into(),date.to_string().into(),ccy.into(),
                     cash.income.minor.into(),field(source,"number")?.into(),now.into(),cash.policy.rule_version_id.as_str().into()]).await?;
            if field(&committed, "movement")? == "absent" {
                let (_, quote) = aifina_tax::adapters::events::read_committed_quote(field(
                    &committed,
                    "context_snapshot_jcs",
                )?)?;
                if vat != 0
                    || quote.legs.is_empty()
                    || quote.legs.iter().any(|leg| {
                        leg.rule_id.as_str() != cash.policy.rule_version_id.as_str()
                            || leg.tax.minor != 0
                            || leg.reporting_tax.minor != 0
                    })
                {
                    return Err(invalid("cash receipt differs from committed quote"));
                }
            }
        }
        return receipt(event).map(Some);
    }
    let active = effective_mode(db, org, unit, date, initial).await?;
    let current = active.as_str();
    let settings: Value = parse(field(source, "settings")?)?;
    let choice = if current == "EXEMPT_145" {
        settings["usnVatElection"].as_str().unwrap_or(current)
    } else {
        current
    };
    let period_end = selected.map(|_| field(&period, "period_end")).transpose()?;
    let windows = income_windows(db, org, date, ccy, now, doc, period_end).await?;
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
    if selected.is_some_and(|cash| cash.income != decision.net_receipt) {
        return Err(invalid(
            "projected cash income differs from signed assessment",
        ));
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
    let threshold_net = if selected.is_some() {
        income("live")?
            .unwrap_or_default()
            .checked_add(decision.net_receipt.minor)
            .ok_or_else(|| invalid("cash period income overflow"))?
    } else {
        decision.ytd_income_ex_vat.minor
    };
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
    // The universal commit counted gross cash. Keep its event count and apply the net cash projection.
    let updated=db.execute("UPDATE tax_threshold_state SET gross_amount_minor=$4,status=CASE WHEN $4>threshold_minor THEN 'BREACHED' ELSE 'BELOW' END,breached_at_ms=CASE WHEN $4>threshold_minor THEN COALESCE(breached_at_ms,$5) ELSE NULL END WHERE org_id=$1 AND filing_unit_id=$2 AND window_key=$3",
        vec![org.into(),unit.as_str().into(),window.into(),threshold_net.into(),now.into()]).await?;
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
