//! Generates complete SQLite 3.54 STRICT P2.3 write-admission (`BEFORE INSERT/UPDATE/DELETE`)
//! and CDC capture (`AFTER INSERT/UPDATE/DELETE`) triggers across 100% of tenant tables from
//! `aifina-schema-gen` + portable operational tables (`0` omissions, `0` drift).

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use aifina_schema_gen::{LogicalType, baseline_table_specs};

#[path = "build_support/extra_tables.rs"]
mod extra_tables;
use extra_tables::{ColKind, EXTRA_TABLES};

fn col_expr(prefix: &str, name: &str, kind: ColKind, nullable: bool) -> String {
    match kind {
        ColKind::Text => format!("{prefix}.{name}"),
        ColKind::Blob => format!(
            r"CASE WHEN {prefix}.{name} IS NULL THEN NULL ELSE '\x' || lower(hex({prefix}.{name})) END"
        ),
        ColKind::Int => {
            if nullable {
                format!(
                    "CASE WHEN {prefix}.{name} IS NULL THEN NULL ELSE CAST({prefix}.{name} AS TEXT) END"
                )
            } else {
                format!("CAST({prefix}.{name} AS TEXT)")
            }
        }
        ColKind::Bool => {
            if nullable {
                format!(
                    "CASE WHEN {prefix}.{name} IS NULL THEN NULL WHEN {prefix}.{name} = 1 THEN json('true') ELSE json('false') END"
                )
            } else {
                format!("CASE WHEN {prefix}.{name} = 1 THEN json('true') ELSE json('false') END")
            }
        }
    }
}

fn json_obj_expr(prefix: &str, cols: &[(&str, ColKind, bool)]) -> String {
    let mut parts = Vec::with_capacity(cols.len() * 2);
    for &(name, kind, nullable) in cols {
        parts.push(format!("'{name}'"));
        parts.push(col_expr(prefix, name, kind, nullable));
    }
    format!("json_object({})", parts.join(", "))
}

fn pk_obj_expr(prefix: &str, table: &str, pk_cols: &[&str]) -> String {
    if table == "cmd_receipt" {
        return format!(
            "json_object('org_id', {prefix}.org_id, 'idempotency_key', {prefix}.idempotency_key)"
        );
    }
    let mut parts = Vec::with_capacity(pk_cols.len() * 2);
    for &c in pk_cols {
        parts.push(format!("'{c}'"));
        parts.push(format!("{prefix}.{c}"));
    }
    format!("json_object({})", parts.join(", "))
}

fn emit_admission_triggers(out: &mut String, table: &str, nullable_org: bool) {
    for (suffix, op, row_ref) in [
        ("ins", "INSERT", "NEW"),
        ("upd", "UPDATE", "OLD"),
        ("del", "DELETE", "OLD"),
    ] {
        let null_guard = if nullable_org {
            format!("{row_ref}.org_id IS NOT NULL AND ")
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "CREATE TRIGGER IF NOT EXISTS trg_{table}_write_admission_{suffix}\n\
             BEFORE {op} ON {table}\n\
             FOR EACH ROW\n\
             WHEN {null_guard}NOT EXISTS (\n\
                 SELECT 1 FROM core_organization o\n\
                 JOIN sys_org_local_epoch e ON e.org_id = o.id\n\
                 JOIN sys_runtime_lineage l ON l.org_id = o.id\n\
                 WHERE o.id = {row_ref}.org_id\n\
                   AND o.write_fence_state = 'ACTIVE'\n\
                   AND e.write_fenced = 0\n\
                   AND e.active_epoch = o.placement_epoch\n\
                   AND l.fenced_read_only = 0\n\
                   AND l.reconciliation_status = 'CLEAN'\n\
             )\n\
             BEGIN\n\
                 SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite {table} {op} write admission denied');\n\
             END;"
        );
    }
}

fn emit_core_org_admission_triggers(out: &mut String, portable_cols: &[(&str, ColKind, bool)]) {
    let diff_clauses: Vec<String> = portable_cols
        .iter()
        .filter(|(name, _, _)| *name != "id")
        .map(|(name, _, _)| format!("OLD.{name} IS NOT NEW.{name}"))
        .collect();
    let diff_cond = diff_clauses.join(" OR ");
    let _ = writeln!(
        out,
        "CREATE TRIGGER IF NOT EXISTS trg_core_organization_write_admission_upd\n\
         BEFORE UPDATE ON core_organization\n\
         FOR EACH ROW\n\
         WHEN ({diff_cond}) AND NOT EXISTS (\n\
             SELECT 1 FROM sys_org_local_epoch e\n\
             JOIN sys_runtime_lineage l ON l.org_id = e.org_id\n\
             WHERE e.org_id = OLD.id\n\
               AND OLD.write_fence_state = 'ACTIVE'\n\
               AND e.write_fenced = 0\n\
               AND e.active_epoch = OLD.placement_epoch\n\
               AND l.fenced_read_only = 0\n\
               AND l.reconciliation_status = 'CLEAN'\n\
         )\n\
         BEGIN\n\
             SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite core_organization UPDATE write admission denied');\n\
         END;"
    );
    let _ = writeln!(
        out,
        "CREATE TRIGGER IF NOT EXISTS trg_core_organization_write_admission_del\n\
         BEFORE DELETE ON core_organization\n\
         FOR EACH ROW\n\
         WHEN NOT EXISTS (\n\
             SELECT 1 FROM sys_org_local_epoch e\n\
             JOIN sys_runtime_lineage l ON l.org_id = e.org_id\n\
             WHERE e.org_id = OLD.id\n\
               AND OLD.write_fence_state = 'ACTIVE'\n\
               AND e.write_fenced = 0\n\
               AND e.active_epoch = OLD.placement_epoch\n\
               AND l.fenced_read_only = 0\n\
               AND l.reconciliation_status = 'CLEAN'\n\
         )\n\
         BEGIN\n\
             SELECT RAISE(ABORT, 'AXIOMA_PLACEMENT_FENCED: sqlite core_organization DELETE write admission denied');\n\
         END;"
    );
}

fn emit_cdc_triggers(
    out: &mut String,
    table: &str,
    org_col: &str,
    pk_cols: &[&str],
    cols: &[(&str, ColKind, bool)],
    nullable_org: bool,
    update_diff_only: bool,
) {
    let replace_legacy_blob_encoding = cols.iter().any(|(_, k, _)| matches!(k, ColKind::Blob));
    let new_obj = json_obj_expr("NEW", cols);
    let old_obj = json_obj_expr("OLD", cols);
    let pk_new = pk_obj_expr("NEW", table, pk_cols);
    let pk_old = pk_obj_expr("OLD", table, pk_cols);
    let upd_diff_guard = if update_diff_only {
        let clauses: Vec<String> = cols
            .iter()
            .filter(|(name, _, _)| *name != org_col)
            .map(|(name, _, _)| format!("OLD.{name} IS NOT NEW.{name}"))
            .collect();
        format!(" AND ({})", clauses.join(" OR "))
    } else {
        String::new()
    };

    for (suffix, op, kind, row_ref, pk_e, new_e, old_e) in [
        (
            "ins",
            "INSERT",
            "I",
            "NEW",
            pk_new.as_str(),
            new_obj.as_str(),
            "NULL",
        ),
        (
            "upd",
            "UPDATE",
            "U",
            "NEW",
            pk_new.as_str(),
            new_obj.as_str(),
            old_obj.as_str(),
        ),
        (
            "del",
            "DELETE",
            "D",
            "OLD",
            pk_old.as_str(),
            "NULL",
            old_obj.as_str(),
        ),
    ] {
        let null_guard = if nullable_org {
            format!("{row_ref}.{org_col} IS NOT NULL AND ")
        } else {
            String::new()
        };
        let extra_upd = if op == "UPDATE" {
            upd_diff_guard.as_str()
        } else {
            ""
        };
        if replace_legacy_blob_encoding {
            let _ = writeln!(out, "DROP TRIGGER IF EXISTS trg_{table}_cdc_{suffix};");
        }
        let _ = writeln!(
            out,
            "CREATE TRIGGER IF NOT EXISTS trg_{table}_cdc_{suffix}\n\
             AFTER {op} ON {table}\n\
             FOR EACH ROW\n\
             WHEN {null_guard}EXISTS (\n\
                 SELECT 1 FROM sys_org_local_epoch e\n\
                 WHERE e.org_id = {row_ref}.{org_col} AND e.cdc_capture_on = 1\n\
             ){extra_upd}\n\
             BEGIN\n\
                 INSERT INTO sys_migration_cdc_log (\n\
                     org_id, table_name, op_kind, pk_tuple_jcs, row_payload_jcs, old_row_payload_jcs, recorded_at\n\
                 ) VALUES (\n\
                     {row_ref}.{org_col}, '{table}', '{kind}', {pk_e}, {new_e}, {old_e},\n\
                     CAST((unixepoch('subsec') * 1000) AS INTEGER)\n\
                 );\n\
             END;"
        );
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql");
    println!("cargo:rerun-if-changed=sql/0005_partner_tx2.sql");

    let base_sql = fs::read_to_string("sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql")?;
    let partner_tx2_sql = fs::read_to_string("sql/0005_partner_tx2.sql")?;
    let mut full = String::with_capacity(base_sql.len() + partner_tx2_sql.len() + 128 * 1024);
    full.push_str(include_str!("sql/sys_outbox.sql"));
    full.push_str(&base_sql);
    full.push('\n');
    full.push_str(&partner_tx2_sql);
    full.push_str(
        "\n-- === Auto-generated Write-Admission & CDC Triggers (all tenant tables) ===\n",
    );

    let mut resto_triggers = String::new();
    let mut procurement_triggers = String::new();
    let mut attendance_triggers = String::new();
    let mut finbridge_triggers = String::new();
    for spec in baseline_table_specs() {
        if !(spec.rls.tenant_scoped || spec.rls.shared_nullable_org) {
            continue;
        }
        let is_core_org = spec.name == "core_organization";
        let cols: Vec<(&str, ColKind, bool)> = spec
            .columns
            .iter()
            .filter(|c| !(is_core_org && matches!(c.name, "placement_epoch" | "write_fence_state")))
            .map(|c| {
                let kind = match c.ty {
                    LogicalType::BoolFlag => ColKind::Bool,
                    LogicalType::DigestBlob => ColKind::Blob,
                    LogicalType::MoneyMinorI64
                    | LogicalType::QtyMicroI64
                    | LogicalType::UnixEpochMsI64 => ColKind::Int,
                    LogicalType::PrefixedUlid
                    | LogicalType::QtyScaled11
                    | LogicalType::BusinessDate
                    | LogicalType::SignedJcsText
                    | LogicalType::SearchableJson
                    | LogicalType::CanonicalText
                    | LogicalType::SnapshotXid => ColKind::Text,
                };
                (c.name, kind, c.nullable)
            })
            .collect();

        let pk_cols: Vec<&str> = if spec.rls.shared_nullable_org {
            vec!["org_id", "id"]
        } else {
            spec.primary_key.clone()
        };
        let triggers = if matches!(
            spec.name,
            "seam_attendance_inbox" | "pay_timesheet_t13" | "pay_retro_recalc_queue"
        ) {
            &mut attendance_triggers
        } else if matches!(
            spec.name,
            "procurement_contract" | "procurement_event_log" | "treasury_shield_incident"
        ) {
            &mut procurement_triggers
        } else if spec.name.starts_with("resto_") {
            &mut resto_triggers
        } else {
            &mut full
        };
        let start = triggers.len();
        if is_core_org {
            emit_core_org_admission_triggers(triggers, &cols);
        } else {
            emit_admission_triggers(triggers, spec.name, spec.rls.shared_nullable_org);
        }
        emit_cdc_triggers(
            triggers,
            spec.name,
            spec.rls.org_column,
            &pk_cols,
            &cols,
            spec.rls.shared_nullable_org,
            is_core_org,
        );
        if spec.name.starts_with("finbridge_") {
            finbridge_triggers.push_str(&triggers[start..]);
        }
    }

    for extra in EXTRA_TABLES {
        if extra.admission_trigger {
            emit_admission_triggers(&mut full, extra.name, false);
        }
        emit_cdc_triggers(
            &mut full,
            extra.name,
            "org_id",
            extra.pk_cols,
            extra.cols,
            false,
            false,
        );
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out_dir.join("finbridge_cdc.sql"), finbridge_triggers)?;
    fs::write(out_dir.join("sqlite_before_attendance_cdc.sql"), full)?;
    fs::write(out_dir.join("attendance_cdc.sql"), attendance_triggers)?;
    fs::write(out_dir.join("procurement_cdc.sql"), procurement_triggers)?;
    fs::write(out_dir.join("resto_cdc.sql"), resto_triggers)?;
    Ok(())
}
