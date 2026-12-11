//! Authoritative organization-level settlement account-role configuration (`ledger.coa.manage`).
//!
//! Ensures transactional callers (`ledger.entry.post`) never control account-role mappings:
//! bindings are validated against live CoA account versions (`AccountClass`, `AccountKind`,
//! `ReportingRole`, `SubkontoSchema`) and persisted in `fin_settlement_account_role`.

use std::collections::BTreeSet;

use aifina_core::{ProblemDetails, domain::temporal::TemporalSlice};

use crate::application::settlement_allocation_engine::SettlementAllocationEngine;
use crate::application::settlement_commands::{
    ConfigureSettlementAccountsCommand, SettlementAccountsReceipt,
};
use crate::domain::coa::{AccountClass, AccountKind, AccountVersion, BookScope, ReportingRole};
use crate::domain::dimensions::{DimCode, HotSlotCode};
use crate::domain::settlement::{SettlementAccountMap, invalid_settlement};
use crate::ports::settlement::{AdvanceVatCoordinatorPort, SettlementRepository};

struct RolePolicy {
    role: &'static str,
    book: BookScope,
    allowed_kinds: &'static [AccountKind],
    expected_reporting_role: Option<ReportingRole>,
    require_party_contract: bool,
}

const ROLE_POLICIES: [RolePolicy; 19] = [
    RolePolicy {
        role: "STATUTORY_CASH",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: None,
        require_party_contract: false,
    },
    RolePolicy {
        role: "STATUTORY_AR",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::ReceivableAsset),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_AR_ADVANCE",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PayableLiability),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_AP",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PayableLiability),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_AP_ADVANCE",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::ReceivableAsset),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_VAT_PAYABLE",
        book: BookScope::Rsbu,
        allowed_kinds: &[
            AccountKind::Active,
            AccountKind::Passive,
            AccountKind::ActivePassive,
        ],
        expected_reporting_role: None,
        require_party_contract: false,
    },
    RolePolicy {
        role: "STATUTORY_AR_ADVANCE_VAT",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::PayableVatContra),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_AP_ADVANCE_VAT",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::ReceivableVatContra),
        require_party_contract: true,
    },
    RolePolicy {
        role: "STATUTORY_REVENUE",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PreTaxProfit),
        require_party_contract: false,
    },
    RolePolicy {
        role: "STATUTORY_EXPENSE",
        book: BookScope::Rsbu,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::PreTaxProfit),
        require_party_contract: false,
    },
    RolePolicy {
        role: "MGMT_CASH",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: None,
        require_party_contract: false,
    },
    RolePolicy {
        role: "MGMT_AR",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::ReceivableAsset),
        require_party_contract: true,
    },
    RolePolicy {
        role: "MGMT_ADV_IN",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PayableLiability),
        require_party_contract: true,
    },
    RolePolicy {
        role: "MGMT_AP",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PayableLiability),
        require_party_contract: true,
    },
    RolePolicy {
        role: "MGMT_ADV_OUT",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::ReceivableAsset),
        require_party_contract: true,
    },
    RolePolicy {
        role: "MGMT_VAT_PAY",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Passive, AccountKind::ActivePassive],
        expected_reporting_role: None,
        require_party_contract: false,
    },
    RolePolicy {
        role: "MGMT_VAT_REC",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Active, AccountKind::ActivePassive],
        expected_reporting_role: None,
        require_party_contract: false,
    },
    RolePolicy {
        role: "MGMT_REVENUE",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Passive],
        expected_reporting_role: Some(ReportingRole::PreTaxProfit),
        require_party_contract: false,
    },
    RolePolicy {
        role: "MGMT_EXPENSE",
        book: BookScope::Mgmt,
        allowed_kinds: &[AccountKind::Active],
        expected_reporting_role: Some(ReportingRole::PreTaxProfit),
        require_party_contract: false,
    },
];

fn validate_version_for_policy(
    policy: &RolePolicy,
    av: &AccountVersion,
) -> Result<(), ProblemDetails> {
    if !av.is_postable || av.account_class != AccountClass::Balance {
        return Err(invalid_settlement(
            "aifina.ledger.account_role_mismatch",
            format!(
                "role `{}` requires a postable balance-sheet account, got `{}`",
                policy.role, av.code
            ),
        ));
    }
    if !policy.allowed_kinds.contains(&av.account_kind) {
        return Err(invalid_settlement(
            "aifina.ledger.account_role_mismatch",
            format!(
                "role `{}` incompatible with account `{}` kind `{}`",
                policy.role,
                av.code,
                av.account_kind.as_str()
            ),
        ));
    }
    if let Some(expected_rr) = policy.expected_reporting_role
        && av.reporting_role != expected_rr
    {
        return Err(invalid_settlement(
            "aifina.ledger.account_role_mismatch",
            format!(
                "role `{}` requires reporting_role `{}`, account `{}` has `{}`",
                policy.role,
                expected_rr.as_str(),
                av.code,
                av.reporting_role.as_str()
            ),
        ));
    }
    if policy.require_party_contract {
        let has_party = av
            .subkonto_schema
            .required_dims
            .contains(&DimCode::Hot(HotSlotCode::Party));
        let has_contract = av
            .subkonto_schema
            .required_dims
            .contains(&DimCode::Hot(HotSlotCode::Contract));
        if !has_party || !has_contract {
            return Err(invalid_settlement(
                "aifina.ledger.account_role_mismatch",
                format!(
                    "role `{}` requires PARTY and CONTRACT subkonto on account `{}`",
                    policy.role, av.code
                ),
            ));
        }
    }
    Ok(())
}

impl<R: SettlementRepository, V: AdvanceVatCoordinatorPort> SettlementAllocationEngine<'_, R, V> {
    /// Validates and persists the organization's authoritative settlement account-role bindings.
    pub async fn configure_accounts(
        &mut self,
        cmd: ConfigureSettlementAccountsCommand,
        now_ms: i64,
    ) -> Result<SettlementAccountsReceipt, ProblemDetails> {
        let bindings = cmd.accounts.as_role_bindings();
        let mut seen_rsbu = BTreeSet::new();
        let mut seen_mgmt = BTreeSet::new();
        let ctx = self.repo.tenant_ctx().clone();
        let slice = TemporalSlice {
            valid_on: cmd.effective_on,
            known_at_ms: now_ms,
        };

        for ((role, book, code), policy) in bindings.iter().zip(&ROLE_POLICIES) {
            if *role != policy.role || *book != policy.book {
                return Err(invalid_settlement(
                    "aifina.ledger.account_role_mismatch",
                    "settlement account policy table misalignment",
                ));
            }
            let inserted = match *book {
                BookScope::Rsbu => seen_rsbu.insert(*code),
                BookScope::Mgmt => seen_mgmt.insert(*code),
                _ => false,
            };
            if !inserted {
                return Err(invalid_settlement(
                    "aifina.ledger.duplicate_account_role",
                    format!(
                        "account `{code}` in book `{book}` cannot be bound to multiple settlement roles"
                    ),
                ));
            }
            let av = self
                .repo
                .resolve_account_by_code(&ctx, *book, code, slice)
                .await?
                .ok_or_else(|| {
                    invalid_settlement(
                        "aifina.ledger.account_version_missing",
                        format!("unknown account code `{code}` in book `{book}` for role `{role}`"),
                    )
                })?;
            validate_version_for_policy(policy, &av)?;
        }

        self.repo
            .save_settlement_account_map(&cmd.accounts, now_ms)
            .await?;
        Ok(SettlementAccountsReceipt {
            configured_roles: bindings.len(),
            updated_at_ms: now_ms,
        })
    }

    /// Loads the organization's authoritative settlement account-role map, failing closed if absent.
    pub(super) async fn require_account_map(
        &mut self,
    ) -> Result<SettlementAccountMap, ProblemDetails> {
        self.repo.load_settlement_account_map().await?.ok_or_else(|| {
            invalid_settlement(
                "aifina.ledger.settlement_accounts_not_configured",
                "ERR_SETTLEMENT_ACCOUNTS_NOT_CONFIGURED: configure settlement account roles via ledger.coa.manage before posting",
            )
        })
    }
}
