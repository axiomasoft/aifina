include!("deployed.rs");
pub(super) const HISTORY: &str = include_str!("history.sql");
pub(super) const INSERT_LOT: &str = "INSERT INTO ru_vat_advance_ledger(id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,orig_vat_minor,open_vat_minor,updated_at_ms)
    SELECT id,org_id,$1,id,$2,counterparty_id,$3,$4,1300 FROM ru_vat_invoice WHERE number=$5";

pub(super) const ZERO_CAP: &str = "INSERT INTO ru_vat_deduction_cap(id,org_id,vat_invoice_id,orig_vat_minor,window_expires_on,updated_at_ms)
    SELECT id,org_id,id,0,'2028-12-20',1300 FROM ru_vat_invoice WHERE number='A-3'";

pub(super) const ITEM: &str = "itm_01J00000000000000000000002";
pub(super) const RECEIVED: &str = "RECEIVED_76AV";
pub(super) const INVALID: [(&str, Option<&str>, i64, i64); 5] = [
    (RECEIVED, Some(ITEM), -1, 0),
    ("ISSUED_76VA", Some(ITEM), 0, 0),
    (RECEIVED, None, 0, 0),
    (RECEIVED, Some(ITEM), 1, 2),
    (RECEIVED, Some(ITEM), 1, -1),
];
