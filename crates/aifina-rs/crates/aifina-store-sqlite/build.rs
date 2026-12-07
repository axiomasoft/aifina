//! Generates complete SQLite 3.54 STRICT P2.3 write-admission (`BEFORE INSERT/UPDATE/DELETE`)
//! and CDC capture (`AFTER INSERT/UPDATE/DELETE`) triggers across 100% of tenant tables from
//! `aifina-schema-gen` + portable operational tables (`0` omissions, `0` drift).

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use aifina_schema_gen::{LogicalType, baseline_table_specs};

struct ExtraCol {
    name: &'static str,
    kind: ColKind,
    nullable: bool,
}

#[derive(Clone, Copy)]
enum ColKind {
    Text,
    Int,
    Bool,
}

struct ExtraTable {
    name: &'static str,
    pk_cols: &'static [&'static str],
    admission_trigger: bool,
    cols: &'static [ExtraCol],
}

const EXTRA_TABLES: &[ExtraTable] = &[
    ExtraTable {
        name: "sys_outbox",
        pk_cols: &["event_id"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "event_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "topic",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "payload_jcs",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "status",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "occurred_at_ms",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "created_at_ms",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "tx_xid",
                kind: ColKind::Text,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "sync_entity_changelog",
        pk_cols: &["org_id", "id"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "entity_table",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "server_commit_seq",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "op_kind",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "row_version",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "payload_jcs",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "updated_at_ms",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "sys_external_effect_intent",
        pk_cols: &["org_id", "cmd_id"],
        admission_trigger: false,
        cols: &[
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "cmd_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "idempotency_key",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "effect_seq",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "placement_epoch",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "writer_epoch",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "gateway_kind",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "payload_jcs",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "state",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "external_receipt_ref",
                kind: ColKind::Text,
                nullable: true,
            },
            ExtraCol {
                name: "updated_at_ms",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "custody_blob",
        pk_cols: &["org_id", "blob_ref"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "blob_ref",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "sha256_hex",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "content_type",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "size_bytes",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "payload_bytes",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "hold_mode",
                kind: ColKind::Text,
                nullable: true,
            },
            ExtraCol {
                name: "retain_until_epoch_secs",
                kind: ColKind::Int,
                nullable: true,
            },
            ExtraCol {
                name: "created_at",
                kind: ColKind::Text,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "sys_tenant_sync_seq",
        pk_cols: &["org_id"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "last_commit_seq",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "agt_autonomy_grants",
        pk_cols: &["id"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "tenant_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "issuer_identity_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "issuer_engagement_id",
                kind: ColKind::Text,
                nullable: true,
            },
            ExtraCol {
                name: "engagement_epoch",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "status",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "revoked_at",
                kind: ColKind::Int,
                nullable: true,
            },
            ExtraCol {
                name: "created_at",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "partner_confirmation_tokens",
        pk_cols: &["token_id"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "token_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "tenant_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "engagement_epoch",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "status",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "invalidated_at",
                kind: ColKind::Int,
                nullable: true,
            },
            ExtraCol {
                name: "created_at",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
    ExtraTable {
        name: "partner_handover_step_log",
        pk_cols: &["handover_id", "engagement_epoch", "step_name"],
        admission_trigger: true,
        cols: &[
            ExtraCol {
                name: "handover_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "tenant_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "org_id",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "engagement_epoch",
                kind: ColKind::Int,
                nullable: false,
            },
            ExtraCol {
                name: "step_name",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "result_jcs",
                kind: ColKind::Text,
                nullable: false,
            },
            ExtraCol {
                name: "completed_at",
                kind: ColKind::Int,
                nullable: false,
            },
        ],
    },
];

fn col_expr(prefix: &str, name: &str, kind: ColKind, nullable: bool) -> String {
    match kind {
        ColKind::Text => format!("{prefix}.{name}"),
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
    println!("cargo:rerun-if-changed=../aifina-schema-gen/src/rls_manifest_tables.rs");

    let base_sql = fs::read_to_string("sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql")?;
    let partner_tx2_sql = fs::read_to_string("sql/0005_partner_tx2.sql")?;
    let mut full = String::with_capacity(base_sql.len() + partner_tx2_sql.len() + 128 * 1024);
    full.push_str(&base_sql);
    full.push('\n');
    full.push_str(&partner_tx2_sql);
    full.push_str(
        "\n-- === Auto-generated Write-Admission & CDC Triggers (all tenant tables) ===\n",
    );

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
                    LogicalType::MoneyMinorI64
                    | LogicalType::QtyMicroI64
                    | LogicalType::UnixEpochMsI64 => ColKind::Int,
                    LogicalType::PrefixedUlid
                    | LogicalType::QtyScaled11
                    | LogicalType::BusinessDate
                    | LogicalType::SignedJcsText
                    | LogicalType::SearchableJson
                    | LogicalType::CanonicalText
                    | LogicalType::SnapshotXid
                    | LogicalType::DigestBlob => ColKind::Text,
                };
                (c.name, kind, c.nullable)
            })
            .collect();

        let pk_cols: Vec<&str> = if spec.rls.shared_nullable_org {
            vec!["org_id", "id"]
        } else {
            spec.primary_key.clone()
        };
        if is_core_org {
            emit_core_org_admission_triggers(&mut full, &cols);
        } else {
            emit_admission_triggers(&mut full, spec.name, spec.rls.shared_nullable_org);
        }
        emit_cdc_triggers(
            &mut full,
            spec.name,
            spec.rls.org_column,
            &pk_cols,
            &cols,
            spec.rls.shared_nullable_org,
            is_core_org,
        );
    }

    for extra in EXTRA_TABLES {
        let cols: Vec<(&str, ColKind, bool)> = extra
            .cols
            .iter()
            .map(|c| (c.name, c.kind, c.nullable))
            .collect();
        if extra.admission_trigger {
            emit_admission_triggers(&mut full, extra.name, false);
        }
        emit_cdc_triggers(
            &mut full,
            extra.name,
            "org_id",
            extra.pk_cols,
            &cols,
            false,
            false,
        );
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    fs::write(out_dir.join("sqlite_p23_full.sql"), full)?;
    Ok(())
}
