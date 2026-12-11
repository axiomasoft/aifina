//! `AxiomaBankingSchema`: Universal product- and jurisdiction-agnostic banking baseline tables
//! (`bank_connection`, `bank_statement_entry`, `bank_payment_draft`, `bank_acquiring_match`).

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig,
    SchemaNamespace, SyncClass, TableSpec, ix, opt, req, uq, uqw,
};
use crate::schemas::SchemaModule;

/// Table names contributed by [`AxiomaBankingSchema`] in foreign-key installation order.
pub const AXIOMA_BANKING_TABLES: [&str; 4] = [
    "bank_connection",
    "bank_statement_entry",
    "bank_payment_draft",
    "bank_acquiring_match",
];

/// Composable [`SchemaModule`] for Universal Banking Core (`axioma-banking`).
pub struct AxiomaBankingSchema;

impl SchemaModule for AxiomaBankingSchema {
    fn module_id(&self) -> &'static str {
        "core.axioma_banking"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut_no_del = MutabilityPolicy::MutableTenant {
            allow_delete: false,
        };
        let currency_col = || {
            req("currency_code", T::CanonicalText)
                .with_check("length(currency_code) = 3 AND upper(currency_code) = currency_code")
        };

        vec![
            // 1. Shared per-OrgId bank connection with single-writer OAuth refresh lease fencing
            TableSpec {
                schema: "public",
                name: "bank_connection",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("provider_code", T::CanonicalText),
                    req("vault_secret_ref", T::CanonicalText),
                    req("token_generation", T::UnixEpochMsI64)
                        .with_default("0", "0")
                        .with_check("token_generation >= 0"),
                    req("token_expires_at_ms", T::UnixEpochMsI64)
                        .with_default("0", "0")
                        .with_check("token_expires_at_ms >= 0"),
                    req("refresh_lease_active", T::BoolFlag).with_default("FALSE", "0"),
                    req("refresh_lease_seq", T::UnixEpochMsI64)
                        .with_default("0", "0")
                        .with_check("refresh_lease_seq >= 0"),
                    opt("refresh_lease_holder", T::CanonicalText),
                    opt("refresh_lease_expires_at_ms", T::UnixEpochMsI64),
                    req("created_at_ms", T::UnixEpochMsI64),
                    req("updated_at_ms", T::UnixEpochMsI64),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![ix(
                    "idx_bank_connection_provider",
                    vec!["org_id", "provider_code"],
                )],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_bank_connection_provider_nonempty",
                        "CHECK (length(trim(provider_code)) > 0)",
                    ),
                    NamedConstraint::dual(
                        "chk_bank_connection_secret_nonempty",
                        "CHECK (length(trim(vault_secret_ref)) > 0)",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_connection_org",
                        "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // 2. Normalized bank statement entries with 5-level dedup keys + mutable hold guard
            TableSpec {
                schema: "public",
                name: "bank_statement_entry",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("connection_id", T::PrefixedUlid),
                    req("account_id", T::PrefixedUlid),
                    req("account_scheme", T::CanonicalText),
                    req("account_ref", T::CanonicalText),
                    req("booking_date", T::BusinessDate),
                    req("amount_minor", T::MoneyMinorI64)
                        .with_check("amount_minor BETWEEN 0 AND 999999999999999"),
                    currency_col(),
                    req("is_credit", T::BoolFlag),
                    opt("external_entry_id", T::CanonicalText),
                    req("provider_tx_id_mutable", T::BoolFlag).with_default("FALSE", "0"),
                    opt("rail_code", T::CanonicalText),
                    opt("rail_reference", T::CanonicalText),
                    opt("rrn", T::CanonicalText),
                    req("econ_fp_sha256", T::CanonicalText)
                        .with_check("length(econ_fp_sha256) = 64"),
                    req("occurrence_seq", T::UnixEpochMsI64).with_check("occurrence_seq >= 0"),
                    req("dedup_slot_key", T::CanonicalText),
                    req("status", T::CanonicalText)
                        .with_check("status IN ('PENDING_HOLD','POSTED_SETTLED','EXPIRED_HOLD')"),
                    opt("journal_entry_id", T::PrefixedUlid),
                    req("counterparty_name", T::CanonicalText),
                    opt("counterparty_tax_id", T::CanonicalText),
                    opt("counterparty_account_jcs", T::SignedJcsText),
                    req("purpose", T::CanonicalText),
                    req("purpose_taint_source", T::CanonicalText)
                        .with_default("'BANK_MEMO'", "'BANK_MEMO'")
                        .with_check("purpose_taint_source = 'BANK_MEMO'"),
                    opt("country_ext_jcs", T::SignedJcsText),
                    req("updated_at_ms", T::UnixEpochMsI64),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![
                    uqw(
                        "uq_bank_stmt_entry_provider",
                        vec!["org_id", "account_id", "external_entry_id"],
                        "external_entry_id IS NOT NULL AND NOT provider_tx_id_mutable",
                    ),
                    uqw(
                        "uq_bank_stmt_entry_rail",
                        vec!["org_id", "account_id", "rail_reference"],
                        "rail_reference IS NOT NULL",
                    ),
                    uq(
                        "uq_bank_stmt_entry_slot",
                        vec!["org_id", "account_id", "dedup_slot_key"],
                    ),
                ],
                sync_class: SyncClass::ClassBDocuments,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_bank_stmt_entry_scheme",
                        "CHECK (account_scheme IN ('RU_BIK_ACC','IBAN_ISO13616','SWIFT_CORR'))",
                    ),
                    NamedConstraint::dual(
                        "chk_bank_stmt_entry_settled_journal",
                        "CHECK (status = 'POSTED_SETTLED' OR journal_entry_id IS NULL)",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_stmt_entry_org",
                        "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_stmt_entry_conn",
                        "FOREIGN KEY (org_id, connection_id) REFERENCES bank_connection (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // 3. Strictly unsigned bank payment drafts with BEC quarantine reason (0 auto-debit)
            TableSpec {
                schema: "public",
                name: "bank_payment_draft",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("connection_id", T::PrefixedUlid),
                    req("payee_party_id", T::PrefixedUlid),
                    req("payer_scheme", T::CanonicalText),
                    req("payer_account", T::CanonicalText),
                    req("payee_scheme", T::CanonicalText),
                    req("payee_account", T::CanonicalText),
                    opt("payee_routing_code", T::CanonicalText),
                    req("amount_minor", T::MoneyMinorI64)
                        .with_check("amount_minor BETWEEN 1 AND 999999999999999"),
                    currency_col(),
                    req("state", T::CanonicalText),
                    opt("bec_hold_reason", T::CanonicalText),
                    req("draft_jcs", T::SignedJcsText),
                    opt("bank_draft_id", T::CanonicalText),
                    opt("bank_signoff_url", T::CanonicalText),
                    opt("bank_status", T::CanonicalText),
                    req("created_at_ms", T::UnixEpochMsI64),
                    req("updated_at_ms", T::UnixEpochMsI64),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![ix(
                    "idx_bank_payment_draft_state",
                    vec!["org_id", "state", "created_at_ms"],
                )],
                sync_class: SyncClass::ClassBDocuments,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_bank_payment_draft_schemes",
                        "CHECK (payer_scheme IN ('RU_BIK_ACC','IBAN_ISO13616','SWIFT_CORR') AND payee_scheme IN ('RU_BIK_ACC','IBAN_ISO13616','SWIFT_CORR'))",
                    ),
                    NamedConstraint::dual(
                        "chk_bank_payment_draft_unsigned_only",
                        "CHECK (state IN ('DRAFT','BEC_HOLD','VALIDATED','UPLOADED_DRAFT'))",
                    ),
                    NamedConstraint::dual(
                        "chk_bank_payment_draft_bank_status",
                        "CHECK (bank_status IS NULL OR bank_status IN ('for-sign','CREATED','INITIATED'))",
                    ),
                    NamedConstraint::dual(
                        "chk_bank_payment_draft_bec_reason",
                        "CHECK (state <> 'BEC_HOLD' OR (bec_hold_reason IS NOT NULL AND length(trim(bec_hold_reason)) > 0))",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_payment_draft_org",
                        "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_payment_draft_conn",
                        "FOREIGN KEY (org_id, connection_id) REFERENCES bank_connection (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // 4. Acquiring settlement reconciliation matches linked to deduplicated bank credits
            TableSpec {
                schema: "public",
                name: "bank_acquiring_match",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("account_id", T::PrefixedUlid),
                    req("statement_entry_id", T::PrefixedUlid),
                    req("settlement_date", T::BusinessDate),
                    currency_col(),
                    req("gross_minor", T::MoneyMinorI64)
                        .with_check("gross_minor BETWEEN 1 AND 999999999999999"),
                    req("net_minor", T::MoneyMinorI64)
                        .with_check("net_minor BETWEEN 0 AND 999999999999999"),
                    req("fee_minor", T::MoneyMinorI64)
                        .with_check("fee_minor BETWEEN 0 AND 999999999999999"),
                    req("status", T::CanonicalText).with_check(
                        "status IN ('RECONCILED','SUBSET_SUM_PROVISIONAL','DISCREPANCY_HOLD')",
                    ),
                    req("matched_links_jcs", T::SignedJcsText),
                    req("created_at_ms", T::UnixEpochMsI64),
                    req("updated_at_ms", T::UnixEpochMsI64),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![
                    uq(
                        "uq_bank_acquiring_match_stmt",
                        vec!["org_id", "statement_entry_id"],
                    ),
                    ix(
                        "idx_bank_acquiring_match_date",
                        vec!["org_id", "account_id", "settlement_date"],
                    ),
                ],
                sync_class: SyncClass::ClassBDocuments,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "fk_bank_acquiring_match_org",
                        "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                    ),
                    NamedConstraint::dual(
                        "fk_bank_acquiring_match_stmt",
                        "FOREIGN KEY (org_id, statement_entry_id) REFERENCES bank_statement_entry (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
        ]
    }
}
