//! Invoke the signed RU seller-tax procedure on `post` and persist tax/register/GL/stock deltas.
use super::*;
use crate::engines::marketplaces::{InstalledSellerTaxPack, SellerTaxDelta, SellerTaxRequest};
use aifina_core::{CurrencyCode, Money, QtyMicro, TaxId};
use aifina_ledger::domain::{
    coa::{BookScope, LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use aifina_tax::{
    adapters::dispatch::PackHost,
    domain::pack::{Archive, Manifest, PackData},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaxPostPayload {
    filing_unit_id: TaxId,
    #[serde(default)]
    marketplace_inn: Option<String>,
    #[serde(default)]
    wb_netting_period: Option<String>,
    #[serde(default)]
    ozon_premium_policy: Option<String>,
    #[serde(default)]
    wb_reward: Option<reward_period::RewardPeriodCommand>,
    #[serde(default)]
    stock_items: BTreeMap<String, stock_posting::StockLineSpec>,
    #[serde(default)]
    recovered_lines: Vec<ReportLine>,
}

struct LoadedPack {
    installed: InstalledSellerTaxPack,
    data: PackData,
    manifest: Manifest,
    semver: String,
    jurisdiction_id: String,
    exponent: i64,
    deduction_mode: String,
    module_bytes: Option<Vec<u8>>,
}

impl LoadedPack {
    fn role(&self, name: &str) -> Result<String> {
        let raw = self
            .data
            .catalog_attrs
            .get("seller_tax_roles")
            .and_then(|g| g.get("default"))
            .and_then(|s| s.get(name))
            .ok_or_else(|| invalid(format!("missing seller_tax_roles.{name}")))?;
        Ok(self.data.accounts.get(raw).unwrap_or(raw).clone())
    }
    fn default_wb_mode(&self) -> &str {
        self.data
            .catalog_attrs
            .get("seller_tax_wb")
            .and_then(|g| g.get("policy"))
            .and_then(|p| p.get("default_netting_period"))
            .map(String::as_str)
            .unwrap_or("MONTHLY_UPD_TRUEUP")
    }
}

fn verifying_key(trust_jcs: &str, sig_meta: Option<&str>) -> Result<String> {
    let pick = |v: &Value| -> Option<String> {
        for k in ["verifyingKeyHex", "publisherVerifyingKeyHex"] {
            if let Some(s) = v
                .get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                return Some(s.to_owned());
            }
        }
        let root: Value = serde_json::from_str(v.get("root").and_then(Value::as_str)?).ok()?;
        root.pointer("/signed/keys")?
            .as_object()?
            .values()
            .find_map(|k| {
                k.pointer("/keyval/public")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
    };
    if let Some(k) = pick(&serde_json::from_str::<Value>(trust_jcs).map_err(invalid)?) {
        return Ok(k);
    }
    if let Some(raw) = sig_meta
        && let Ok(v) = serde_json::from_str::<Value>(raw)
        && let Some(k) = pick(&v)
    {
        return Ok(k);
    }
    Err(invalid("missing verifying key for installed tax pack").with_status(403))
}

async fn load_pack(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    unit: &TaxId,
    date: &str,
    now: i64,
) -> Result<LoadedPack> {
    let row = one(
        db,
        "SELECT i.id AS pack_id,i.semver,i.content_sha256,i.manifest_jcs,i.pack_data_jcs,i.trust_state_jcs,
         u.jurisdiction_id,CAST(u.reporting_exponent AS TEXT) AS exponent,r.deduction_mode,CAST(p.signature_meta AS TEXT) AS sig_meta
         FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id
         JOIN tax_pack_install i ON i.org_id=u.org_id AND i.tenant_id=u.tenant_id AND i.id=r.pack_install_id
         LEFT JOIN regc_package p ON p.id=i.package_id
         WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 AND u.effective_from<=$4
           AND (u.effective_to IS NULL OR u.effective_to>$4) AND u.recorded_at_ms<=$5
           AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$5)",
        bind![ctx.org_id.as_str(), ctx.tenant_id.as_str(), unit.as_str(), date, now],
    ).await?;
    let pack_bytes = db.pack_bytes(ctx.org_id.as_str(), &row["pack_id"]).await?;
    require(
        hex::encode(Sha256::digest(&pack_bytes)) == row["content_sha256"],
        "installed pack digest mismatch",
    )?;
    let module_bytes = db
        .module(ctx.org_id.as_str(), &row["pack_id"])
        .await
        .ok()
        .filter(|b| !b.is_empty());
    let (pack_b64, mod_b64) = (
        STANDARD.encode(&pack_bytes),
        module_bytes.as_deref().map(|b| STANDARD.encode(b)),
    );
    let dec = aifina_parser_sandbox::atcp_archive::decode_archive(&pack_b64, mod_b64.as_deref())?;
    let archive = Archive {
        bytes: dec.bytes,
        manifest: dec.archive.manifest,
        signature: dec.archive.signature,
        files: dec.archive.files,
        module: dec.module,
    };
    let pubkey = verifying_key(
        &row["trust_state_jcs"],
        row.get("sig_meta").map(String::as_str),
    )?;
    Ok(LoadedPack {
        installed: InstalledSellerTaxPack::from_signed_archive(&archive, &pubkey)?,
        manifest: serde_json::from_str(&row["manifest_jcs"]).map_err(invalid)?,
        data: serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?,
        semver: row["semver"].clone(),
        jurisdiction_id: row["jurisdiction_id"].clone(),
        exponent: field(&row, "exponent")?,
        deduction_mode: row["deduction_mode"].clone(),
        module_bytes,
    })
}

type GlPair = (String, String, i64, i64, bool);

async fn seal_pairs(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    pairs: &[GlPair],
    key: &str,
    now: i64,
) -> Result<Option<JournalEntryId>> {
    let active: Vec<_> = pairs.iter().filter(|p| p.2 > 0).collect();
    if active.is_empty() {
        return Ok(None);
    }
    let (org, date): (&str, BusinessDate) = (ctx.org_id.as_str(), field(h, "period_end")?);
    let (date_s, ccy): (String, CurrencyCode) = (date.to_string(), field(h, "currency")?);
    let (ctr, doc) = (
        PrefixedUlid::parse(&h["contract_id"]).map_err(invalid)?,
        DocumentId::parse(&h["document_id"]).map_err(invalid)?,
    );
    let mut entries = Vec::with_capacity(2);
    for (book, bname) in [(BookScope::Rsbu, "RSBU"), (BookScope::Mgmt, "MGMT")] {
        let (mut lines, mut corr) = (
            Vec::with_capacity(active.len() * 2),
            Vec::with_capacity(active.len()),
        );
        for (d_code, c_code, amt_m, nu_m, with_ctr) in &active {
            let amt = Money::new(*amt_m, ccy).map_err(invalid)?;
            let (base_no, mut legs, mut nu_ok) = (
                u16::try_from(lines.len() + 1).map_err(invalid)?,
                Vec::with_capacity(2),
                book == BookScope::Rsbu,
            );
            for (code, side) in [(d_code, LegSide::Debit), (c_code, LegSide::Credit)] {
                let r = one(
                    db,
                    "SELECT v.id,CASE WHEN v.is_tax_tracked_nu THEN 'yes' ELSE 'no' END AS nu_ok
                     FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
                     WHERE a.org_id=$1 AND a.code=$2 AND a.book_scope IN ('SHARED',$3) AND a.currency=$4
                       AND v.valid_from<=$5 AND (v.valid_to IS NULL OR v.valid_to>$5)
                       AND v.recorded_at<=$6 AND (v.superseded_at IS NULL OR v.superseded_at>$6) ORDER BY v.id LIMIT 1",
                    bind![org, code.as_str(), bname, ccy.as_str(), date_s.as_str(), now],
                ).await?;
                nu_ok &= r["nu_ok"] == "yes";
                let mut leg = LegInput {
                    account_version_id: field(&r, "id")?,
                    side,
                    amount: amt,
                    base_amount: amt,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                };
                if *with_ctr {
                    leg.hot_slots.contract_id = Some(ctr.clone());
                }
                legs.push(leg);
            }
            let nu = Money::new(if nu_ok { *nu_m } else { 0 }, ccy).map_err(invalid)?;
            for leg in legs {
                lines.push(JournalLine {
                    leg,
                    nu_amount: nu,
                    qty_micro: QtyMicro(0),
                    dimension_set_id: None,
                    pbu18_origin: None,
                    tax_diff_code: None,
                    tax_calculation_id: None,
                });
            }
            corr.push(JournalPair {
                debit_line_no: base_no,
                credit_line_no: base_no + 1,
                base_amount: amt,
                nu_amount: nu,
            });
        }
        entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs: corr,
        });
    }
    let group = PostingGroup {
        document_id: Some(doc),
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: Some(date_s[..7].into()),
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: ccy,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries,
    };
    db.seal_journal(ctx, group, key, now).await.map(Some)
}

struct TaxPersistInput<'a> {
    header: &'a Row,
    pack: &'a LoadedPack,
    unit: &'a TaxId,
    period: &'a str,
    snapshot: &'a str,
    source_entry_id: &'a str,
    status: &'a str,
    idempotency_key: &'a str,
    deltas: &'a [SellerTaxDelta],
    now: i64,
}

async fn persist_tax(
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

pub(super) async fn post_with_tax(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    payload: &Value,
    receipt: &str,
    now: i64,
) -> Result<()> {
    let req: TaxPostPayload = serde_json::from_value(payload.clone()).map_err(invalid)?;
    let (posted, is_close) = (
        h.get("journal_entry_id").is_some(),
        req.wb_reward.as_ref().is_some_and(|w| w.is_closing_upd),
    );
    if posted && !is_close {
        return Ok(());
    }
    let (org, date) = (ctx.org_id.as_str(), h["period_end"].as_str());
    let lock = one(db, "SELECT reporting_period,lock_status FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3",
        bind![org, req.filing_unit_id.as_str(), date]).await?;
    if lock["lock_status"] == "FILED_LOCKED" {
        return Err(ProblemDetails::from_code(
            "aifina.tax.period_locked",
            "filing period is closed",
        )
        .with_status(409));
    }
    let pack = load_pack(db, ctx, &req.filing_unit_id, date, now).await?;
    let mut staged = rows::staged_lines(db, org, &h["id"]).await?;
    if !req.recovered_lines.is_empty() {
        let map: BTreeMap<_, _> = req
            .recovered_lines
            .iter()
            .map(|l| (l.fingerprint.as_str(), l))
            .collect();
        for (_, l) in &mut staged {
            if let Some(src) = map.get(l.fingerprint.as_str()) {
                l.recover_missing_facts(src)?;
            }
        }
    }
    let p_state = reward_period::prepare(
        db,
        ctx,
        sel,
        h,
        &staged,
        req.wb_reward.as_ref(),
        req.wb_netting_period
            .as_deref()
            .unwrap_or_else(|| pack.default_wb_mode()),
    )
    .await?;
    if p_state.as_ref().is_some_and(|p| p.already_closed_replay) {
        return Ok(());
    }
    let tax_req = SellerTaxRequest {
        currency: field(h, "currency")?,
        input_vat_deductible: matches!(
            pack.deduction_mode.as_str(),
            "FULL_CREDIT" | "PROPORTIONAL_CREDIT"
        ),
        marketplace_inn: req
            .marketplace_inn
            .clone()
            .unwrap_or_else(|| h["payer_identifier"].clone()),
        wb_netting_period: req
            .wb_netting_period
            .clone()
            .or_else(|| p_state.as_ref().map(|p| p.wb_input.netting_period.clone())),
        ozon_premium_policy: req.ozon_premium_policy.clone(),
        lines: if posted {
            Vec::new()
        } else {
            staged.iter().map(|(_, l)| l.clone()).collect()
        },
        wb_reward: p_state.as_ref().map(|p| p.wb_input.clone()),
    };
    let snap = pack.installed.build_snapshot(&tax_req)?;
    let deltas = if let Some(wasm) = &pack.module_bytes {
        let digest = pack
            .manifest
            .wasm_module_sha256
            .as_deref()
            .ok_or_else(|| invalid("missing digest"))?;
        require(
            hex::encode(Sha256::digest(wasm)) == digest,
            "component digest mismatch",
        )?;
        let mut runner = aifina_tax_host::CountryPackHost.component(wasm, digest, org, now)?;
        pack.installed.run_with_runner(&mut runner, &tax_req)?
    } else {
        if let Some(d) = pack.manifest.wasm_module_sha256.as_deref() {
            require(hex::encode(Sha256::digest([])) == d, "missing wasm")?;
        }
        #[cfg(test)]
        {
            pack.installed.run_native(&tax_req)?
        }
        #[cfg(not(test))]
        {
            return Err(invalid(
                "installed seller tax pack requires a WASM component",
            ));
        }
    };
    let st_out = if posted {
        stock_posting::StockOutcome::default()
    } else {
        stock_posting::post_lines(
            db,
            ctx,
            h,
            &staged,
            &req.stock_items,
            &pack.role("goods_in_transit")?,
        )
        .await?
    };
    let mut roles = BTreeMap::new();
    for k in [
        "settlement_clearing",
        "sales_revenue",
        "sales_vat",
        "vat_payable",
        "vat_input_services",
        "buyer_receivable",
        "selling_expense",
        "supplier_payable",
        "other_income",
        "other_expense",
        "cogs",
        "goods_in_transit",
        "loss_shortage",
        "loss_claim",
    ] {
        roles.insert(k, pack.role(k)?);
    }
    let (mut main_p, mut wb_p, mut wb_rev) = (Vec::new(), Vec::new(), false);
    let monthly = p_state
        .as_ref()
        .is_some_and(|p| p.wb_input.netting_period == "MONTHLY_UPD_TRUEUP");
    let push = |dst: &mut Vec<GlPair>, d: &str, c: &str, amt: i64, nu: i64, ctr: bool| {
        if amt > 0 {
            dst.push((roles[d].clone(), roles[c].clone(), amt, nu, ctr));
        }
    };
    for d in &deltas {
        let m: Value = serde_json::from_str(&d.metadata_json).map_err(invalid)?;
        let num = |k: &str| m[k].as_str().unwrap_or("0").parse::<i64>().map_err(invalid);
        match m["base_kind"].as_str().unwrap_or("") {
            "SALE" => {
                let net = num("revenue_net_minor")?;
                if m["sales_book_group"].as_str() == Some("B2C_RETAIL") {
                    push(
                        &mut main_p,
                        "settlement_clearing",
                        "sales_revenue",
                        d.base_minor,
                        net,
                        true,
                    );
                } else {
                    push(
                        &mut main_p,
                        "buyer_receivable",
                        "sales_revenue",
                        d.base_minor,
                        net,
                        true,
                    );
                    push(
                        &mut main_p,
                        "settlement_clearing",
                        "buyer_receivable",
                        d.base_minor,
                        0,
                        true,
                    );
                }
                push(
                    &mut main_p,
                    "sales_vat",
                    "vat_payable",
                    d.tax_minor,
                    0,
                    false,
                );
            }
            "RETURN" => {
                push(
                    &mut main_p,
                    "sales_revenue",
                    "settlement_clearing",
                    d.base_minor,
                    d.base_minor - d.tax_minor,
                    true,
                );
                push(
                    &mut main_p,
                    "vat_payable",
                    "sales_vat",
                    d.tax_minor,
                    0,
                    false,
                );
            }
            "PENALTY" => push(
                &mut main_p,
                "other_expense",
                "settlement_clearing",
                d.base_minor,
                0,
                true,
            ),
            "LOSS_COMPENSATION" => push(
                &mut main_p,
                "loss_claim",
                "other_income",
                d.base_minor,
                d.base_minor,
                true,
            ),
            "OZON_SERVICES_UPD" => {
                push(
                    &mut main_p,
                    "selling_expense",
                    "supplier_payable",
                    d.base_minor - d.tax_minor,
                    d.base_minor - d.tax_minor,
                    true,
                );
                push(
                    &mut main_p,
                    "vat_input_services",
                    "supplier_payable",
                    d.tax_minor,
                    0,
                    true,
                );
                push(
                    &mut main_p,
                    "supplier_payable",
                    "settlement_clearing",
                    d.base_minor,
                    0,
                    true,
                );
            }
            "OZON_POINTS_PREMIUM" => {
                push(
                    &mut main_p,
                    "settlement_clearing",
                    "other_income",
                    d.base_minor,
                    num("points_income_minor")?,
                    true,
                );
                push(
                    &mut main_p,
                    "other_expense",
                    "vat_payable",
                    d.tax_minor,
                    0,
                    false,
                );
            }
            "WB_NEGATIVE_REWARD_COMP_REVERSAL" => wb_rev = true,
            "WB_NEGATIVE_REWARD_COMP" => {
                let dst = if monthly { &mut wb_p } else { &mut main_p };
                push(
                    dst,
                    "settlement_clearing",
                    "other_income",
                    d.base_minor,
                    num("other_income_net_minor")?,
                    true,
                );
                push(dst, "other_expense", "vat_payable", d.tax_minor, 0, false);
            }
            "WB_REWARD_UPD_EXPENSE" if d.sign > 0 => {
                let dst = if monthly { &mut wb_p } else { &mut main_p };
                push(
                    dst,
                    "selling_expense",
                    "supplier_payable",
                    d.base_minor - d.tax_minor,
                    d.base_minor - d.tax_minor,
                    true,
                );
                push(
                    dst,
                    "vat_input_services",
                    "supplier_payable",
                    d.tax_minor,
                    0,
                    true,
                );
                if !monthly {
                    push(
                        dst,
                        "supplier_payable",
                        "settlement_clearing",
                        d.base_minor,
                        0,
                        true,
                    );
                }
            }
            _ => {}
        }
    }
    push(
        &mut main_p,
        "cogs",
        "goods_in_transit",
        st_out.sale_cogs_minor,
        st_out.sale_cogs_minor,
        false,
    );
    push(
        &mut main_p,
        "loss_shortage",
        "goods_in_transit",
        st_out.loss_writeoff_minor,
        0,
        false,
    );
    push(
        &mut main_p,
        "goods_in_transit",
        "cogs",
        st_out.return_cost_minor,
        st_out.return_cost_minor,
        false,
    );
    let mut rev_id = None;
    if wb_rev && let Some(ps) = &p_state {
        let occurred_on: BusinessDate = field(h, "period_end")?;
        for (i, pid) in ps.prior_journal_ids.iter().enumerate() {
            let cmd = ReverseCommand {
                entry_id: pid.clone(),
                occurred_on,
                reason: format!("WB reward true-up {}", ps.wb_input.period_key),
                mode: None,
                partial: None,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
            };
            rev_id = Some(
                db.reverse_journal(ctx, cmd, &format!("{receipt}:rev:{i}"), now)
                    .await?,
            );
        }
    }
    let main_e = seal_pairs(db, ctx, h, &main_p, &format!("{receipt}:main"), now).await?;
    let wb_e = seal_pairs(db, ctx, h, &wb_p, &format!("{receipt}:wb"), now).await?;
    let primary = main_e
        .clone()
        .or_else(|| wb_e.clone())
        .or_else(|| rev_id.clone())
        .or_else(|| {
            h.get("journal_entry_id")
                .and_then(|s| JournalEntryId::parse(s).ok())
        })
        .ok_or_else(|| invalid("seller report produced no journal entry"))?;
    let ctag = p_state
        .as_ref()
        .and_then(|p| p.wb_input.document_ref.as_deref())
        .unwrap_or("post");
    let estatus = if is_close && posted {
        "ADJUSTED"
    } else {
        "COMMITTED"
    };
    let idem = format!("mkt_seller_tax:{}:{ctag}:{receipt}", h["id"]);
    let eid = persist_tax(
        db,
        ctx,
        TaxPersistInput {
            header: h,
            pack: &pack,
            unit: &req.filing_unit_id,
            period: &lock["reporting_period"],
            snapshot: &snap,
            source_entry_id: primary.as_str(),
            status: estatus,
            idempotency_key: &idem,
            deltas: &deltas,
            now,
        },
    )
    .await?;
    if let Some(ps) = &p_state {
        let pj = (!ps.wb_input.is_closing_upd)
            .then(|| {
                wb_e.as_ref()
                    .or(main_e.as_ref())
                    .map(JournalEntryId::as_str)
            })
            .flatten();
        let tj = ps
            .wb_input
            .is_closing_upd
            .then(|| {
                wb_e.as_ref()
                    .or(rev_id.as_ref())
                    .or(main_e.as_ref())
                    .map(JournalEntryId::as_str)
            })
            .flatten();
        reward_period::persist(
            db,
            (org, sel.cabinet_id.as_str(), &h["currency"]),
            ps,
            &deltas,
            (
                pack.installed.pack_sha256(),
                pack.installed.rule_snapshot_hash(),
            ),
            (pj, tj, Some(eid.as_str())),
        )
        .await?;
    }
    if !posted {
        db.execute("UPDATE mkt_seller_report SET journal_entry_id=$3,posting_status='POSTED' WHERE org_id=$1 AND id=$2 AND complete AND reconciliation_delta_minor=0",
            bind![org, h["id"].as_str(), primary.as_str()]).await?;
    }
    Ok(())
}
