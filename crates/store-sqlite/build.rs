//! Generates complete SQLite 3.54 STRICT P2.3 write-admission (`BEFORE INSERT/UPDATE/DELETE`)
//! and CDC capture (`AFTER INSERT/UPDATE/DELETE`) triggers across 100% of tenant tables from
//! `aifina-schema-gen` + portable operational tables (`0` omissions, `0` drift).

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use aifina_schema_gen::baseline_table_specs;

#[path = "build_support/extra_tables.rs"]
mod extra_tables;
use extra_tables::EXTRA_TABLES;
#[path = "build_support/cdc.rs"]
mod cdc;
use cdc::{emit_admission_triggers, emit_cdc_triggers};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build_support");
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

    let sdk = aifina_schema_gen::sdk_domain_tables::sqlite_online_sql()?;
    fs::write(
        PathBuf::from(env::var("OUT_DIR")?).join("sqlite_sdk_online.sql"),
        &sdk,
    )?;
    full.push_str(&sdk);
    // Keep each table's trigger batch addressable by incremental installers.
    let mut ranges = String::from("&[\n");
    for spec in baseline_table_specs() {
        if spec.dialect_scope == aifina_schema_gen::DialectScope::PostgresOnly
            || spec.rls.tenant_account_scoped
            || !(spec.rls.tenant_scoped || spec.rls.shared_nullable_org)
        {
            continue;
        }
        let start = full.len();
        cdc::emit_table(&mut full, &spec);
        writeln!(ranges, "({:?}, {start}..{}),", spec.name, full.len())?;
    }

    for table in aifina_schema_gen::sdk_domain_tables::tenant_tables() {
        use aifina_schema_gen::sdk_domain_tables::Storage;
        use cdc::ColKind;
        let start = full.len();
        let columns: Vec<_> = table
            .columns()
            .map(|(name, ty, nullable)| {
                let kind = match ty {
                    Storage::Text => ColKind::Text,
                    Storage::Integer | Storage::BigInt | Storage::Serial => ColKind::Int,
                    Storage::Bool => ColKind::Bool,
                };
                (name, kind, nullable)
            })
            .collect();
        let keys = table
            .primary_key
            .iter()
            .filter(|&&key| key != "org_id")
            .map(|key| format!(" OR NEW.{key} IS NOT OLD.{key}"))
            .collect::<String>();
        writeln!(
            full,
            "CREATE TRIGGER IF NOT EXISTS trg_{0}_immutable_key BEFORE UPDATE ON {0}
            WHEN NEW.org_id IS NOT OLD.org_id{keys}
            BEGIN SELECT RAISE(ABORT, 'immutable SDK migration key'); END;",
            table.name
        )?;
        emit_admission_triggers(&mut full, table.name, false);
        emit_cdc_triggers(
            &mut full,
            table.name,
            "org_id",
            table.primary_key,
            &columns,
            false,
            false,
        );
        writeln!(ranges, "({:?}, {start}..{}),", table.name, full.len())?;
    }

    for extra in EXTRA_TABLES {
        let start = full.len();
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
        writeln!(ranges, "({:?}, {start}..{}),", extra.name, full.len())?;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    // Archive custody is also required on standalone installs without CDC.
    let custody = base_sql
        .split_inclusive(';')
        .map(str::trim)
        .find(|stmt| stmt.starts_with("CREATE TABLE IF NOT EXISTS custody_blob ("))
        .ok_or("missing native custody_blob DDL")?;
    fs::write(out_dir.join("custody_blob.sql"), custody)?;
    ranges.push(']');
    fs::write(out_dir.join("sqlite_cdc.sql"), full)?;
    fs::write(out_dir.join("sqlite_cdc_ranges.rs"), ranges)?;
    Ok(())
}
