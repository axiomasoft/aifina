//! Seed the operational owners in the transaction that sealed their control accounts.
use super::*;
use crate::posting::seven_subledgers_seeder::Subledger;
use aifina_core::QtyMicro;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Detail {
    Settlement {
        party: PrefixedUlid,
        contract: PrefixedUlid,
        document: PrefixedUlid,
    },
    AdvanceVat {
        invoice: PrefixedUlid,
        party: PrefixedUlid,
    },
    Inventory {
        warehouse: PrefixedUlid,
        item: PrefixedUlid,
        quantity: QtyMicro,
    },
    PaidLot {
        filing_unit: PrefixedUlid,
        lot: PrefixedUlid,
        item: PrefixedUlid,
        quantity: QtyMicro,
        paid: Money,
        input_vat: Money,
    },
    FixedAsset {
        asset: PrefixedUlid,
        life_months: u16,
        salvage: Money,
    },
    Payroll {
        employment: PrefixedUlid,
        month: BusinessDate,
    },
    TaxYtd {
        metric: String,
    },
}
impl Detail {
    fn role(&self) -> Subledger {
        match self {
            Self::Settlement { .. } => Subledger::ArAp,
            Self::AdvanceVat { .. } => Subledger::AdvanceVat,
            Self::Inventory { .. } => Subledger::Inventory,
            Self::PaidLot { .. } => Subledger::UsnPaidLots,
            Self::FixedAsset { .. } => Subledger::AssetsLeases,
            Self::Payroll { .. } => Subledger::Payroll,
            Self::TaxYtd { .. } => Subledger::TaxEquity,
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Accounts {
    #[serde(rename = "MigrationSuspense")]
    pub suspense: Option<String>,
    advance_received: Vec<String>,
    advance_issued: Vec<String>,
}
impl Accounts {
    pub(super) fn advance(&self, account: &str) -> Option<&'static str> {
        if self.advance_received.iter().any(|a| a == account) {
            Some("RECEIVED_76AV")
        } else if self.advance_issued.iter().any(|a| a == account) {
            Some("ISSUED_76VA")
        } else {
            None
        }
    }
}
pub(super) async fn apply(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    p: &Package,
    date: BusinessDate,
    profile: &Accounts,
    entries: &BTreeMap<(String, bool), JournalEntryId>,
    now: i64,
) -> Result<(), ProblemDetails> {
    for (role, seeds) in &p.seeds {
        for s in seeds {
            let dr = s.debit.minor > 0;
            if s.detail.role().role() != role
                || s.credit.minor < 0
                || s.debit.minor < 0
                || dr == (s.credit.minor > 0)
            {
                return Err(invalid("invalid subledger role or side"));
            }
            let amount = s.debit.minor.max(s.credit.minor);
            let org = ctx.org_id.as_str();
            let mut a = vec![
                org.into(),
                s.row_id.as_str().into(),
                amount.into(),
                p.currency.as_str().into(),
                date.to_string().into(),
            ];
            let quantity = |q: &QtyMicro| -> Result<Param, ProblemDetails> {
                if q.raw() < 0 {
                    Err(invalid("negative lot quantity"))
                } else {
                    Ok(q.raw().into())
                }
            };
            let sql = match &s.detail {
                Detail::Settlement {
                    party,
                    contract,
                    document,
                } => {
                    let entry = entries
                        .get(&(s.account.clone(), dr))
                        .ok_or_else(|| invalid("missing settlement posting"))?;
                    let kind = match (s.account.split('.').next(), dr) {
                        (Some("62"), true) => "AR_INVOICE",
                        (Some("62"), false) => "AR_ADVANCE",
                        (Some("60"), true) => "AP_ADVANCE",
                        (Some("60"), false) => "AP_BILL",
                        _ => return Err(invalid("unknown settlement account")),
                    };
                    a.extend([
                        party.as_str().into(),
                        contract.as_str().into(),
                        document.as_str().into(),
                        entry.as_str().into(),
                        kind.into(),
                        now.into(),
                    ]);
                    "INSERT INTO fin_open_item(org_id,id,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,currency,economic_date,party_id,contract_id,source_document_id,source_entry_id,item_kind,created_at,updated_at,status) SELECT $1,$2,$3,$3,$3,$3,0,0,$4,$5,$6,$7,$8,$9,$10,$11,$11,'OPEN' FROM cat_contract c JOIN doc_header d ON d.org_id=c.org_id WHERE c.org_id=$1 AND c.id=$7 AND c.party_id=$6 AND c.currency=$4 AND d.id=$8"
                }
                Detail::AdvanceVat { invoice, party } => {
                    let kind = profile
                        .advance(&s.account)
                        .ok_or_else(|| invalid("unknown advance VAT account"))?;
                    // The VAT reader decodes the ledger key as TaxId, independently of the staging row.
                    a[1] = new_id("tax")?;
                    a.pop();
                    a.extend([
                        invoice.as_str().into(),
                        party.as_str().into(),
                        kind.into(),
                        now.into(),
                    ]);
                    "INSERT INTO ru_vat_advance_ledger(org_id,id,orig_vat_minor,open_vat_minor,currency_code,vat_invoice_id,party_id,ledger_kind,updated_at_ms) SELECT $1,$2,$3,$3,$4,$5,$6,$7,$8 FROM ru_vat_invoice WHERE org_id=$1 AND id=$5 AND counterparty_id=$6 AND currency_code=$4 AND invoice_kind='ADVANCE_ASCHF'"
                }
                Detail::Inventory {
                    warehouse,
                    item,
                    quantity: q,
                } => {
                    a.extend([
                        warehouse.as_str().into(),
                        item.as_str().into(),
                        quantity(q)?,
                        ctx.tenant_id.as_str().into(),
                        p.run_id.as_str().into(),
                        p.donor_id.as_str().into(),
                    ]);
                    "INSERT INTO inv_cost_lot(org_id,id,cost_minor,currency,received_on,warehouse_id,item_id,qty_micro,tenant_id,run_id,donor_id) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11 FROM cst_record w JOIN cst_record i ON i.org_id=w.org_id WHERE w.org_id=$1 AND w.id=$6 AND i.id=$7 AND NOT w.is_sandbox AND NOT i.is_sandbox"
                }
                Detail::PaidLot {
                    filing_unit,
                    lot,
                    item,
                    quantity: q,
                    paid,
                    input_vat,
                } => {
                    if paid.currency != p.currency
                        || input_vat.currency != p.currency
                        || !(0..=amount).contains(&paid.minor)
                        || !(0..=amount).contains(&input_vat.minor)
                    {
                        return Err(invalid("invalid paid lot valuation"));
                    }
                    a.extend([
                        filing_unit.as_str().into(),
                        lot.as_str().into(),
                        item.as_str().into(),
                        quantity(q)?,
                        paid.minor.into(),
                        input_vat.minor.into(),
                        (amount - input_vat.minor).into(),
                    ]);
                    "INSERT INTO ru_usn_kudir_lot_lattice(org_id,id,gross_tot_minor,currency_code,received_on,filing_unit_id,root_cost_lot_id,item_variant_id,qty_rec_micro,paid_cum_minor,input_vat_minor,cost_net_minor,sold_qty_cum_micro,written_off_qty_micro,recognized_net_cum_minor,recognized_vat_cum_minor,expense_category,is_received_in_stock,vat_kudir_mode) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,0,0,0,0,'GOODS_RESALE',TRUE,'SEPARATE_KUDIR_LINE' FROM inv_cost_lot WHERE org_id=$1 AND id=$7 AND item_id=$8 AND currency=$4"
                }
                Detail::FixedAsset {
                    asset,
                    life_months,
                    salvage,
                } => {
                    if *life_months == 0
                        || salvage.currency != p.currency
                        || !(0..=amount).contains(&salvage.minor)
                    {
                        return Err(invalid("invalid asset estimate"));
                    }
                    db.execute("INSERT INTO fa_asset(org_id,id,asset_class,currency_code) VALUES($1,$2,'FIXED',$3)",vec![org.into(),asset.as_str().into(),p.currency.as_str().into()]).await?;
                    a.remove(3);
                    a.extend([
                        asset.as_str().into(),
                        i64::from(*life_months).into(),
                        salvage.minor.into(),
                        now.into(),
                    ]);
                    "INSERT INTO fa_asset_revision(org_id,id,opening_minor,valid_from,asset_id,life_months,salvage_minor,recorded_at,method,nu_start,nu_basis_minor,nu_life_months,nu_amort_bonus_bps) VALUES($1,$2,$3,$4,$5,$6,$7,$8,'LINEAR',$4,$3,$6,0)"
                }
                Detail::Payroll { employment, month } => {
                    if month.inner().day() != 1 || *month > date {
                        return Err(invalid("invalid earnings month"));
                    }
                    a[4] = month.to_string().into();
                    a.extend([
                        employment.as_str().into(),
                        ctx.tenant_id.as_str().into(),
                        p.run_id.as_str().into(),
                        p.donor_id.as_str().into(),
                    ]);
                    "INSERT INTO hr_avg_earnings_12m(org_id,id,base_minor,currency,month_start,employment_id,tenant_id,run_id,donor_id) SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9 FROM hr_employment WHERE org_id=$1 AND id=$6"
                }
                Detail::TaxYtd { metric } => {
                    if metric.is_empty()
                        || metric.len() > 64
                        || !metric
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    {
                        return Err(invalid("invalid tax accumulator metric"));
                    }
                    a.remove(3);
                    a.extend([
                        metric.as_str().into(),
                        i64::from(date.inner().year()).into(),
                        now.into(),
                    ]);
                    "INSERT INTO tax_payer_state(org_id,id,value_minor,as_of,metric_key,period_year,created_at,source_watermark,rebuilt_at) VALUES($1,$2,$3,$4,$5,$6,$7,$7,$7)"
                }
            };
            if db.execute(sql, a).await? != 1 {
                return Err(invalid("unresolved organization register dimension"));
            }
        }
    }
    Ok(())
}
