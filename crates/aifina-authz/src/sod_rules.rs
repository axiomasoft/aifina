//! Seeded `SOD-01..SOD-10` rule catalog, `SodGovernanceMode`, `resolve_effective_principal`,
//! and transactional `SodAuditSink` (`Access 02 §1`).

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Organization SoD governance mode (`org_setting['authz.governance_mode']`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SodGovernanceMode {
    /// Advisory mode for 1-person companies / micro-IP (`advisory_bypass` + `sys_audit_record`).
    SoloFasttrack,
    /// Strict matrix (`>= 2` roles / SMB / holding / enterprise).
    ControlledMatrix,
}

/// Scope of a seeded `authz_sod_rule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SodScope {
    /// Checked both at static role grant (`409`) and transaction time (`SOD-05`).
    RoleAssignmentAndTransaction,
    /// Checked over resource lifecycle steps (`SOD-01..04, 06, 07, 09, 10`).
    ResourceLifecycle,
    /// Batch signing execution (`SOD-08`).
    BatchExecution,
}

/// Normative specification of one of the 10 `SOD-01..SOD-10` rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SodRuleSpec {
    /// Canonical code (`SOD-01`..`SOD-10`).
    pub code: &'static str,
    /// Initiating / side-A ability keys.
    pub ability_a: &'static [&'static str],
    /// Conflicting approving / executing / side-B ability keys.
    pub ability_b: &'static [&'static str],
    /// Evaluation scope.
    pub scope: SodScope,
    /// Whether this rule is non-disableable even in `SOLO_FASTTRACK` (`SOD-08`).
    pub non_disableable: bool,
    /// Rationale for audit & `DecisionTrace`.
    pub rationale: &'static str,
}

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

/// Computes canonical real-human `principal_id = coalesce(on_behalf_of, initiator_user_id, actor_id)`
/// (`Access 02 §1.1`, preventing SoD laundering via AI or delegated worker).
#[must_use]
pub fn resolve_effective_principal<'a>(
    on_behalf_of: Option<&'a str>,
    initiator_user_id: Option<&'a str>,
    actor_id: &'a str,
) -> &'a str {
    on_behalf_of
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| initiator_user_id.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or(actor_id)
}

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

/// Audit record emitted synchronously inside the same transaction for advisory bypass or Break-Glass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SodAuditRecord {
    /// Action (`"authz.sod.advisory_bypass"` or `"authz.sod.owner_break_glass"`).
    pub action: String,
    /// Severity (`"advisory"` or `"critical"`).
    pub severity: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// Real human `principal_id`.
    pub principal_id: String,
    /// Triggered SoD rule (`SOD-01..SOD-10`).
    pub rule_code: String,
    /// Resource ID.
    pub object_id: String,
    /// Justification / alert detail.
    pub reason: String,
}

/// Transactional audit sink; returning `Err` MUST roll back the parent mutation!
pub trait SodAuditSink {
    /// Persists an audit record inside the active mutation transaction.
    fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails>;
}

/// In-memory transactional audit log for tests & local engine validation.
#[derive(Debug, Default, Clone)]
pub struct InMemorySodAuditSink {
    /// Recorded entries.
    pub entries: Vec<SodAuditRecord>,
    /// Failure injection toggle to verify atomic rollback when audit fails.
    pub inject_failure: bool,
}

impl SodAuditSink for InMemorySodAuditSink {
    fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<(), ProblemDetails> {
        if self.inject_failure {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "injected sys_audit_record write failure",
            ));
        }
        self.entries.push(entry);
        Ok(())
    }
}
