//! Comprehensive unit tests for `SchemaModule` composition, Clean Core namespaces,
//! `DeferredSealHeader`, `SyncClass`, `#[pii]` Vault hooks, `Pg18Compat`, text-only JSON wire,
//! `AxiomaSyncSchema`, Bitemporal Pack Pinning, Leak-Free CAS, and Multi-Country/Holding tables.

use super::*;
use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, DualDbDdlCompiler, LogicalType as T, MutabilityPolicy,
    NamedConstraint, PiiTier, RlsConfig, SchemaGenError, SchemaNamespace, SyncClass, TableSpec,
    validate_pg18_compat, validate_plugin_ddl, validate_sqlite_text_json_only,
    validate_strict_namespace,
};
use crate::rls_compiler::{compile_all_pg19_migration, compile_all_sqlite_migration};

#[test]
fn schema_registry_composes_core_holding_and_packs_deterministically() -> Result<(), SchemaGenError>
{
    let reg = baseline_schema_registry();
    let ids = reg.module_ids();
    assert!(ids.contains(&"core.foundation"));
    assert!(ids.contains(&"packs.ru"));
    assert!(ids.contains(&"holding"));
    assert!(ids.contains(&"core.axioma_sync"));
    assert!(ids.contains(&"core.bitemporal_pack_pins"));
    assert!(ids.contains(&"core.leak_free_cas"));
    assert!(ids.contains(&"core.multi_country"));
    assert!(ids.contains(&"core.erp_sdk_integrations"));
    assert!(ids.contains(&"core.erp_sdk_edo"));
    assert!(ids.contains(&"core.erp_sdk_banking"));

    let specs = reg.compose();
    let pg = compile_all_pg19_migration(&specs)?;
    let sq = compile_all_sqlite_migration(&specs)?;
    assert_eq!(pg, compile_all_pg19_migration(&specs)?);
    assert_eq!(sq, compile_all_sqlite_migration(&specs)?);
    assert!(!pg.to_ascii_lowercase().contains("for portion of"));
    assert!(!sq.to_ascii_lowercase().contains("jsonb("));
    Ok(())
}

#[test]
fn enforces_clean_core_namespaces_and_bans_plugin_ddl_on_core_and_atcp() {
    assert_eq!(
        validate_strict_namespace("core_organization"),
        Ok(SchemaNamespace::Core)
    );
    assert_eq!(
        validate_strict_namespace("atcp_ae_vat_grid"),
        Ok(SchemaNamespace::AtcpPack)
    );
    assert_eq!(
        validate_strict_namespace("ext_custom_link"),
        Ok(SchemaNamespace::Extension)
    );
    assert_eq!(
        validate_strict_namespace("plg_acme_fleet_trips"),
        Ok(SchemaNamespace::Plugin)
    );
    assert!(validate_strict_namespace("atcp_rus_bad").is_err());
    assert!(validate_strict_namespace("plg_onlyone").is_err());
    assert!(validate_strict_namespace("random_unscoped").is_err());

    // Valid plugin DDL targeting its own namespace
    assert!(
        validate_plugin_ddl(
            "CREATE TABLE public.plg_acme_fleet_trips (org_id TEXT NOT NULL, id TEXT NOT NULL);",
            "acme",
            "fleet",
        )
        .is_ok()
    );
    // Forbidden plugin DDL on core_* and atcp_*
    assert!(
        validate_plugin_ddl(
            "ALTER TABLE public.core_organization ADD COLUMN x TEXT;",
            "acme",
            "fleet",
        )
        .is_err()
    );
    assert!(validate_plugin_ddl("DROP TABLE public.atcp_ru_vat_rates;", "acme", "fleet",).is_err());
    assert!(
        validate_plugin_ddl(
            "CREATE TABLE public.plg_acme_fleet_x (a TEXT REFERENCES public.plg_acme_fleet_y(id) ON DELETE CASCADE);",
            "acme",
            "fleet",
        )
        .is_err()
    );
}

#[test]
fn enforces_pg18_compat_text_only_json_cascade_ban_and_pii_vault_hooks()
-> Result<(), SchemaGenError> {
    assert!(validate_pg18_compat("UPDATE t FOR PORTION OF valid_time SET a = 1;", "t").is_err());
    assert!(
        validate_sqlite_text_json_only("CREATE TABLE t (x BLOB CHECK (json_valid(x, 8)));", "t")
            .is_err()
    );
    assert!(validate_sqlite_text_json_only("CREATE TABLE t (x JSONB);", "t").is_err());

    // Synced table with ON DELETE CASCADE must fail
    let bad_cascade = TableSpec {
        schema: "public",
        name: "core_bad_cascade",
        columns: vec![
            ColumnSpec::not_null("org_id", T::PrefixedUlid),
            ColumnSpec::not_null("id", T::PrefixedUlid),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: SyncClass::ClassBDocuments,
        dialect_scope: DialectScope::DualDb,
        constraints: vec![NamedConstraint::dual(
            "fk_bad_cascade",
            "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE CASCADE",
        )],
    };
    assert!(DualDbDdlCompiler::compile_pg19(&bad_cascade).is_err());
    assert!(DualDbDdlCompiler::compile_sqlite_strict(&bad_cascade).is_err());

    // #[pii] column without dek_version must fail
    let missing_dek = TableSpec {
        schema: "public",
        name: "core_bad_pii",
        columns: vec![
            ColumnSpec::not_null("org_id", T::PrefixedUlid),
            ColumnSpec::not_null("id", T::PrefixedUlid),
            ColumnSpec::not_null("secret_blob", T::DigestBlob)
                .with_pii(PiiTier::Tier2EnvelopeEncrypted, Some("pii_bidx")),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::MutableTenant {
            allow_delete: false,
        },
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: SyncClass::ClassCMasterData,
        dialect_scope: DialectScope::DualDb,
        constraints: vec![],
    };
    assert!(DualDbDdlCompiler::validate(&missing_dek).is_err());

    // Generic DeferredSealHeader compiles cleanly on both engines
    let sealed_doc = TableSpec {
        schema: "public",
        name: "core_sealed_doc",
        columns: vec![
            ColumnSpec::not_null("org_id", T::PrefixedUlid),
            ColumnSpec::not_null("id", T::PrefixedUlid),
            ColumnSpec::not_null("seal_id", T::PrefixedUlid),
        ],
        primary_key: vec!["org_id", "id"],
        mutability: MutabilityPolicy::DeferredSealHeader {
            seal_table: "core_doc_seal",
            key_columns: &["org_id", "seal_id"],
        },
        rls: RlsConfig::tenant(),
        indexes: vec![],
        sync_class: SyncClass::ClassALedgerWorm,
        dialect_scope: DialectScope::DualDb,
        constraints: vec![],
    };
    let pg = DualDbDdlCompiler::compile_pg19(&sealed_doc)?;
    let sq = DualDbDdlCompiler::compile_sqlite_strict(&sealed_doc)?;
    assert!(pg.contains("CONSTRAINT fk_core_sealed_doc_core_doc_seal_seal FOREIGN KEY (org_id, seal_id) REFERENCES public.core_doc_seal (org_id, seal_id) DEFERRABLE INITIALLY DEFERRED"));
    assert!(sq.contains("CONSTRAINT fk_core_sealed_doc_core_doc_seal_seal FOREIGN KEY (org_id, seal_id) REFERENCES core_doc_seal (org_id, seal_id) DEFERRABLE INITIALLY DEFERRED"));
    Ok(())
}

#[test]
fn verifies_sync_bitemporal_pinning_leak_free_cas_and_multicountry_parity()
-> Result<(), SchemaGenError> {
    let specs = compose_baseline_specs();
    let pg = compile_all_pg19_migration(&specs)?;
    let sq = compile_all_sqlite_migration(&specs)?;

    // 1. AxiomaSyncSchema PG server tables (FORCE RLS + InitPlan)
    for name in core::sync::PG_SYNC_TABLES {
        assert!(pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{name}")));
        if matches!(
            name,
            core::sync::SYNC_SEQUENCE_TABLE | core::sync::SYNC_ENTITY_CHANGELOG_TABLE
        ) {
            assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {name} (")));
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id', NULL, NULL, false, false, false);"
            )), "{name}");
        } else {
            assert!(
                pg.contains(&format!(
                    "ALTER TABLE public.{name} FORCE ROW LEVEL SECURITY;"
                )),
                "{name}"
            );
            assert!(pg.contains(&format!(
                "CREATE POLICY axg_tenant ON public.{name} AS RESTRICTIVE FOR ALL TO axioma_app USING (tenant_id = (SELECT axioma.current_tenant_id())) WITH CHECK (tenant_id = (SELECT axioma.current_tenant_id()))"
            )), "{name}");
            assert!(!sq.contains(&format!("CREATE TABLE IF NOT EXISTS {name} (")));
        }
    }
    assert!(pg.contains("cas_salt_enc BYTEA NOT NULL"));

    // 2. AxiomaSyncSchema SQLite3MC STRICT client tables
    for name in core::sync::SQLITE_SYNC_TABLES {
        assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {name} (")));
        assert!(!pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{name} (")));
    }
    assert!(sq.contains("chk_sync_license_hwm_singleton CHECK (id = 1)"));

    // 3. Bitemporal Pack Pinning + immutable provenance columns on journals/filings
    assert!(pg.contains("CONSTRAINT excl_reg_period_pack_pins_active_slice EXCLUDE USING gist"));
    assert!(sq.contains("trg_sqlite_reg_period_pack_pins_no_overlap BEFORE INSERT"));
    assert!(sq.contains("trg_sqlite_reg_period_pack_pins_no_overlap_upd BEFORE UPDATE"));
    for col in [
        "pinned_pack_sha256",
        "calc_wasm_sha256",
        "rule_trace_sha256",
    ] {
        assert!(pg.contains(col), "PG missing {col}");
        assert!(sq.contains(col), "SQLite missing {col}");
    }

    // 4. Leak-Free CAS (`cas_objects` FORCE RLS + HMAC-SHA256 `cas_oid` + `t/{tenant_id}/...`)
    assert!(pg.contains("ALTER TABLE public.cas_objects FORCE ROW LEVEL SECURITY;"));
    assert!(pg.contains("CONSTRAINT chk_cas_objects_storage_key_prefix CHECK (storage_key LIKE 't/' || tenant_id || '/%')"));
    assert!(sq.contains("CONSTRAINT chk_cas_objects_storage_key_prefix CHECK (storage_key LIKE 't/' || tenant_id || '/%')"));

    // 5. Multi-Country & Holding tables + #[pii] hook on `party_bank_accounts`
    for tbl in [
        "party_identifiers",
        "tax_group_memberships",
        "party_bank_accounts",
        "fin_fiscal_calendar",
        "fin_accounting_period",
        "grp_period_mapping",
        "grp_entity_cta_ledger",
    ] {
        assert!(pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{tbl}")));
        assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {tbl}")));
    }
    let bank_spec = specs
        .iter()
        .find(|s| s.name == "party_bank_accounts")
        .expect("party_bank_accounts");
    assert_eq!(bank_spec.pii_columns().count(), 1);
    assert!(pg.contains("closing_fx_rate NUMERIC(20, 10) NOT NULL"));
    assert!(sq.contains("closing_fx_rate TEXT NOT NULL COLLATE BINARY"));

    // 6. AxiomaIntegrationsSchema Dual-DB parity + Paired FORCE RLS
    for tbl in core::integrations::INTEGRATIONS_TABLES {
        assert!(pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{tbl}")));
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id',"
        )));
        assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {tbl} (")));
    }

    // 7. AxiomaEdoSchema Dual-DB parity & Paired FORCE RLS
    for tbl in core::edo::AXIOMA_EDO_TABLES {
        assert!(pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{tbl}")));
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id'"
        )));
        assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {tbl} (")));
    }
    assert!(pg.contains("chk_edo_sign_challenge_ttl_cap"));
    assert!(sq.contains("chk_edo_sign_challenge_ttl_cap"));

    // 8. AxiomaBankingSchema Dual-DB parity (OAuth lease fencing, 5-level dedup, unsigned drafts)
    for tbl in core::banking::AXIOMA_BANKING_TABLES {
        assert!(pg.contains(&format!("CREATE TABLE IF NOT EXISTS public.{tbl}")));
        assert!(pg.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id'"
        )));
        assert!(sq.contains(&format!("CREATE TABLE IF NOT EXISTS {tbl} (")));
    }
    assert!(pg.contains("refresh_lease_seq BIGINT NOT NULL"));
    assert!(pg.contains("WHERE (external_entry_id IS NOT NULL AND NOT provider_tx_id_mutable)"));
    assert!(pg.contains("CHECK (state IN ('DRAFT','BEC_HOLD','VALIDATED','UPLOADED_DRAFT'))"));
    assert!(sq.contains("CHECK (state IN ('DRAFT','BEC_HOLD','VALIDATED','UPLOADED_DRAFT'))"));
    Ok(())
}
