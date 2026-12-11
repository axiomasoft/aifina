//! Marking custody, customs lot origins and single-destination reporting records.
use super::*;

pub(super) const CONTAINER: &str = "inv_sscc_container";
pub(super) const UNIT: &str = "inv_marking_unit";
pub(super) const BATCH: &str = "inv_customs_batch";
pub(super) const ENTRY: &str = "inv_rnpt_report_entry";

pub(super) fn tables() -> Vec<TableSpec> {
    vec![
        tbl(
            CONTAINER,
            vec![req("sscc", Text).with_check("length(sscc) = 18")],
            AppendOnlyWorm,
            vec![],
        ),
        tbl(
            UNIT,
            vec![
                req("kiz_sgtin", Text),
                req("kiz_full_gs1", Text),
                opt("container_id", Id),
                req("warehouse_id", Id),
                req("item_variant_id", Id),
                req("cost_lot_id", Id),
                req("kiz_state", Text).with_check(
                    "kiz_state IN ('IN_STOCK','FBO_AGENT_00005','FBS_WITHDRAWAL_PENDING','WITHDRAWN_SOLD','WITHDRAWN_SHORTAGE','REGRADE_KIZ_MISMATCH','QUARANTINE_DAMAGED_KIZ')",
                ),
                opt("withdrawal_sla_date", BusinessDate),
            ],
            MutableTenant { allow_delete: false },
            vec![ix("inv_marking_lot_idx", vec!["org_id", "cost_lot_id"])],
        ),
        tbl(
            BATCH,
            vec![
                req("root_lot_id", Id),
                req("rnpt", Text),
                req("commodity_code", Text).with_check("length(commodity_code) = 10"),
                req("origin", Text).with_check("length(origin) = 3"),
                req("ex_vat_minor", Minor).with_check("ex_vat_minor >= 0"),
                req("currency", Text).with_check("currency = 'RUB'"),
            ],
            AppendOnlyWorm,
            vec![ix("inv_customs_root_idx", vec!["org_id", "root_lot_id"])],
        ),
        tbl(
            ENTRY,
            vec![
                req("basis_operation_id", Id),
                req("document_id", Id),
                req("line_id", Id),
                req("batch_id", Id),
                req("operation_kind", Text),
                req("destination", Text).with_check(
                    "destination IN ('VAT_SECTION_8','VAT_SECTION_9','KND_1169010','KND_1169008')",
                ),
                req("qty_micro", Qty).with_check("qty_micro > 0"),
                req("ex_vat_minor", Minor).with_check("ex_vat_minor >= 0"),
            ],
            AppendOnlyWorm,
            vec![],
        ),
    ]
}

pub(super) fn constraints(name: &str, ddl: &mut String) {
    let extra = match name {
        CONTAINER => {
            ",
    UNIQUE (org_id,sscc)"
        }
        UNIT => {
            ",
    UNIQUE (org_id,kiz_sgtin),
    FOREIGN KEY (org_id,container_id) REFERENCES inv_sscc_container(org_id,id),
    FOREIGN KEY (org_id,warehouse_id) REFERENCES cst_record(org_id,id),
    FOREIGN KEY (org_id,item_variant_id) REFERENCES cst_record(org_id,id),
    FOREIGN KEY (org_id,cost_lot_id) REFERENCES inv_cost_lot_state(org_id,id),
    CHECK (kiz_state <> 'FBS_WITHDRAWAL_PENDING' OR withdrawal_sla_date IS NOT NULL)"
        }
        BATCH => {
            ",
    FOREIGN KEY (org_id,root_lot_id) REFERENCES inv_cost_lot_state(org_id,id)"
        }
        ENTRY => {
            ",
    UNIQUE (org_id,basis_operation_id,line_id,batch_id),
    FOREIGN KEY (org_id,batch_id) REFERENCES inv_customs_batch(org_id,id),
    FOREIGN KEY (org_id,document_id) REFERENCES doc_header(org_id,id),
    FOREIGN KEY (org_id,document_id,line_id) REFERENCES doc_line(org_id,document_id,id)"
        }
        _ => return,
    };
    ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization(id)");
    ddl.push_str(extra);
}
