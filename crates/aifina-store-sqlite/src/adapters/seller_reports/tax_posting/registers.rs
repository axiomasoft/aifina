use super::*;

pub(super) struct TaxPersistInput<'a> {
    pub(super) header: &'a Row,
    pub(super) pack: &'a LoadedPack,
    pub(super) unit: &'a TaxId,
    pub(super) period: &'a str,
    pub(super) snapshot: &'a str,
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
