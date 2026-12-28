//! Zero-DDL extension storage and the versioned schema pointer.
use super::{col, opt, table, unique};
use crate::{
    IndexSpec, LogicalType as T,
    MutabilityPolicy::{AppendOnlyWorm as Worm, MutableTenant},
    TableSpec,
};
use T::{
    BoolFlag as Bool, CanonicalText as Text, DigestBlob as Blob, PrefixedUlid as Id,
    SearchableJson as Json, UnixEpochMsI64 as Int,
};

pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let scoped = |name, mut cols: Vec<_>, keys: &[&'static str], policy| {
        cols.insert(0, col("is_sandbox", Bool));
        let mut pk = vec!["is_sandbox"];
        pk.extend_from_slice(keys);
        let mut spec = table(name, cols, &pk, policy);
        spec.rls.allow_in_sandbox = true;
        spec
    };
    if let Some(record) = specs.iter_mut().find(|t| t.name == "cst_record") {
        record.indexes.push(unique(
            "cst_record_scope_id_uq",
            &["org_id", "is_sandbox", "id"],
            None,
        ));
    }
    let mut entity = scoped(
        "cst_entity_def",
        vec![
            col("id", Id),
            col("entity_key", Text),
            col("definition_json", Json),
        ],
        &["id"],
        mutable,
    );
    entity.indexes.push(unique(
        "cst_entity_key_uq",
        &["org_id", "is_sandbox", "entity_key"],
        None,
    ));
    let mut field = scoped(
        "cst_field_def",
        vec![
            col("id", Id),
            col("entity_id", Id),
            col("field_key", Text),
            col("definition_json", Json),
        ],
        &["id"],
        mutable,
    );
    field.indexes.push(unique(
        "cst_field_key_uq",
        &["org_id", "is_sandbox", "entity_id", "field_key"],
        None,
    ));
    let mut lines = scoped(
        "cst_lines",
        vec![
            col("id", Id),
            col("record_id", Id),
            col("collection_key", Text),
            col("line_no", Int).with_check("line_no > 0"),
            col("data_json", Json),
        ],
        &["id"],
        mutable,
    );
    lines.indexes.push(unique(
        "cst_line_position_uq",
        &[
            "org_id",
            "is_sandbox",
            "record_id",
            "collection_key",
            "line_no",
        ],
        None,
    ));
    let edges = scoped(
        "cst_ref_edges",
        vec![
            col("source_id", Id),
            col("field_key", Text),
            col("target_entity", Text),
            col("target_id", Id),
        ],
        &["source_id", "field_key", "target_entity", "target_id"],
        mutable,
    );
    let movement = scoped(
        "cst_reg_movements",
        vec![
            col("id", Id),
            col("record_id", Id),
            col("register_key", Text),
            col("economic_date", T::BusinessDate),
            col("dimensions_json", Json),
            col("resources_json", Json),
        ],
        &["id"],
        Worm,
    );
    let revision = scoped(
        "studio_schema_revision",
        vec![
            col("module_key", Text),
            col("revision_id", Id),
            opt("parent_revision_id", Id),
            col("bundle_ast_sha256", Text),
            col("bundle_jcs", T::SignedJcsText),
        ],
        &["module_key", "revision_id"],
        Worm,
    );
    let head = scoped(
        "studio_schema_head",
        vec![
            col("module_key", Text),
            col("revision_id", Id),
            col("generation", Int).with_check("generation > 0"),
        ],
        &["module_key"],
        mutable,
    );
    let jobs = scoped(
        "studio_index_job",
        vec![
            col("entity_key", Text),
            col("field_key", Text),
            col("build_state", Text)
                .with_check("build_state IN ('QUEUED_CONCURRENTLY','ACTIVE_READY')"),
        ],
        &["entity_key", "field_key"],
        mutable,
    );
    let mut promote_run = scoped(
        "studio_promote_run",
        vec![
            col("id", Id),
            col("module_key", Text),
            col("ir_uid", Text),
            col("physical_table_name", Text),
            col("promotion_epoch", Int).with_check("promotion_epoch > 0"),
            col("state", Text).with_check(
                "state IN ('PHASE1_EXPAND_DUAL_WRITE','PHASE2_BACKFILL_VERIFIED','PHASE3_CUTOVER_COMPLETE','ROLLED_BACK')",
            ),
            col("read_from", Text).with_check("read_from IN ('cst','plg')"),
            opt("backfill_watermark_id", Id),
            col("xor_sha256_cst", Blob),
            col("xor_sha256_plg", Blob),
            opt("pre_cutover_xor_sha256", Blob),
            opt("post_cutover_xor_sha256", Blob),
            col("started_at_ms", Int),
            opt("cutover_at_ms", Int),
        ],
        &["id"],
        mutable,
    );
    promote_run.indexes.push(IndexSpec {
        name: "studio_promote_run_target_idx",
        columns: vec!["org_id", "is_sandbox", "module_key", "ir_uid"],
        unique: false,
        where_clause: None,
    });
    let mut phys_map = table(
        "ext_physical_name_map",
        vec![
            col("is_sandbox", Bool).with_default("FALSE", "0"),
            col("module_key", Text),
            col("ir_uid", Text),
            col("physical_table_name", Text),
            col("logical_key", Text),
            col("entity_kind", Text),
            col("storage_tier", Text).with_check(
                "storage_tier IN ('zero_ddl_cst','dual_write_promoting','plugin_physical')",
            ),
            col("created_at_ms", Int),
        ],
        &["module_key", "ir_uid"],
        mutable,
    );
    phys_map.rls.allow_in_sandbox = true;
    phys_map.indexes.push(unique(
        "ext_physical_name_map_phys_uq",
        &["org_id", "physical_table_name"],
        None,
    ));
    specs.extend([
        entity,
        field,
        lines,
        edges,
        movement,
        revision,
        head,
        jobs,
        promote_run,
        phys_map,
    ]);
}

pub(super) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "studio_schema_revision" => {
            ",\n    FOREIGN KEY (org_id,is_sandbox,module_key,parent_revision_id) REFERENCES studio_schema_revision(org_id,is_sandbox,module_key,revision_id)"
        }
        "studio_schema_head" => {
            ",\n    FOREIGN KEY (org_id,is_sandbox,module_key,revision_id) REFERENCES studio_schema_revision(org_id,is_sandbox,module_key,revision_id)"
        }
        "cst_field_def" => {
            ",\n    FOREIGN KEY (org_id,is_sandbox,entity_id) REFERENCES cst_entity_def(org_id,is_sandbox,id)"
        }
        "cst_lines" | "cst_reg_movements" => {
            ",\n    FOREIGN KEY (org_id,is_sandbox,record_id) REFERENCES cst_record(org_id,is_sandbox,id)"
        }
        "cst_ref_edges" => {
            ",\n    FOREIGN KEY (org_id,is_sandbox,source_id) REFERENCES cst_record(org_id,is_sandbox,id)"
        }
        _ => "",
    }
}
