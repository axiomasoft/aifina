//! Shared Data Plane metadata manifest for both dialects.
pub(crate) mod studio;
use crate::{ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy, RlsConfig, TableSpec};
use MutabilityPolicy::{AppendOnlyWorm as Worm, MutableTenant, TemporalSupersedeOnly};
use T::{
    BoolFlag as Bool, BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Minor,
    PrefixedUlid as Id, QtyMicroI64 as Qty, SearchableJson as Json, UnixEpochMsI64 as Int,
};
fn col(name: &'static str, ty: T) -> C {
    C::not_null(name, ty)
}
fn opt(name: &'static str, ty: T) -> C {
    C::nullable(name, ty)
}
fn table(
    name: &'static str,
    mut columns: Vec<C>,
    keys: &[&'static str],
    mutability: MutabilityPolicy,
) -> TableSpec {
    columns.insert(0, col("org_id", Id));
    let mut primary_key = vec!["org_id"];
    primary_key.extend_from_slice(keys);
    let rls = RlsConfig::tenant();
    TableSpec {
        schema: "public",
        name,
        columns,
        primary_key,
        mutability,
        rls,
        indexes: vec![],
        sync_class: crate::SyncClass::infer_for_baseline(name, mutability, rls),
        dialect_scope: crate::DialectScope::DualDb,
        constraints: vec![],
    }
}
fn unique(
    name: &'static str,
    columns: &[&'static str],
    where_clause: Option<&'static str>,
) -> IndexSpec {
    IndexSpec {
        name,
        columns: columns.to_vec(),
        unique: true,
        where_clause,
    }
}
fn version(name: &'static str, key: &'static str) -> TableSpec {
    table(
        name,
        vec![
            col("id", Id),
            col(key, Id),
            col("valid_from", Date),
            opt("valid_to", Date),
            col("recorded_at", Int),
            opt("superseded_by_id", Id),
            opt("superseded_at", Int)
                .with_check("superseded_at IS NULL OR superseded_at > recorded_at"),
            col("value_json", Json),
        ],
        &["id"],
        TemporalSupersedeOnly {
            scope_key_col: key,
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
    )
}
/// Add the canonical header, temporal versions and metadata registers to the baseline.
pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    if let Some(contract) = specs.iter_mut().find(|t| t.name == "cat_contract") {
        contract.columns.extend([
            opt("contract_kind", Text),
            opt("fx_clause_mode", Text),
            opt("fx_spread_bps", Int),
            opt("fx_fixed_rate_nano", Int),
            opt("fx_corridor_min_nano", Int),
            opt("fx_corridor_max_nano", Int),
            opt("igk_code", Text),
            opt("vat_agent_kvo", Text),
            opt("ic_partner_org_id", Id),
        ]);
    }
    if let Some(identity) = specs.iter_mut().find(|t| t.name == "ext_identity_link") {
        identity.columns.extend([
            opt("external_bigint_id", Int),
            opt("valid_from", Int),
            opt("valid_to", Int)
                .with_check("valid_to IS NULL OR valid_to > COALESCE(valid_from, created_at)"),
        ]);
        identity.indexes = vec![
            unique(
                "ext_identity_window_uq",
                &[
                    "org_id",
                    "external_system",
                    "entity_kind",
                    "external_id",
                    "valid_from",
                ],
                None,
            ),
            // Reverse lookup (internal entity -> its external links) used by ownership checks.
            IndexSpec {
                name: "ext_identity_internal_idx",
                columns: vec!["org_id", "entity_kind", "internal_id"],
                unique: false,
                where_clause: None,
            },
        ];
        identity.mutability = Worm;
    }
    let mut alias = table(
        "ext_identity_alias",
        vec![
            col("id", Id),
            col("external_system", Text),
            col("entity_kind", Text),
            col("alias_external_id", Text),
            col("canonical_link_id", Id),
            col("canonical_internal_ulid", Id),
            col("merged_at", Int),
            col("created_at", Int),
        ],
        &["id"],
        Worm,
    );
    alias.indexes.push(unique(
        "ext_alias_source_uq",
        &[
            "org_id",
            "external_system",
            "entity_kind",
            "alias_external_id",
        ],
        None,
    ));
    specs.push(alias);
    let mutable = MutableTenant {
        allow_delete: false,
    };
    if let Some(mut header) = specs.iter().find(|t| t.name == "doc_document").cloned() {
        header.name = "doc_header";
        for col in &mut header.columns {
            if col.name == "doc_number" {
                col.name = "number";
            }
            if col.name == "status" {
                col.extra_check = Some(
                    "((status = 'DRAFT' AND number IS NULL AND posted_at IS NULL AND posted_by IS NULL) OR (status IN ('POSTED','REVERSED','SUPERSEDED_BY_ADJUSTMENT') AND number IS NOT NULL AND posted_at IS NOT NULL AND posted_by IS NOT NULL))",
                );
            }
        }
        header.columns.extend([
            col("draft_revision", Int).with_check("draft_revision >= 0"),
            opt("corrects_doc_id", Id),
        ]);
        header.indexes = vec![unique(
            "doc_header_number_uq",
            &["org_id", "doc_type", "number"],
            Some("number IS NOT NULL"),
        )];
        if let Some(original) = specs.iter_mut().find(|t| t.name == "doc_document") {
            *original = header;
        }
    }
    let mut custom = table(
        "cst_record",
        vec![
            col("id", Id),
            col("is_sandbox", Bool),
            col("entity_key", Text),
            col("data_json", Json),
            col("created_at", Int),
            col("updated_at", Int),
        ],
        &["id"],
        mutable,
    );
    custom.rls.allow_in_sandbox = true;
    let mut link = table(
        "cst_module_link",
        vec![
            col("id", Id),
            col("is_sandbox", Bool),
            col("source_entity", Text),
            col("source_id", Id),
            col("link_name", Text),
            col("target_entity", Text),
            col("target_id", Id),
            col("ext_json", Json),
            col("created_at", Int),
        ],
        &["id"],
        Worm,
    );
    link.rls.allow_in_sandbox = true;
    link.indexes.push(unique(
        "cst_module_link_source_uq",
        &[
            "org_id",
            "is_sandbox",
            "source_entity",
            "source_id",
            "link_name",
        ],
        None,
    ));
    let mut movement = table(
        "accum_generic_movement",
        vec![
            col("id", Id),
            col("seq", Int),
            col("economic_date", Date),
            col("direction_id", Id),
            col("recorder_doc_id", Id),
            col("scope_kind", Text),
            col("warehouse_id", Id),
            col("item_variant_id", Id),
            col("movement_sign", Int).with_check("movement_sign IN (-1,1)"),
            col("qty_micro", Qty).with_check("qty_micro >= 0"),
            col("amount_minor", Minor),
            col("currency", Text),
            col("is_red_storno", Bool),
        ],
        &["id"],
        Worm,
    );
    movement.rls.direction_column = Some("direction_id");
    movement
        .indexes
        .push(unique("accum_movement_seq_uq", &["org_id", "seq"], None));
    let mut accrual = table(
        "calc_accrual_entry",
        vec![
            col("id", Id),
            col("registration_period", Date),
            col("action_start", Date),
            col("action_end", Date).with_check("action_end >= action_start"),
            col("base_start", Date),
            col("base_end", Date).with_check("base_end >= base_start"),
            opt("displaces_entry_id", Id),
            col("effective_days_milli", Int)
                .with_check("(displaces_entry_id IS NOT NULL OR effective_days_milli >= 0)"),
            col("amount_minor", Minor),
            col("currency", Text),
        ],
        &["id"],
        Worm,
    );
    accrual.indexes.push(unique(
        "calc_displacement_uq",
        &["org_id", "registration_period", "displaces_entry_id"],
        Some("displaces_entry_id IS NOT NULL"),
    ));
    specs.extend([
        custom,
        link,
        version("party_party_version", "party_id"),
        version("info_register_version", "resource_id"),
        table(
            "doc_number_sequence",
            vec![
                col("doc_type", Text),
                col("fiscal_year", Int),
                col("node_subprefix", Text),
                col("prefix_pattern", Text),
                col("pad_width", Int).with_check("pad_width BETWEEN 1 AND 12"),
                col("last_number", Int).with_check("last_number >= 0"),
            ],
            &["doc_type", "fiscal_year", "node_subprefix"],
            mutable,
        ),
        table(
            "inv_availability_slot",
            vec![
                col("scope_kind", Text)
                    .with_check("scope_kind IN ('STOCK_SKU','CASH_DESK_50','QUOTA_LIMIT')"),
                col("warehouse_id", Id),
                col("item_variant_id", Id),
                col("slot_no", Int).with_check("slot_no BETWEEN 0 AND 15"),
                col("available_qty_micro", Qty).with_check("available_qty_micro >= 0"),
            ],
            &["scope_kind", "warehouse_id", "item_variant_id", "slot_no"],
            mutable,
        ),
        movement,
        table(
            "accum_movement_clock",
            vec![col("last_seq", Int).with_check("last_seq > 0")],
            &[],
            mutable,
        ),
        table(
            "accum_generic_month_bucket",
            vec![
                col("scope_kind", Text),
                col("warehouse_id", Id),
                col("item_variant_id", Id),
                col("direction_id", Id),
                col("through_date", Date),
                col("currency", Text),
                col("opening_minor", Minor),
                col("in_turnover_minor", Minor),
                col("out_turnover_minor", Minor),
                col("closing_minor", Minor),
                col("source_watermark", Int),
            ],
            &[
                "scope_kind",
                "warehouse_id",
                "item_variant_id",
                "direction_id",
                "currency",
                "through_date",
            ],
            Worm,
        ),
        accrual,
    ]);
}

pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "doc_header" => {
            ",\n    FOREIGN KEY (org_id,corrects_doc_id) REFERENCES doc_header(org_id,id)"
        }
        "doc_line" => {
            ",\n    FOREIGN KEY (org_id,document_id) REFERENCES doc_header(org_id,id) ON DELETE RESTRICT"
        }
        "party_party_version" => {
            ",\n    FOREIGN KEY (org_id,party_id) REFERENCES party_party(org_id,id) ON DELETE RESTRICT"
        }
        "calc_accrual_entry" => {
            ",\n    FOREIGN KEY (org_id,displaces_entry_id) REFERENCES calc_accrual_entry(org_id,id) ON DELETE RESTRICT"
        }
        "accum_generic_movement" => {
            ",\n    FOREIGN KEY (org_id,recorder_doc_id) REFERENCES doc_header(org_id,id) ON DELETE RESTRICT"
        }
        _ => studio::foreign_keys(table),
    }
}
