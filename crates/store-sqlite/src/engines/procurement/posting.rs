use super::*;
use crate::engines::bank::acquiring::{JournalMapping, group};
use aifina_core::domain::temporal::TemporalSlice;
use aifina_docs::model::AdvanceInvoiceLink;
use aifina_ledger::application::coa_profile_loader::{CoaLoaderConfig, CoaProfileLoader};
use aifina_ledger::application::intern_dimension_set::{
    Blake3DimensionSetService, DimensionSetConfig,
};
use aifina_ledger::application::posting_pipeline::PostingPipeline;
use aifina_ledger::domain::coa::{BookScope, LegSide, OffBalanceBridge};
use aifina_ledger::domain::dimensions::HotDimensionSlots;

pub(super) enum Purpose {
    Security(Security),
    Cost,
}
impl Purpose {
    pub(super) fn roles(&self) -> [&'static str; 2] {
        match self {
            Self::Security(Security::Cash) => ["security", "bank_cash"],
            Self::Security(Security::Issued) => ["issued", "bridge"],
            Self::Security(Security::Received) => ["received", "bridge"],
            Self::Cost => ["cogs", "main_production"],
        }
    }
}
pub(super) async fn commit(
    tx: &mut impl Writer,
    c: &Coordinates,
    p: &Policy,
    purpose: Purpose,
    amount: Money,
    now: i64,
) -> ResultOf<JournalEntryId> {
    let ctx = tx.tenant_ctx().clone();
    let extra = BTreeMap::from([(ExtraDimTypeCode::IgkRef, c.contract.clone())]);
    let dims = Blake3DimensionSetService::new(tx, DimensionSetConfig::new(1)?)
        .intern_dimension_set(&ctx, &extra, now)
        .await?
        .map(|i| i.dimension_set_id);
    let [dr, cr] = purpose.roles();
    let zero = Money::zero(amount.currency);
    let nu = if matches!(purpose, Purpose::Cost) {
        amount
    } else {
        zero
    };
    if let Purpose::Security(kind) = &purpose {
        let (book, role) = match kind {
            Security::Cash => (BookScope::Rsbu, "security"),
            Security::Issued => (BookScope::Mgmt, "management_issued"),
            Security::Received => (BookScope::Mgmt, "management_received"),
        };
        let slice = TemporalSlice {
            valid_on: c.date,
            known_at_ms: now,
        };
        let code = p.vat.coa_code(role)?;
        let version = tx.resolve_account_by_code(&ctx, book, code, slice).await?;
        if version.is_none() {
            let profile = p.vat.coa_code(&format!("profile_{role}"))?;
            CoaProfileLoader::new(tx, &CoaLoaderConfig::new(1)?)
                .bootstrap_organization_coa(&ctx, profile, amount.currency, c.date, now)
                .await?;
        }
    }
    let code = |role| p.vat.coa_code(role);
    let pair = (code(dr)?.into(), code(cr)?.into(), amount, nu);
    let mut mapping = JournalMapping::from_valuations(vec![pair], amount.currency);
    for role in [dr, cr] {
        let management = p.vat.coa_code(&format!("management_{role}"))?;
        mapping.map_management(code(role)?, management);
    }
    let mut posting = group(tx, &ctx, c.date, &[], &mapping, now).await?;
    for entry in &mut posting.entries {
        if cr == "bridge" {
            let [debit, credit] = entry.lines.as_mut_slice() else {
                return Err(invalid("expected guarantee pair"));
            };
            [debit.leg, credit.leg] = OffBalanceBridge::build_single_off_balance_legs(
                debit.leg.account_version_id.clone(),
                credit.leg.account_version_id.clone(),
                LegSide::Debit,
                amount,
            )?;
        }
        for line in &mut entry.lines {
            line.leg.hot_slots = HotDimensionSlots {
                party_id: Some(c.party.clone()),
                contract_id: Some(c.contract.clone()),
                direction_id: Some(c.direction.clone()),
                article_id: Some(c.article.clone()),
                open_item_id: None,
            };
            line.leg.extra_dims.clone_from(&extra);
            line.dimension_set_id.clone_from(&dims);
        }
    }
    let sealed = PostingPipeline::commit_posting_group(tx, posting, now).await?;
    Ok(sealed.identities[0].id.clone())
}
fn settlement(c: &Coordinates, doc: &DocumentId, amount: Money) -> serde_json::Value {
    json!({"documentId":doc,"side":"AR","partyId":c.party,"contractId":c.contract,
        "directionId":c.direction,"articleId":c.article,"economicDate":c.date,"occurredOn":c.date,
        "amount":amount,"buBase":amount,"nuBase":amount,"functionalCurrency":amount.currency,
        "extraDims":{ExtraDimTypeCode::IgkRef.as_str():&c.contract},"rounding":RoundingMode::HalfUp})
}
fn rub(n: i64) -> ResultOf<Money> {
    Money::new(n, CurrencyCode::RUB).map_err(invalid)
}
async fn vat_command(
    tx: &mut impl Writer,
    key: &str,
    body: serde_json::Value,
    now: i64,
) -> ResultOf<()> {
    let org = tx.org_id();
    let idem = aifina_core::jcs_sha256_hex(&body).map_err(invalid)?;
    let body = canonicalize_jcs_string(&body).map_err(invalid)?;
    vat::dispatch::dispatch(&mut tx.vat_books(), &org, key, &body, &idem, now)
        .await?
        .ok_or_else(|| invalid("unknown VAT operation"))?;
    Ok(())
}
/// Post or replay a confirmed receipt on its settlement command transaction.
pub async fn receive_advance(
    tx: &mut impl Writer,
    c: &Coordinates,
    r: &Receipt,
    now: i64,
) -> ResultOf<JournalEntryId> {
    super::lock_contract(tx, c, tx.org_id()).await?;
    let p = Policy::load(tx, c.date, now).await?;
    let org = tx.org_id();
    tx.data().lock(org.as_str(), r.statement.as_str()).await?;
    let rows=tx.data().rows("SELECT CAST(t.amount_minor AS TEXT) AS amount,t.journal_entry_id,oi.id AS item,(SELECT a.vat_invoice_id FROM ru_vat_advance_ledger a WHERE a.org_id=t.org_id AND a.open_item_id=oi.id) AS invoice FROM bnk_statement_tx t JOIN procurement_contract p ON p.org_id=t.org_id AND p.account_id=t.account_id
        JOIN doc_header h ON h.org_id=p.org_id AND h.id=$4 AND h.contract_id=p.local_contract_id AND h.party_id=$5 AND h.total_minor=t.amount_minor AND h.currency=t.currency_code AND h.economic_date=t.booking_date
        LEFT JOIN fin_open_item oi ON oi.org_id=t.org_id AND oi.source_entry_id=t.journal_entry_id AND oi.contract_id=h.contract_id AND oi.party_id=h.party_id AND oi.item_kind='AR_ADVANCE' AND oi.orig_amount_minor=t.amount_minor AND oi.source_document_id=h.id AND EXISTS (SELECT 1 FROM fin_entry_seal s JOIN fin_journal_line l ON l.org_id=s.org_id AND l.entry_id=s.entry_id JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id WHERE s.org_id=oi.org_id AND s.entry_id=oi.source_entry_id AND l.side='debit' AND a.code=$10 AND l.amount_minor=t.amount_minor)
        WHERE t.org_id=$1 AND t.id=$2 AND p.id=$3 AND t.currency_code='RUB' AND t.is_credit AND t.status='POSTED_SETTLED' AND t.booking_date=$6 AND (p.status='ACTIVE_EXECUTION' OR (p.status IN ('EIS_ACCEPTED','CLOSED') AND t.journal_entry_id IS NOT NULL)) AND p.effective_on<=t.booking_date AND p.local_contract_id=$7 AND p.external_uuid=$8
        AND EXISTS(SELECT 1 FROM party_identifier i JOIN party_identifier_scheme s ON s.id=i.scheme_id WHERE i.org_id=t.org_id AND i.party_id=h.party_id AND s.scheme_key='ru.inn' AND i.valid_from<=$9 AND (i.valid_to IS NULL OR i.valid_to>$9) AND i.value=t.counterparty_inn AND i.superseded_at IS NULL)",vec![org.as_str().into(),r.statement.as_str().into(),c.identity.as_str().into(),r.document.as_str().into(),c.party.as_str().into(),c.date.to_string().into(),c.contract.as_str().into(),c.external_uuid.as_str().into(),c.date.to_utc_midnight_ms().map_err(invalid)?.into(),p.vat.coa_code("earmarked")?.into()]).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("missing unique settled advance receipt"));
    };
    let book = |item: &str| json!({"filingUnitId":c.filing_unit,"sourceDocId":r.document,"buyerPartyId":c.party,"contractId":c.contract,"openItemId":item,"invoiceKind":"ADVANCE_ASCHF","number":r.invoice_number,"kvoCode":"02"});
    if let Some(id) = row.get("journal_entry_id") {
        let item = row.get("item").ok_or_else(conflict)?;
        if !row.contains_key("invoice") {
            vat_command(tx, "ru.vat.advance.open", book(item), now).await?;
        }
        return id.parse().map_err(invalid);
    }
    let amount = rub(row["amount"].parse().map_err(invalid)?)?;
    let mut payment = settlement(c, &r.document, amount);
    let rate_code = format!("{}/{}", p.rate.num(), p.rate.den());
    payment["advanceVatBasis"] = json!({"rate":p.rate,"rounding":RoundingMode::HalfUp,
        "rateCode":rate_code,"vatSubaccountCode":p.vat.coa_code("vat_advance_received")?,"taxExempt":false});
    let cmd = serde_json::from_value(payment).map_err(invalid)?;
    let cash = p.vat.coa_code("earmarked")?;
    let coord = RuAdvanceVat76Coordinator::from_pack(&p.vat)?;
    let advance_account = p.vat.coa_code("buyer_advance")?;
    let receipt = {
        let mut repo = tx.settlement_for_account(cash);
        if repo.org_id() != org
            || repo.load_settlement_account_map().await?.is_none_or(|a| {
                a.statutory_cash_code != cash || a.statutory_ar_advance_code != advance_account
            })
        {
            return Err(invalid("earmarked settlement account mismatch"));
        }
        SettlementAllocationEngine::new(&mut repo, &coord, SettlementConfig::new(1000, 1000)?)
            .post_payment(cmd, now)
            .await?
    };
    let item = receipt
        .advance_open_item_id
        .ok_or_else(|| invalid("receipt did not open an advance"))?;
    vat_command(tx, "ru.vat.advance.open", book(item.as_str()), now).await?;
    if tx.data().execute("UPDATE bnk_statement_tx SET journal_entry_id=$3 WHERE org_id=$1 AND id=$2 AND journal_entry_id IS NULL",vec![org.as_str().into(),r.statement.as_str().into(),receipt.entry_id.as_str().into()]).await?!=1{return Err(conflict());}
    Ok(receipt.entry_id)
}

pub(super) async fn accept(
    tx: &mut impl Writer,
    c: &Coordinates,
    p: &Policy,
    mut eis: Acceptance,
    (custody, xsd): (&dyn FileCustodyPort, &dyn XsdValidator),
    now: i64,
) -> ResultOf<(JournalEntryId, CustodyBlobRef)> {
    let org = tx.org_id();
    let (doc, mut title, original) = (&mut eis.document, eis.title, eis.original);
    let h = &doc.header;
    let total = h.totals.gross;
    if title.transfer_only
        || h.buyer_accept_code != Some(BuyerAcceptCode::Full)
        || h.accepted_on != Some(c.date)
        || h.economic_date != c.date
        || total.currency != CurrencyCode::RUB
    {
        return Err(invalid("full EIS acceptance required"));
    }
    let rows=tx.data().rows("SELECT p.igk_code FROM procurement_contract p JOIN doc_header h ON h.org_id=p.org_id AND h.contract_id=p.local_contract_id WHERE p.org_id=$1 AND p.id=$2 AND p.local_contract_id=$3 AND p.external_uuid=$4 AND p.status='ACTIVE_EXECUTION' AND p.effective_on<=$5 AND p.contract_total_minor=$6 AND h.id=$7 AND h.total_minor=$8 AND h.total_tax_minor=$9 AND h.economic_date=$5 AND h.currency='RUB' AND h.party_id=$10",vec![org.as_str().into(),c.identity.as_str().into(),c.contract.as_str().into(),c.external_uuid.as_str().into(),c.date.to_string().into(),total.minor.into(),h.id.as_str().into(),h.totals.net.minor.into(),h.totals.vat.minor.into(),c.party.as_str().into()]).await?;
    let [contract] = rows.as_slice() else {
        return Err(conflict());
    };
    let verified = custody.verify_custody_integrity(&org, &original).await?;
    if !verified.intact
        || verified.blob_ref != original
        || verified.actual_sha256_hex != verified.expected_sha256_hex
        || original.0 != format!("vault://sha256/{}", verified.actual_sha256_hex)
    {
        return Err(invalid("EIS original integrity mismatch"));
    }
    let advances=tx.data().rows("SELECT i.id, v.id AS invoice,v.number,CAST(v.invoice_date AS TEXT) AS day,i.source_document_id,CAST(i.open_amount_minor AS TEXT) AS amount,CAST(i.open_vat_minor AS TEXT) AS vat
        FROM fin_open_item i LEFT JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
        LEFT JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id WHERE i.org_id=$1 AND i.contract_id=$2 AND i.party_id=$3 AND i.item_kind='AR_ADVANCE' AND i.book_code='RSBU' AND i.status='OPEN' AND i.currency='RUB' AND i.economic_date<=$4 ORDER BY v.invoice_date,v.number,i.id",vec![org.as_str().into(),c.contract.as_str().into(),c.party.as_str().into(),c.date.to_string().into()]).await?;
    doc.advance_invoices.clear();
    let mut offset = Money::zero(total.currency);
    for a in &advances {
        offset = offset
            .checked_add(rub(a["amount"].parse().map_err(invalid)?)?)
            .map_err(invalid)?;
        doc.advance_invoices.push(AdvanceInvoiceLink {
            id: PrefixedUlid::generate("lnk").map_err(invalid)?,
            advance_invoice_id: a["source_document_id"].parse().map_err(invalid)?,
            invoice_number: a
                .get("number")
                .ok_or_else(|| invalid("unregistered advance invoice"))?
                .clone(),
            invoice_date: a["day"].parse().map_err(invalid)?,
        });
    }
    if offset.minor > total.minor {
        return Err(invalid("advance exceeds accepted sale"));
    }
    aifina_docs::scaled_qty_price::validate_document(doc)?;
    title.igk = Some(contract["igk_code"].clone());
    let xml = xml::upd(doc, &title, xsd)?;
    let source = custody
        .put_immutable_blob(&org, &xml.bytes, "application/xml", &xml.filename)
        .await?;
    let date = c.date.to_string();
    let production = p.vat.coa_code("main_production")?;
    let keys = [org.as_str(), c.contract.as_str(), production, &date];
    let costs = tx.data().rows(COST, keys.map(Into::into).into()).await?;
    let cost = cost_basis(c.date, &costs)?;
    let cmd = serde_json::from_value(settlement(c, &h.id, total)).map_err(invalid)?;
    let coord = RuAdvanceVat76Coordinator::from_pack(&p.vat)?;
    let sale = SettlementAllocationEngine::new(tx, &coord, SettlementConfig::new(1000, 1000)?)
        .post_invoice(cmd, now)
        .await?;
    let mut clears = Vec::new();
    for a in advances {
        let batch=tx.data().rows("SELECT l.batch_id FROM fin_settlement_leg l JOIN fin_settlement_leg d ON d.org_id=l.org_id AND d.batch_id=l.batch_id WHERE l.org_id=$1 AND l.open_item_id=$2 AND d.open_item_id=$3 AND l.delta_amount_minor=$4",vec![org.as_str().into(),a["id"].as_str().into(),sale.open_item_id.as_ref().ok_or_else(conflict)?.as_str().into(),(-a["amount"].parse::<i64>().map_err(invalid)?).into()]).await?;
        let [b] = batch.as_slice() else {
            return Err(invalid("advance allocation mismatch"));
        };
        clears.push(json!({"advanceInvoiceId":a["invoice"],"clearVat":rub(a["vat"].parse().map_err(invalid)?)?,"settlementBatchId":b["batch_id"]}));
    }
    let (key, body) = if clears.is_empty() {
        let body = json!({"filingUnitId":c.filing_unit,"sourceDocId":h.id,"vatPeriod":vat::vat_period_for_date(c.date),"sheetKind":"main","kvoCode":"01","buyerPartyId":c.party,"issueInvoice":{"invoiceKind":"SHIPMENT_UPD1","number":title.number,"counterpartyId":c.party}});
        ("ru.vat.sales_book.record", body)
    } else {
        let body = json!({"filingUnitId":c.filing_unit,"sourceDocId":h.id,"buyerPartyId":c.party,"contractId":c.contract,"shipmentSfNo":title.number,"salesKvo":"01","advanceDeductionKvo":"22","clearedAdvances":clears});
        ("ru.vat.advance.clear", body)
    };
    vat_command(tx, key, body, now).await?;
    let book = tx
        .data()
        .rows(
            "SELECT s.id FROM tax_event e
         JOIN ru_vat_invoice i ON i.org_id=e.org_id AND i.tax_event_id=e.id
         JOIN ru_vat_sales_book s ON s.org_id=i.org_id AND s.vat_invoice_id=i.id
         WHERE e.org_id=$1 AND e.source_doc_id=$2 AND s.filing_unit_id=$3
           AND i.invoice_kind='SHIPMENT_UPD1' AND s.kvo_code='01' AND s.sheet_kind='main'
           AND i.currency_code='RUB' AND s.currency_code=i.currency_code
           AND s.base_22_minor+s.base_10_minor+s.base_7_minor+s.base_5_minor+s.base_0_minor+s.col_14a_pre2026_base_minor=$4
           AND s.vat_22_minor+s.vat_10_minor+s.vat_7_minor+s.vat_5_minor+s.col_17a_pre2026_vat20_minor=$5
           AND i.net_minor=$4 AND i.vat_minor=$5 AND i.gross_minor=$6 AND s.sales_gross_minor=$6",
            vec![
                org.as_str().into(),
                h.id.as_str().into(),
                c.filing_unit.as_str().into(),
                h.totals.net.minor.into(),
                h.totals.vat.minor.into(),
                total.minor.into(),
            ],
        )
        .await?;
    if book.len() != 1 {
        return Err(conflict());
    }
    if cost.minor > 0 {
        commit(tx, c, p, Purpose::Cost, cost, now).await?;
    }
    let margin = h.totals.net.checked_sub(cost).map_err(invalid)?;
    let profit = margin.minor.max(0);
    if tx.data().execute("UPDATE procurement_contract SET status='EIS_ACCEPTED',accepted_on=$3,confirmed_profit_minor=$4,updated_at_ms=$5 WHERE org_id=$1 AND id=$2 AND status='ACTIVE_EXECUTION'",vec![org.as_str().into(),c.identity.as_str().into(),c.date.to_string().into(),profit.into(),now.into()]).await?!=1{return Err(conflict());}
    Ok((sale.entry_id, source.blob_ref))
}
pub(super) fn cost_basis(day: BusinessDate, rows: &[BTreeMap<String, String>]) -> ResultOf<Money> {
    let movement = |r: &BTreeMap<String, String>, key: &str| {
        let date = r["day"].parse().map_err(invalid)?;
        Ok((date, 0, r[key].parse().map_err(invalid)?))
    };
    let balance = |key| {
        let facts = rows
            .iter()
            .map(|r| movement(r, key))
            .collect::<ResultOf<Vec<_>>>()?;
        aifina_ledger::domain::registers::balance_as_of(day, None, facts)
    };
    let bu = balance("bu")?;
    if rows.is_empty() || bu < 0 || bu != balance("nu")? {
        return Err(invalid("unreconciled contract cost basis"));
    }
    rub(bu)
}
pub(super) const COST:&str="SELECT e.occurred_on AS day,
    CAST(CASE WHEN l.side='debit' THEN l.amount_minor ELSE -l.amount_minor END AS TEXT) AS bu,CAST(CASE WHEN l.side='debit' THEN l.nu_amount_minor ELSE -l.nu_amount_minor END AS TEXT) AS nu
    FROM fin_journal_line l JOIN fin_account_version a ON a.org_id=l.org_id AND a.id=l.account_version_id
    JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
    JOIN fin_dimension_set_entry d ON d.org_id=l.org_id AND d.dimension_set_id=l.dimension_set_id AND d.dim_type_code='IGK_REF'
    WHERE l.org_id=$1 AND d.target_ulid=$2 AND a.code=$3 AND e.book_code='RSBU' AND e.occurred_on<=$4 AND l.currency='RUB'";
