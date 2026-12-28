//! Determinism, invariant validation, and Dual-DB parity tests for `aifina-schema-gen`.

#![forbid(unsafe_code)]

use aifina_schema_gen::{
    ColumnSpec, DialectScope, DualDbDdlCompiler, LogicalType, MutabilityPolicy, RlsConfig,
    SchemaGenError, TableSpec, baseline_table_specs, compile_all_pg19_migration,
    compile_all_sqlite_migration, global_catalog_table_names, shared_nullable_org_table_names,
    tenant_scoped_table_names, worm_table_names,
};

#[test]
fn compiled_migrations_are_byte_deterministic_and_complete() -> Result<(), SchemaGenError> {
    let specs = baseline_table_specs();
    assert!(
        specs.len() >= 90,
        "expected full baseline SDK manifest (>= 90 tables), got {}",
        specs.len()
    );

    let pg1 = compile_all_pg19_migration(&specs)?;
    let pg2 = compile_all_pg19_migration(&specs)?;
    assert_eq!(pg1, pg2, "PG19 compilation must be byte-deterministic");

    let sq1 = compile_all_sqlite_migration(&specs)?;
    let sq2 = compile_all_sqlite_migration(&specs)?;
    assert_eq!(sq1, sq2, "SQLite compilation must be byte-deterministic");

    // Zero floating SQL types and zero flag-8 binary json_valid bugs
    let pg_low = pg1.to_ascii_lowercase();
    assert!(!pg_low.contains("double precision"));
    assert!(!pg_low.contains("float8"));
    assert!(!pg_low.contains("float4"));
    assert!(!sq1.contains("json_valid(") || sq1.contains("json_valid(") && !sq1.contains(", 8)"));
    assert!(sq1.contains(") STRICT;"));
    assert!(sq1.contains("DEFERRABLE INITIALLY DEFERRED"));

    // Verify core_organization keys on `id`
    assert!(
        pg1.contains("CALL axioma.install_paired_force_rls('public', 'core_organization', 'id',"),
        "core_organization must install paired FORCE RLS keyed on `id`"
    );

    // Verify all 4 shared nullable-org tables emit paired FORCE RLS with nullable read / non-null write
    let shared = shared_nullable_org_table_names();
    for required in [
        "authz_role",
        "authz_policy",
        "authz_sod_rule",
        "ext_field_def",
    ] {
        assert!(
            shared.contains(&required),
            "missing shared nullable-org table `{required}`"
        );
        assert!(
            pg1.contains(&format!(
                "ALTER TABLE public.{required} FORCE ROW LEVEL SECURITY;"
            )),
            "shared nullable-org table `{required}` must enable FORCE RLS"
        );
        assert!(
            pg1.contains(&format!(
                "CREATE POLICY axg_tenant ON public.{required} AS RESTRICTIVE FOR ALL TO axioma_app USING (org_id IS NULL OR org_id = (SELECT axioma.current_org_id())) WITH CHECK (org_id IS NOT NULL AND org_id = (SELECT axioma.current_org_id()));"
            )),
            "shared nullable-org table `{required}` must enforce nullable read / own non-null write"
        );
    }

    // Verify global catalogs receive SELECT only (no INSERT/UPDATE/DELETE)
    for cat in global_catalog_table_names() {
        assert!(
            pg1.contains(&format!(
                "GRANT SELECT ON TABLE public.{cat} TO axioma_app, axioma_ledger_guard;"
            )),
            "global catalog `{cat}` must grant SELECT only"
        );
    }

    // Verify WORM tables install BEFORE UPDATE OR DELETE + BEFORE TRUNCATE triggers
    for spec in specs.iter().filter(|t| t.mutability.is_append_only()) {
        let worm = spec.name;
        if spec.dialect_scope != DialectScope::SqliteOnly {
            assert!(
                pg1.contains(&format!("trg_worm_{worm}_trunc BEFORE TRUNCATE")),
                "WORM table `{worm}` must install BEFORE TRUNCATE trigger"
            );
        }
        if spec.dialect_scope != DialectScope::PostgresOnly {
            assert!(
                sq1.contains(&format!("trg_sqlite_worm_{worm}_upd BEFORE UPDATE")),
                "SQLite WORM table `{worm}` must install BEFORE UPDATE trigger"
            );
        }
    }

    assert!(
        tenant_scoped_table_names().contains(&"core_organization"),
        "core_organization must be in tenant_scoped_table_names"
    );

    // Regression: Blocker 1 (T12 balance + post-seal triggers + self-seal CHECK in BOTH dialects)
    assert!(
        pg1.contains("trg_fin_journal_entry_balance_i1 BEFORE INSERT ON public.fin_entry_seal")
    );
    assert!(
        pg1.contains("trg_fin_line_01_no_post_after_seal BEFORE INSERT ON public.fin_journal_line")
    );
    assert!(
        pg1.contains("CONSTRAINT chk_fin_journal_entry_seal_self CHECK (seal_entry_id = id)"),
        "PG19 fin_journal_entry must enforce seal_entry_id = id"
    );
    assert!(
        pg1.contains("ADD CONSTRAINT chk_fin_journal_entry_seal_self CHECK (seal_entry_id = id)"),
        "PG19 migration must idempotently add chk_fin_journal_entry_seal_self on existing tables"
    );
    assert!(sq1.contains("trg_sqlite_fin_entry_seal_i1 BEFORE INSERT ON fin_entry_seal"));
    assert!(
        sq1.contains("trg_sqlite_fin_line_no_post_after_seal BEFORE INSERT ON fin_journal_line")
    );
    assert!(
        sq1.contains("CHECK (seal_entry_id = id)"),
        "SQLite fin_journal_entry must enforce seal_entry_id = id"
    );

    // Regression: Blocker 2 (auditor write ban rejects both external_auditor and builtin.auditor)
    assert!(pg1.contains("NOT IN ('external_auditor', 'builtin.auditor')"));

    // Regression: Major 1 (shared_nullable_org grants SELECT ONLY to axioma_ledger_guard + global row immutable trigger)
    for required in [
        "authz_role",
        "authz_policy",
        "authz_sod_rule",
        "ext_field_def",
    ] {
        assert!(pg1.contains(&format!(
            "GRANT SELECT ON TABLE public.{required} TO axioma_ledger_guard;"
        )));
        assert!(!pg1.contains(&format!(
            "GRANT SELECT, INSERT, UPDATE ON TABLE public.{required} TO axioma_ledger_guard;"
        )));
        assert!(pg1.contains(&format!("trg_shared_global_immutable_{required}")));
        assert!(sq1.contains(&format!("trg_sqlite_shared_global_{required}_upd")));
    }

    // Regression: Major 3 (cmd_receipt includes updated_at for fresh generated schema parity)
    assert!(pg1.contains("updated_at BIGINT NOT NULL"));
    assert!(sq1.contains("updated_at INTEGER NOT NULL"));

    // Regression: Major 4 (T11 temporal non-overlap on ref_jurisdiction in BOTH dialects)
    assert!(pg1.contains("CONSTRAINT excl_ref_jurisdiction_active_slice EXCLUDE USING gist"));
    assert!(
        sq1.contains("trg_sqlite_ref_jurisdiction_no_overlap BEFORE INSERT ON ref_jurisdiction")
    );

    // Regression: Major 5 (QtyScaled11 SQLite strict numeric + NUL-byte rejection constraint)
    assert!(sq1.contains("qty_scaled11 TEXT NOT NULL COLLATE BINARY CHECK ("));
    assert!(sq1.contains("instr(hex(qty_scaled11), '00') = 0"));
    assert!(sq1.contains("length(CAST(qty_scaled11 AS BLOB)) = length(qty_scaled11)"));
    assert!(sq1.contains("NOT GLOB '*[^0-9]*'"));

    // CoA book_scope uniqueness, 000.OB bridge exclusivity, BLAKE3 dimension sets & hot-slot FKs
    assert!(
        pg1.contains(
            "fin_account_org_book_code_uq ON public.fin_account (org_id, book_scope, code)"
        )
    );
    assert!(sq1.contains("fin_account_org_book_code_uq ON fin_account (org_id, book_scope, code)"));
    assert!(pg1.contains("chk_fin_account_version_bridge_000ob"));
    assert!(sq1.contains("account_kind = 'off_balance_bridge' AND code = '000.OB'"));
    for tbl in [
        "fin_coa_profile",
        "fin_dimension_set",
        "fin_dimension_set_entry",
    ] {
        assert!(
            tenant_scoped_table_names().contains(&tbl),
            "missing tenant-scoped table `{tbl}`"
        );
        assert!(
            pg1.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
            )),
            "table `{tbl}` must install paired FORCE RLS"
        );
    }
    assert!(pg1.contains("dim_count BETWEEN 1 AND 16"));
    assert!(sq1.contains("dim_count BETWEEN 1 AND 16"));
    assert!(pg1.contains("fin_dim_entry_reverse_lookup_idx"));
    assert!(sq1.contains("fin_dim_entry_reverse_lookup_idx"));
    assert!(pg1.contains(
        "FOREIGN KEY (org_id, contract_id) REFERENCES cat_contract (org_id, id) ON DELETE RESTRICT"
    ));
    assert!(sq1.contains("FOREIGN KEY (org_id, dimension_set_id) REFERENCES fin_dimension_set (org_id, id) ON DELETE RESTRICT"));

    // Settlement open items, role bindings, N-ary WORM batches/legs, 4-component zero-drift CHECK, deferred seal FK & view
    for tbl in [
        "fin_settlement_account_role",
        "fin_open_item",
        "fin_settlement_batch",
        "fin_settlement_leg",
    ] {
        assert!(
            tenant_scoped_table_names().contains(&tbl),
            "missing tenant-scoped settlement table `{tbl}`"
        );
        assert!(
            pg1.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
            )),
            "settlement table `{tbl}` must install paired FORCE RLS"
        );
    }
    for worm_tbl in ["fin_settlement_batch", "fin_settlement_leg"] {
        assert!(
            worm_table_names().contains(&worm_tbl),
            "settlement table `{worm_tbl}` must be WORM"
        );
    }
    assert!(pg1.contains("fin_open_item_active_fifo_idx"));
    assert!(sq1.contains("fin_open_item_active_fifo_idx"));
    assert!(pg1.contains("open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN'"));
    assert!(sq1.contains("open_amount_minor = 0 AND open_vat_minor = 0 AND open_bu_base_minor = 0 AND open_nu_base_minor = 0 AND status <> 'OPEN'"));
    assert!(pg1.contains("FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT"));
    assert!(sq1.contains("FOREIGN KEY (org_id, book_code, open_item_id) REFERENCES fin_open_item (org_id, book_code, id) ON DELETE RESTRICT"));
    assert!(pg1.contains("fk_batch_requires_last_leg"));
    assert!(sq1.contains("FOREIGN KEY (org_id, id, expected_legs) REFERENCES fin_settlement_leg (org_id, batch_id, leg_no) DEFERRABLE INITIALLY DEFERRED"));
    assert!(pg1.contains("CREATE OR REPLACE VIEW public.fin_settlement_allocation"));
    assert!(sq1.contains("CREATE VIEW IF NOT EXISTS fin_settlement_allocation"));

    // FX revaluation contractual rules, WORM audit, paired FORCE RLS & relaxed open_item base bounds
    for tbl in ["fin_contract_fx_rule", "fin_fx_revaluation"] {
        assert!(
            tenant_scoped_table_names().contains(&tbl),
            "missing `{tbl}`"
        );
        assert!(
            pg1.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
            )),
            "`{tbl}` must install paired FORCE RLS"
        );
    }
    assert!(worm_table_names().contains(&"fin_fx_revaluation"));
    for token in [
        "fin_fx_reval_open_item_source_uq",
        "fin_fx_reval_spot_source_uq",
        "fin_fx_reval_reversal_uq",
        "sync_outbox_kudir_source_uq",
        "ERR_LEDGER_IMMUTABLE",
        "fx_settlement_mode = 'NONE'",
    ] {
        assert!(pg1.contains(token), "PG migration missing `{token}`");
        assert!(sq1.contains(token), "SQLite migration missing `{token}`");
    }

    // MonthCloseDAG, Stage 6V VAT 170, 3-channel PBU 18/02, and M1 HR Lite tables + paired FORCE RLS
    for tbl in [
        "fin_month_close_run",
        "tax_vat_170_proportion_snap",
        "tax_deferred_item_snap",
        "tax_deferred_balance_snap",
        "hr_pii_vault",
        "hr_person",
        "hr_staffing_slot",
        "hr_employment",
        "hr_efs1_outbox",
        "pay_calc_register",
    ] {
        assert!(
            tenant_scoped_table_names().contains(&tbl),
            "missing `{tbl}`"
        );
        assert!(
            pg1.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
            )),
            "`{tbl}` must install paired FORCE RLS"
        );
    }
    for worm_tbl in [
        "tax_vat_170_proportion_snap",
        "tax_deferred_item_snap",
        "tax_deferred_balance_snap",
    ] {
        assert!(
            worm_table_names().contains(&worm_tbl),
            "`{worm_tbl}` must be WORM"
        );
    }
    for token in [
        "fin_month_close_active_succeeded_uq",
        "tax_vat_170_run_period_uq",
        "tax_deferred_item_unique_uq",
        "tax_deferred_balance_unique_uq",
        "hr_employment_org_id_person_uq",
        "hr_efs1_signed_event_uq",
        "pay_calc_displace_uq",
        "ERR_MONTH_CLOSE_FINALIZE_GUARD",
        "ERR_PAY_M1_RETRO_FORBIDDEN",
        "ERR_HR_SLOT_FTE_EXCEEDED",
    ] {
        assert!(pg1.contains(token), "PG migration missing `{token}`");
        assert!(sq1.contains(token), "SQLite migration missing `{token}`");
    }
    assert!(pg1.contains("excl_pay_calc_active_time_overlap"));
    assert!(sq1.contains("ERR_PAY_TIME_OVERLAP"));

    // RU VAT 2026 (PP No. 26) operational books, ceilings, advance ledger & Art. 170 proportion
    for tbl in [
        "ru_vat_invoice",
        "ru_vat_purchase_book",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "ru_vat_deduction_cap",
        "ru_vat_advance_ledger",
        "ru_vat_separate_prop",
        "ru_vat_advance_clear",
    ] {
        assert!(
            tenant_scoped_table_names().contains(&tbl),
            "missing `{tbl}`"
        );
        assert!(
            pg1.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
            )),
            "`{tbl}` must install paired FORCE RLS"
        );
    }
    for worm_tbl in [
        "ru_vat_invoice",
        "ru_vat_purchase_book",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "ru_vat_separate_prop",
        "ru_vat_advance_clear",
    ] {
        assert!(
            worm_table_names().contains(&worm_tbl),
            "`{worm_tbl}` must be WORM"
        );
    }
    for token in [
        "line_5b_advance_sf_jcs",
        "col_7a_shipment_sf_ref",
        "col_11a_advance_sf_line5b",
        "col_14a_pre2026_base_minor",
        "col_17a_pre2026_vat20_minor",
        "FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) ON DELETE RESTRICT",
        "l.filing_unit_id = NEW.filing_unit_id",
        "net_minor + vat_minor = gross_minor",
        "cum_deducted_minor <= orig_vat_minor",
        "vat_deducted_minor + vat_to_cost_minor = pool_19_total_minor",
        "ERR_RU_VAT_CAP_HEADER_IMMUTABLE",
        "ERR_RU_VAT_FILING_UNIT_MISMATCH",
        "ERR_TAX_PERIOD_LOCKED",
    ] {
        assert!(pg1.contains(token), "PG migration missing `{token}`");
        assert!(sq1.contains(token), "SQLite migration missing `{token}`");
    }
    use aifina_schema_gen::ru_vat_tables::{UpgradeTarget, upgrade_sql};
    let up_pg = upgrade_sql(UpgradeTarget::Postgres)?;
    let up_sq = upgrade_sql(UpgradeTarget::Sqlite {
        legacy_snapshot_objects: None,
        legacy_advance_objects: None,
    })?;
    assert!(
        up_pg.contains("ru_vat_invoice")
            && up_pg.contains("ERR_RU_VAT_FILING_UNIT_MISMATCH")
            && up_pg.contains("l.filing_unit_id = NEW.filing_unit_id")
            && up_pg.contains("ERR_TAX_PERIOD_LOCKED")
    );
    assert!(
        up_sq.contains("ru_vat_invoice")
            && up_sq.contains("ERR_RU_VAT_FILING_UNIT_MISMATCH")
            && up_sq.contains("l.filing_unit_id = NEW.filing_unit_id")
            && up_sq.contains("ERR_TAX_PERIOD_LOCKED")
    );

    Ok(())
}

#[test]
fn rejects_temporal_and_sealed_specs_without_composite_pk() {
    let bad_temporal = TableSpec {
        schema: "public",
        name: "bad_temporal",
        columns: vec![
            ColumnSpec::not_null("id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("account_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("valid_from", LogicalType::BusinessDate),
            ColumnSpec::nullable("valid_to", LogicalType::BusinessDate),
            ColumnSpec::nullable("superseded_by_id", LogicalType::PrefixedUlid),
            ColumnSpec::nullable("superseded_at", LogicalType::UnixEpochMsI64),
        ],
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::TemporalSupersedeOnly {
            scope_key_col: "account_id",
            valid_from_col: "valid_from",
            valid_to_col: "valid_to",
        },
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: aifina_schema_gen::SyncClass::ClassCMasterData,
        dialect_scope: aifina_schema_gen::DialectScope::DualDb,
        constraints: vec![],
    };
    assert!(matches!(
        DualDbDdlCompiler::compile_pg19(&bad_temporal),
        Err(SchemaGenError::InvalidTableSpec { .. })
    ));

    let bad_sealed = TableSpec {
        schema: "public",
        name: "bad_sealed",
        columns: vec![
            ColumnSpec::not_null("id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("seal_entry_id", LogicalType::PrefixedUlid),
        ],
        primary_key: vec!["id"],
        mutability: MutabilityPolicy::fin_entry_seal_header(),
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: aifina_schema_gen::SyncClass::ClassALedgerWorm,
        dialect_scope: aifina_schema_gen::DialectScope::DualDb,
        constraints: vec![],
    };
    assert!(matches!(
        DualDbDdlCompiler::compile_sqlite_strict(&bad_sealed),
        Err(SchemaGenError::InvalidTableSpec { .. })
    ));

    let nullable_seal = TableSpec {
        schema: "public",
        name: "bad_nullable_seal",
        columns: vec![
            ColumnSpec::not_null("id", LogicalType::PrefixedUlid),
            ColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
            ColumnSpec::nullable("seal_entry_id", LogicalType::PrefixedUlid),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::fin_entry_seal_header(),
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: aifina_schema_gen::SyncClass::ClassALedgerWorm,
        dialect_scope: aifina_schema_gen::DialectScope::DualDb,
        constraints: vec![],
    };
    assert!(matches!(
        DualDbDdlCompiler::compile_pg19(&nullable_seal),
        Err(SchemaGenError::InvalidTableSpec { .. })
    ));
    assert!(matches!(
        DualDbDdlCompiler::compile_sqlite_strict(&nullable_seal),
        Err(SchemaGenError::InvalidTableSpec { .. })
    ));
}

#[test]
fn sync_class_registry_covers_all_baseline_and_compiled_tables() -> Result<(), SchemaGenError> {
    use aifina_schema_gen::{
        SyncClass, SyncOwner, extract_compiled_table_names, is_secret_or_local_derived,
        reconcile_dialect_tables, sync_registry, wire_sync_class_tag,
    };
    use std::collections::BTreeMap;

    let specs = baseline_table_specs();
    let registry = sync_registry();
    assert_eq!(
        registry.len(),
        specs.len(),
        "every baseline table must have an explicit sync registry entry"
    );

    let mut by_name = BTreeMap::new();
    for entry in &registry {
        assert!(
            by_name.insert(entry.name, *entry).is_none(),
            "duplicate table `{}` in sync registry",
            entry.name
        );
        // Every sync class maps to a stable wire tag
        assert!(!wire_sync_class_tag(entry.sync_class).is_empty());
        // Local derived tables and secrets must be excluded from tenant sync envelopes
        if entry.sync_class == SyncClass::ClassDLocalDerived
            || is_secret_or_local_derived(entry.name, entry.sync_class)
        {
            assert!(
                entry.excluded_from_sync,
                "table `{}` is local-derived or secret and must be excluded from sync",
                entry.name
            );
        }
    }

    // Reconcile dialect parity report against compiled PG19 and SQLite DDL
    let report = reconcile_dialect_tables();
    assert_eq!(report.total_baseline, specs.len());
    assert_eq!(
        report.pg_tables.len(),
        report.common_tables.len() + report.pg_only.len()
    );
    assert_eq!(
        report.sqlite_tables.len(),
        report.common_tables.len() + report.sqlite_only.len()
    );
    for (name, owner) in &report.pg_only {
        assert_eq!(
            *owner,
            SyncOwner::CloudAuthoritative,
            "PG-only table `{name}` must be CloudAuthoritative"
        );
    }
    for (name, owner) in &report.sqlite_only {
        assert_eq!(
            *owner,
            SyncOwner::ClientLocalOnly,
            "SQLite-only table `{name}` must be ClientLocalOnly"
        );
    }

    let pg_sql = compile_all_pg19_migration(&specs)?;
    let sq_sql = compile_all_sqlite_migration(&specs)?;
    let pg_compiled = extract_compiled_table_names(&pg_sql);
    let sq_compiled = extract_compiled_table_names(&sq_sql);

    for table in &pg_compiled {
        assert!(
            by_name.contains_key(table.as_str()),
            "compiled PG table `{table}` has no sync-class & owner decision"
        );
    }
    for table in &sq_compiled {
        let lookup = table.strip_prefix("_raw_").unwrap_or(table.as_str());
        assert!(
            by_name.contains_key(lookup),
            "compiled SQLite table `{table}` has no sync-class & owner decision"
        );
    }

    Ok(())
}
