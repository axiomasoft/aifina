//! Multi-Country & Multi-Currency Holding schema seams:
//! `party_identifiers`, `tax_group_memberships`, `party_bank_accounts`,
//! `fin_fiscal_calendar`, and `fin_accounting_period`.

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, PiiTier,
    RlsConfig, SchemaNamespace, SyncClass, TableSpec, ix, opt, req, uqw,
};
use crate::schemas::SchemaModule;

/// Multi-Country & Holding Core schema module.
pub struct MultiCountrySchema;

impl SchemaModule for MultiCountrySchema {
    fn module_id(&self) -> &'static str {
        "core.multi_country"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut_no_del = MutabilityPolicy::MutableTenant {
            allow_delete: false,
        };
        vec![
            // Polymorphic party identifiers supporting shared group TRNs (`is_group_shared`)
            TableSpec {
                schema: "public",
                name: "party_identifiers",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("party_id", T::PrefixedUlid),
                    req("scheme", T::CanonicalText),
                    req("value", T::CanonicalText),
                    req("is_group_shared", T::BoolFlag).with_default("FALSE", "0"),
                    req("valid_from", T::BusinessDate),
                    opt("valid_to", T::BusinessDate),
                    req("recorded_at", T::UnixEpochMsI64),
                    opt("superseded_by_id", T::PrefixedUlid),
                    opt("superseded_at", T::UnixEpochMsI64),
                    ColumnSpec::search_norm(),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: MutabilityPolicy::TemporalSupersedeOnly {
                    scope_key_col: "party_id, scheme",
                    valid_from_col: "valid_from",
                    valid_to_col: "valid_to",
                },
                rls: RlsConfig::tenant(),
                indexes: vec![
                    ix(
                        "idx_party_identifiers_scheme_val",
                        vec!["org_id", "scheme", "value"],
                    ),
                    uqw(
                        "uq_party_identifiers_unshared_active",
                        vec!["org_id", "scheme", "value"],
                        "is_group_shared = FALSE AND superseded_by_id IS NULL",
                    ),
                ],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_party_identifiers_nonempty",
                        "CHECK (length(trim(scheme)) > 0 AND length(trim(value)) > 0)",
                    ),
                    NamedConstraint::dual(
                        "fk_party_identifiers_party",
                        "FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // Temporal VAT / corporate tax group memberships (multiple LEs sharing 1 TRN)
            TableSpec {
                schema: "public",
                name: "tax_group_memberships",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("jurisdiction_code", T::CanonicalText)
                        .with_check("length(jurisdiction_code) = 2"),
                    req("tax_group_trn", T::CanonicalText),
                    req("member_party_id", T::PrefixedUlid),
                    req("member_role", T::CanonicalText),
                    req("valid_from", T::BusinessDate),
                    opt("valid_to", T::BusinessDate),
                    req("recorded_at", T::UnixEpochMsI64),
                    opt("superseded_by_id", T::PrefixedUlid),
                    opt("superseded_at", T::UnixEpochMsI64),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: MutabilityPolicy::TemporalSupersedeOnly {
                    scope_key_col: "jurisdiction_code, member_party_id",
                    valid_from_col: "valid_from",
                    valid_to_col: "valid_to",
                },
                rls: RlsConfig::tenant(),
                indexes: vec![ix(
                    "idx_tax_group_memberships_trn",
                    vec!["org_id", "jurisdiction_code", "tax_group_trn"],
                )],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_tax_group_memberships_role",
                        "CHECK (member_role IN ('REPRESENTATIVE','MEMBER'))",
                    ),
                    NamedConstraint::dual(
                        "fk_tax_group_memberships_party",
                        "FOREIGN KEY (org_id, member_party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // Polymorphic bank account details (`RU_BIK_ACC`, `IBAN_ISO13616`, `SWIFT_CORR`)
            // + 3-Tier HR PII Vault hook for individual account holder encryption
            TableSpec {
                schema: "public",
                name: "party_bank_accounts",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("party_id", T::PrefixedUlid),
                    req("scheme", T::CanonicalText),
                    req("account_number_or_iban", T::CanonicalText),
                    opt("bank_routing_code", T::CanonicalText),
                    opt("correspondent_account", T::CanonicalText),
                    req("currency_code", T::CanonicalText).with_check("length(currency_code) = 3"),
                    req("is_primary", T::BoolFlag).with_default("FALSE", "0"),
                    opt("holder_pii_ciphertext", T::DigestBlob)
                        .with_pii(PiiTier::Tier2EnvelopeEncrypted, Some("pii_bidx")),
                    ColumnSpec::dek_version(),
                    ColumnSpec::pii_bidx("pii_bidx"),
                    ColumnSpec::search_norm(),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![ix(
                    "idx_party_bank_accounts_party",
                    vec!["org_id", "party_id", "scheme"],
                )],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_party_bank_accounts_scheme",
                        "CHECK (scheme IN ('RU_BIK_ACC','IBAN_ISO13616','SWIFT_CORR'))",
                    ),
                    NamedConstraint::dual(
                        "fk_party_bank_accounts_party",
                        "FOREIGN KEY (org_id, party_id) REFERENCES party_party (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
            // Non-hardcoded Fiscal Calendar per org (`entity_timezone`, arbitrary FY start)
            TableSpec {
                schema: "public",
                name: "fin_fiscal_calendar",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("code", T::CanonicalText),
                    req("entity_timezone", T::CanonicalText).with_default("'UTC'", "'UTC'"),
                    req("fy_start_month", T::UnixEpochMsI64)
                        .with_check("fy_start_month BETWEEN 1 AND 12"),
                    req("fy_start_day", T::UnixEpochMsI64)
                        .with_check("fy_start_day BETWEEN 1 AND 31"),
                    req("is_default", T::BoolFlag).with_default("FALSE", "0"),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![ix("idx_fin_fiscal_calendar_code", vec!["org_id", "code"])],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![NamedConstraint::dual(
                    "fk_fin_fiscal_calendar_org",
                    "FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
                )],
            },
            // Flexible AccountingPeriod (supports 6-18 month first CT period, adjustment periods)
            TableSpec {
                schema: "public",
                name: "fin_accounting_period",
                columns: vec![
                    req("id", T::PrefixedUlid),
                    req("org_id", T::PrefixedUlid),
                    req("calendar_id", T::PrefixedUlid),
                    req("period_label", T::CanonicalText),
                    req("start_date", T::BusinessDate),
                    req("end_date", T::BusinessDate),
                    req("period_kind", T::CanonicalText),
                    req("is_closed", T::BoolFlag).with_default("FALSE", "0"),
                    ColumnSpec::soft_delete_tombstone(),
                    ColumnSpec::unknown_fields(),
                ],
                primary_key: vec!["org_id", "id"],
                mutability: mut_no_del,
                rls: RlsConfig::tenant(),
                indexes: vec![ix(
                    "idx_fin_accounting_period_cal_dates",
                    vec!["org_id", "calendar_id", "start_date", "end_date"],
                )],
                sync_class: SyncClass::ClassCMasterData,
                dialect_scope: DialectScope::DualDb,
                constraints: vec![
                    NamedConstraint::dual(
                        "chk_fin_accounting_period_dates",
                        "CHECK (end_date >= start_date)",
                    ),
                    NamedConstraint::dual(
                        "chk_fin_accounting_period_kind",
                        "CHECK (period_kind IN ('REGULAR','OPENING','ADJUSTMENT','CLOSING','SHORT_OR_LONG_FIRST'))",
                    ),
                    NamedConstraint::dual(
                        "fk_fin_accounting_period_calendar",
                        "FOREIGN KEY (org_id, calendar_id) REFERENCES fin_fiscal_calendar (org_id, id) ON DELETE RESTRICT",
                    ),
                ],
            },
        ]
    }
}
