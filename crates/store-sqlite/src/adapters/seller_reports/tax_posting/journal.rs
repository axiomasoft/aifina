use super::*;

pub(super) struct GlPair {
    debit: String,
    credit: String,
    amount: i64,
    tax_amount: i64,
    with_contract: bool,
}

pub(super) async fn seal_pairs(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    h: &Row,
    pairs: &[GlPair],
    key: &str,
    now: i64,
) -> Result<Option<JournalEntryId>> {
    if pairs.is_empty() {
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
            Vec::with_capacity(pairs.len() * 2),
            Vec::with_capacity(pairs.len()),
        );
        // Org, book, currency and both time axes are fixed for this entry.
        let mut versions = BTreeMap::new();
        for GlPair {
            debit: d_code,
            credit: c_code,
            amount: amt_m,
            tax_amount: nu_m,
            with_contract: with_ctr,
        } in pairs
        {
            let amt = Money::new(*amt_m, ccy).map_err(invalid)?;
            let (base_no, mut legs, mut nu_ok) = (
                u16::try_from(lines.len() + 1).map_err(invalid)?,
                Vec::with_capacity(2),
                book == BookScope::Rsbu,
            );
            for (code, side) in [(d_code, LegSide::Debit), (c_code, LegSide::Credit)] {
                let (version, tracked) = match versions.entry(code.as_str()) {
                    std::collections::btree_map::Entry::Occupied(hit) => hit.into_mut(),
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        let r = one(
                    db,
                    "SELECT v.id,CASE WHEN v.is_tax_tracked_nu THEN 'yes' ELSE 'no' END AS nu_ok
                     FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id
                     WHERE a.org_id=$1 AND a.code=$2 AND a.book_scope IN ('SHARED',$3) AND a.currency=$4
                       AND v.valid_from<=$5 AND (v.valid_to IS NULL OR v.valid_to>$5)
                       AND v.recorded_at<=$6 AND (v.superseded_at IS NULL OR v.superseded_at>$6) ORDER BY v.id LIMIT 1",
                    bind![org, code.as_str(), bname, ccy.as_str(), date_s.as_str(), now],
                ).await?;
                        slot.insert((field::<PrefixedUlid>(&r, "id")?, r["nu_ok"] == "yes"))
                    }
                };
                nu_ok &= *tracked;
                let mut leg = LegInput {
                    account_version_id: version.clone(),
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

type CashGroups = BTreeMap<(String, bool), (Vec<GlPair>, i64)>;

pub(super) struct JournalPlan {
    pub(super) cash: CashGroups,
    pub(super) main: Vec<GlPair>,
    pub(super) reward: Vec<GlPair>,
    pub(super) reverse_reward: bool,
}

pub(super) fn plan(
    pack: &LoadedPack,
    deltas: &[SellerTaxDelta],
    monthly: bool,
    report_end: &str,
    st_out: &stock_posting::StockOutcome,
) -> Result<JournalPlan> {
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
    let push = |dst: &mut Vec<GlPair>, d: &str, c: &str, amt: i64, nu: i64, ctr: bool| {
        if amt > 0 {
            dst.push(GlPair {
                debit: roles[d].clone(),
                credit: roles[c].clone(),
                amount: amt,
                tax_amount: nu,
                with_contract: ctr,
            });
        }
    };
    let mut cash = CashGroups::new();
    for d in deltas {
        let start = main_p.len();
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
            "LOGISTICS" | "OZON_SERVICES_UPD" => {
                if m["base_kind"] == "LOGISTICS" {
                    push(
                        &mut main_p,
                        "vat_payable",
                        "vat_input_services",
                        d.tax_minor,
                        0,
                        false,
                    );
                }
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
        let expense = m["base_kind"] == "LOGISTICS";
        if pack.usn
            && main_p.len() > start
            && (m["base_kind"] == "SALE"
                || (m["base_kind"] == "WB_NEGATIVE_REWARD_COMP" && !monthly)
                || (expense && pack.expenses))
        {
            let day = m["economic_date"].as_str().unwrap_or(report_end).to_owned();
            let (pairs, total) = cash.entry((day, expense)).or_default();
            pairs.extend(main_p.drain(start..));
            *total = total
                .checked_add(d.base_minor - d.tax_minor)
                .ok_or_else(|| invalid("cash total overflow"))?;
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

    Ok(JournalPlan {
        cash,
        main: main_p,
        reward: wb_p,
        reverse_reward: wb_rev,
    })
}
