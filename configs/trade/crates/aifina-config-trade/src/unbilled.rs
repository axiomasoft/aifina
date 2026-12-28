//! Trade account roles and two-book postings on the current ledger repository.
use aifina_core::PrefixedUlid;
use aifina_ledger::domain::dimensions::{ExtraDimTypeCode, HotDimensionSlots};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Statutory and management account codes.
pub type Accounts<'a> = (&'a str, &'a str);
/// Inventory carrying cost in the management book.
pub const INVENTORY: &str = "M.INV";
/// Cost of goods sold.
pub const SOLD: Accounts = ("90.02.1", "M.COGS");
/// Unbilled receipts payable.
pub const UNBILLED: Accounts = ("60.неотф", "M.AP");
/// Supplier settlement.
pub const PAYABLE: Accounts = ("60.01", "M.AP");
/// Deductible input VAT.
pub const INPUT_TAX: Accounts = ("19.03", "M.VAT_REC");
/// Inventory discrepancy pending disposition.
pub const WRITE_OFF: Accounts = ("94", "M.OPEX");
/// Accepted primary document formats.
pub const INVOICE: &str = "UPD_503";
/// Supplier correction.
pub const CORRECTION: &str = "UKD_502";

/// Accounting dimensions saved with the document.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Dimensions {
    /// Common journal slots.
    pub hot_slots: HotDimensionSlots,
    /// Interned inventory dimensions.
    pub inventory_dimension_set_id: Option<PrefixedUlid>,
    /// Members of the interned set.
    pub inventory_extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
}

/// Start the resale expense lattice with actual receipt cost and settled sales. Payment recognition
/// belongs to the existing signed-pack payment handler.
pub const COVER_EXPENSE:&str="INSERT INTO ru_usn_kudir_lot_lattice(org_id,id,filing_unit_id,root_cost_lot_id,item_variant_id,currency_code,received_on,is_received_in_stock,qty_rec_micro,sold_qty_cum_micro,written_off_qty_micro,cost_net_minor,input_vat_minor,gross_tot_minor,paid_cum_minor,recognized_net_cum_minor,recognized_vat_cum_minor,vat_kudir_mode,expense_category)
    SELECT l.org_id,$3,u.id,l.id,l.item_variant_id,l.currency,$5,TRUE,l.orig_qty_micro,(SELECT SUM(c.qty_micro) FROM inv_short_position_cover c WHERE c.org_id=l.org_id AND c.root_lot_id=l.id),0,l.orig_cost_minor,0,l.orig_cost_minor,0,0,0,
      CASE WHEN r.code LIKE 'ru_usn_vat_general%' THEN 'EXCLUDED_DEDUCTIBLE_22' ELSE 'SEPARATE_KUDIR_LINE' END,'GOODS_RESALE'
    FROM inv_cost_lot_state l JOIN tax_filing_unit u ON u.org_id=l.org_id AND u.reporting_currency=l.currency JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id
    WHERE l.org_id=$1 AND l.id=$2 AND u.tenant_id=$4 AND substr(r.code,1,7)='ru_usn_' AND u.effective_from<=$5 AND (u.effective_to IS NULL OR u.effective_to>$5)
    AND u.recorded_at_ms<=$6 AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$6)
    ON CONFLICT(org_id,root_cost_lot_id) DO UPDATE SET sold_qty_cum_micro=excluded.sold_qty_cum_micro,lattice_rev=ru_usn_kudir_lot_lattice.lattice_rev+1";
