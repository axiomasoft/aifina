use super::*;

pub(super) struct TaxPersistInput<'a> {
    pub(super) header: &'a Row,
    pub(super) pack: &'a LoadedPack,
    pub(super) unit: &'a TaxId,
    pub(super) period: &'a str,
    pub(super) snapshot: &'a str,
    pub(super) cash: &'a [(String, bool, i64, JournalEntryId)],
    pub(super) source_entry_id: &'a str,
    pub(super) status: &'a str,
    pub(super) idempotency_key: &'a str,
    pub(super) deltas: &'a [SellerTaxDelta],
    pub(super) now: i64,
}

pub(super) async fn persist_tax(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: TaxPersistInput<'_>,
) -> Result<TaxId> {
    let TaxPersistInput {
        header: h,
        pack,
        unit,
        period,
        snapshot: snap,
        source_entry_id: src_entry,
        cash,
        status,
        idempotency_key: idem,
        deltas,
        now,
    } = input;
    let (org, date, ccy, evt) = (
        ctx.org_id.as_str(),
        h["period_end"].as_str(),
        h["currency"].as_str(),
        TaxId::generate(),
    );
    let basis = deltas
        .iter()
        .try_fold(0i64, |a, d| a.checked_add(i64::from(d.sign) * d.base_minor))
        .ok_or_else(|| invalid("basis overflow"))?;
    let reason = if deltas.iter().any(|d| d.tax_minor > 0) {
        "TAXABLE"
    } else {
        "EXEMPT"
    };
    db.execute(
        "INSERT INTO tax_event(id,tenant_id,org_id,filing_unit_id,idempotency_key,source_doc_type,source_doc_id,event_status,
         economic_date,tax_point_date,reporting_period,recorded_at_ms,pack_semver,pack_sha256,rule_snapshot_hash,currency_code,
         currency_exponent,fx_rate_num,fx_rate_den,supply_jurisdiction_id,taxability_reason,reporting_basis_minor,context_snapshot_jcs)
         VALUES($1,$2,$3,$4,$5,'SELLER_REPORT',$6,$7,$8,$8,$9,$10,$11,$12,$13,$14,$15,1,1,$16,$17,$18,$19)",
        bind![evt.as_str(), ctx.tenant_id.as_str(), org, unit.as_str(), idem, h["document_id"].as_str(), status, date, period,
            now, pack.semver.as_str(), pack.installed.pack_sha256(), pack.installed.rule_snapshot_hash(), ccy, pack.exponent,
            pack.jurisdiction_id.as_str(), reason, basis, snap],
    ).await?;
    let vp = if period.len() == 7 {
        period.to_owned()
    } else {
        format!(
            "{}-Q{}",
            &date[..4],
            (date
                .get(5..7)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1)
                - 1)
                / 3
                + 1
        )
    };
    for (day, expense, amount, entry) in cash {
        let day = day.as_str();
        let op = BusinessDate::parse(day).map_err(invalid)?.inner();
        let (category, income, cost) = if *expense {
            ("SERVICE_MAT_EXPENSE", 0, *amount)
        } else {
            ("CASH_INCOME", *amount, 0)
        };
        db.execute("INSERT INTO ru_usn_kudir_entry(org_id,id,filing_unit_id,tax_event_id,source_entry_id,currency_code,book_section,tax_year,quarter_no,operation_date,primary_doc_ref_text,operation_content,entry_category,income_gr4_minor,expense_gr5_minor,ytd_income_minor)
            SELECT $1,$2,$3,$4,$5,$6,'SEC1_USN',$7,$8,$9,$10,'SELLER_REPORT',$11,$12,$13,
              $12+coalesce(sum(income_gr4_minor),0) FROM ru_usn_kudir_entry WHERE org_id=$1 AND filing_unit_id=$3 AND tax_year=$7 AND operation_date<=$9",
            bind![org,TaxId::generate().to_string(),unit.as_str(),evt.as_str(),entry.as_str(),ccy,i64::from(op.year()),i64::from((op.month()-1)/3+1),day,h["document_id"].as_str(),category,income,cost]).await?;
    }
    for (idx, d) in deltas.iter().enumerate() {
        let eid = TaxId::generate();
        let mut meta: Value = serde_json::from_str(&d.metadata_json).map_err(invalid)?;
        meta["sellerEntryKind"] = json!(d.entry_kind);
        let ek = match d.entry_kind.as_str() {
            "TAX_OUTPUT" => "TAX_OUTPUT",
            "TAX_INPUT" => "TAX_INPUT",
            "UPD_EXPENSE" if d.tax_minor > 0 => "TAX_INPUT",
            "NON_DEDUCTIBLE_PENALTY" => "BOOK_TAX_DIFF_PERM",
            _ => "TAX_BASE",
        };
        let mj = Param::Json(canonicalize_jcs_string(&meta).map_err(invalid)?);
        db.execute(
            "INSERT INTO tax_ledger_entry(id,org_id,event_id,filing_unit_id,jurisdiction_id,entry_kind,sign,base_amount_minor,
             tax_amount_minor,reporting_base_minor,reporting_tax_minor,currency_code,reporting_currency,gl_account_code,
             tax_point_date,reporting_period,recorded_at_ms,metadata_json)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$8,$9,$10,$10,NULLIF($11,''),$12,$13,$14,json(CAST($15 AS TEXT)))",
            bind![eid.as_str(), org, evt.as_str(), unit.as_str(), pack.jurisdiction_id.as_str(), ek, i64::from(d.sign),
                d.base_minor, d.tax_minor, ccy, d.gl_account_code.as_deref().unwrap_or(""), date, period, now, mj],
        ).await?;
        for (tag, s) in &d.tags {
            db.execute("INSERT INTO tax_entry_tag(org_id,ledger_entry_id,tag_code,tag_sign) VALUES($1,$2,$3,$4)",
                bind![org, eid.as_str(), tag.as_str(), i64::from(*s)]).await?;
        }
        let kvo = meta["kvo"].as_str().unwrap_or("");
        if meta["base_kind"] == "LOGISTICS" && d.tax_minor > 0 {
            let party = one(
                db,
                "SELECT party_id FROM cat_contract WHERE org_id=$1 AND id=$2",
                bind![org, h["contract_id"].as_str()],
            )
            .await?;
            let seller = party["party_id"].as_str();
            let invoice = TaxId::generate();
            let book = TaxId::generate();
            let reference = meta["document_ref"]
                .as_str()
                .ok_or_else(|| invalid("missing UPD"))?;
            let accepted = meta["economic_date"]
                .as_str()
                .ok_or_else(|| invalid("missing offset date"))?;
            let net = d.base_minor - d.tax_minor;
            db.execute("INSERT INTO ru_vat_invoice(org_id,id,tax_event_id,direction,invoice_kind,number,invoice_date,counterparty_id,currency_code,net_minor,vat_minor,gross_minor,created_at_ms)
                VALUES($1,$2,$3,'RECEIVED','SHIPMENT_UPD1',$4,$5,$6,$7,$8,$9,$10,$11)",
                bind![org,invoice.as_str(),evt.as_str(),reference,accepted,seller,ccy,net,d.tax_minor,d.base_minor,now]).await?;
            db.execute("INSERT INTO ru_vat_purchase_book(org_id,id,filing_unit_id,vat_period,kvo_code,vat_invoice_id,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,deductible_vat_minor,source_entry_id,allocation_key,created_at_ms)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
                bind![org,book.as_str(),unit.as_str(),vp.as_str(),kvo,invoice.as_str(),seller,accepted,ccy,d.base_minor,d.tax_minor,src_entry,reference,now]).await?;
            db.execute("INSERT INTO ru_vat_book_line_rate(org_id,id,book_kind,purchase_book_id,vat_rate_code,currency_code,base_minor,vat_minor,created_at_ms)
                VALUES($1,$2,'PURCHASE',$3,$4,$5,$6,$7,$8)",
                bind![org,TaxId::generate().to_string(),book.as_str(),meta["rate_code"].as_str().ok_or_else(||invalid("rate"))?,ccy,net,d.tax_minor,now]).await?;
        }
        if d.entry_kind == "TAX_OUTPUT" && !kvo.is_empty() {
            let (s, rc) = (
                i64::from(d.sign),
                meta["rate_code"].as_str().unwrap_or("22/122"),
            );
            let (gross, vat) = (s * d.base_minor, s * d.tax_minor);
            let ex = gross - vat;
            let alloc = format!(
                "{}:{idx}",
                meta["fingerprint"]
                    .as_str()
                    .or(meta["period_key"].as_str())
                    .unwrap_or("line")
            );
            let (b22, v22, b10, v10, b7, v7, b5, v5, b0) = match rc {
                "22" | "22/122" => (ex, vat, 0, 0, 0, 0, 0, 0, 0),
                "10" | "10/110" => (0, 0, ex, vat, 0, 0, 0, 0, 0),
                "7" | "7/107" => (0, 0, 0, 0, ex, vat, 0, 0, 0),
                "5" | "5/105" => (0, 0, 0, 0, 0, 0, ex, vat, 0),
                _ => (0, 0, 0, 0, 0, 0, 0, 0, ex),
            };
            let sb = PrefixedUlid::generate("vsb").map_err(invalid)?;
            db.execute(
                "INSERT INTO ru_vat_sales_book(org_id,id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,currency_code,
                 sales_gross_minor,base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,base_5_minor,
                 vat_5_minor,base_0_minor,source_entry_id,allocation_key,created_at_ms)
                 VALUES($1,$2,$3,$4,'main',0,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
                bind![org, sb.as_str(), unit.as_str(), vp.as_str(), kvo, ccy, gross, b22, v22, b10, v10, b7, v7, b5, v5, b0, src_entry, alloc, now],
            ).await?;
            let br = PrefixedUlid::generate("vbr").map_err(invalid)?.to_string();
            db.execute("INSERT INTO ru_vat_book_line_rate(org_id,id,book_kind,sales_book_id,vat_rate_code,currency_code,base_minor,vat_minor,created_at_ms) VALUES($1,$2,'SALES',$3,$4,$5,$6,$7,$8)",
                bind![org, br, sb.as_str(), rc, ccy, ex, vat, now]).await?;
        }
    }
    Ok(evt)
}

// Older signed guests omit logistics. Resolve the service from the same signed,
// date-bound rates and chart, without posting twice when a guest supplies it.
pub(super) fn logistics(
    req: &SellerTaxRequest,
    snap: &str,
    deltas: &mut Vec<SellerTaxDelta>,
) -> Result<()> {
    let mut services = req
        .lines
        .iter()
        .filter(|l| l.operation == "LOGISTICS")
        .peekable();
    if services.peek().is_none() {
        return Ok(());
    }
    let snap: Value = serde_json::from_str(snap).map_err(invalid)?;
    let policy = &snap["policy"];
    let missing = || invalid("incomplete logistics UPD");
    let mut emitted = std::collections::BTreeSet::new();
    for delta in deltas.iter() {
        let meta: Value = serde_json::from_str(&delta.metadata_json).map_err(invalid)?;
        if meta["base_kind"] == "LOGISTICS" {
            emitted.insert(meta["fingerprint"].as_str().ok_or_else(missing)?.to_owned());
        }
    }
    for line in services.filter(|l| !emitted.contains(&l.fingerprint)) {
        let gross = line
            .net_for_pay
            .minor
            .checked_neg()
            .filter(|n| *n > 0)
            .ok_or_else(missing)?;
        let doc = line
            .document_ref
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(missing)?;
        let day = line.economic_date.ok_or_else(missing)?;
        let code = line.vat_rate_code.as_deref().ok_or_else(missing)?;
        let rate = &policy["rates"][code];
        let n = rate["rate_num"].as_i64().ok_or_else(missing)?;
        let den = rate["rate_den"].as_i64().ok_or_else(missing)?;
        let mode = serde_json::from_value(rate["rounding_mode"].clone()).map_err(invalid)?;
        let vat =
            aifina_core::div_rounded(i128::from(gross) * i128::from(n), i128::from(den), mode)
                .map_err(invalid)?;
        require((0..=i128::from(gross)).contains(&vat), "invalid input VAT")?;
        let tax = if req.input_vat_deductible {
            i64::try_from(vat).map_err(invalid)?
        } else {
            0
        };
        let kvo = if tax > 0 {
            policy["kvo_upd"].as_str().ok_or_else(missing)?
        } else {
            ""
        };
        let meta = json!({"base_kind":"LOGISTICS","document_ref":doc,"economic_date":day,"rate_code":code,"rule_code":rate["rule_code"],"fingerprint":line.fingerprint,"kvo":kvo,"pack_sha256":snap["pack_sha256"],"rule_snapshot_hash":snap["rule_snapshot_hash"]});
        deltas.push(SellerTaxDelta {
            entry_kind: "UPD_EXPENSE".into(),
            sign: 1,
            base_minor: gross,
            tax_minor: tax,
            gl_account_code: Some(
                policy["accounts"]["selling_expense"]
                    .as_str()
                    .ok_or_else(missing)?
                    .into(),
            ),
            tags: if tax > 0 {
                vec![(format!("KVO:{kvo}"), 1)]
            } else {
                vec![]
            },
            metadata_json: canonicalize_jcs_string(&meta).map_err(invalid)?,
        });
    }
    Ok(())
}
