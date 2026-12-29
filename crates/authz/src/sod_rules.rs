//! Seeded `SOD-01..SOD-10` rule catalog, re-exporting [`SodGovernanceMode`], [`SodScope`],
//! and [`SodRuleSpec`] from [`erp_sdk_authz::spi`].

use aifina_core::OrgId;
use serde::{Deserialize, Serialize};

pub use erp_sdk_authz::spi::{SodGovernanceMode, SodRuleSpec, SodScope};

/// Complete seeded catalog of all 10 normative `SOD-01..SOD-10` rules (`Access 02 §1.2`).
pub const SOD_RULES: &[SodRuleSpec] = &[
    SodRuleSpec {
        code: "SOD-01",
        ability_a: &["org.party.upsert", "org.party.bank_account.upsert"],
        ability_b: &["treasury.payment_request.approve", "bank.payment.sign_send"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "BEC guard: bank account creator cannot approve/sign first payment on that account",
    },
    SodRuleSpec {
        code: "SOD-02",
        ability_a: &["treasury.payment_request.create", "bank.draft.create"],
        ability_b: &["treasury.payment_request.approve", "bank.payment.sign_send"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "Treasury four-eyes: payment initiator cannot approve or sign-send the same request",
    },
    SodRuleSpec {
        code: "SOD-03",
        ability_a: &["payroll.run.calculate", "payroll.run.post"],
        ability_b: &["bank.draft.push_signed", "bank.payment.sign_send"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "Payroll separation: calculator/poster cannot sign or push payroll bank registry",
    },
    SodRuleSpec {
        code: "SOD-04",
        ability_a: &["ledger.entry.reverse"],
        ability_b: &["ledger.period.soft_close"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "Closed-period integrity: red-storno initiator cannot self-reopen SOFT_CLOSED period",
    },
    SodRuleSpec {
        code: "SOD-05",
        ability_a: &[
            "authz.role.grant",
            "authz.role.clone_edit",
            "plugin.org.enable",
        ],
        ability_b: &[
            "ledger.entry.post",
            "bank.payment.sign_send",
            "bank.draft.push_signed",
        ],
        scope: SodScope::RoleAssignmentAndTransaction,
        non_disableable: false,
        rationale: "Admin separation: role/plugin administrator cannot post accounting entries or sign payments",
    },
    SodRuleSpec {
        code: "SOD-06",
        ability_a: &["doc.primary.post_incoming", "inventory.movement.post"],
        ability_b: &["treasury.payment_request.approve"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "3-Way Match: goods receiver above three_way_match_limit cannot approve supplier payment",
    },
    SodRuleSpec {
        code: "SOD-07",
        ability_a: &["inventory.stocktake.record"],
        ability_b: &["inventory.stocktake.approve_writeoff"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "Stocktake control: physical counter cannot approve account 94 shortage writeoff",
    },
    SodRuleSpec {
        code: "SOD-08",
        ability_a: &["bank.payment.sign_send", "tax.declaration.sign_submit"],
        ability_b: &["sod.tax_hygiene.no_batch_cross_inn_sign"],
        scope: SodScope::BatchExecution,
        non_disableable: true,
        rationale: "Art. 86 NK RF tax hygiene: batch signing across multiple legal entity INNs prohibited",
    },
    SodRuleSpec {
        code: "SOD-09",
        ability_a: &["studio.package.edit_sandbox"],
        ability_b: &["studio.package.publish_prod"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "Studio SDLC separation: sandbox author cannot unilaterally publish revision to production",
    },
    SodRuleSpec {
        code: "SOD-10",
        ability_a: &["pii.retention.lift_litigation_hold"],
        ability_b: &["pii.subject.shred"],
        scope: SodScope::ResourceLifecycle,
        non_disableable: false,
        rationale: "PII retention guard: litigation-hold lifter cannot unilaterally shred DEK; statutory deadlines always binding",
    },
];

pub use erp_sdk_authz::sod_engine::{
    InMemorySodAuditSink, SodAuditRecord, SodAuditSink, resolve_effective_principal,
};

/// Target item in a batch signing request checked by `SOD-08`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSignItem {
    /// Target legal entity INN (`10` or `12` digits).
    pub inn: String,
    /// Optional organization ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org_id: Option<OrgId>,
}
