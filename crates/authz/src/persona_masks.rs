//! Bitmasks and shell layout specs for the 8 canonical business personas and 2 access-admin
//! roles (`Access 01 §4`).

use aifina_core::OrgId;
use serde::{Deserialize, Serialize};

use crate::ability_catalog::{ABILITY_CATALOG, AbilityBitMask, WriteTier};
use crate::pdp::{AbacContext, DecisionEffect, Pdp, SubjectSnapshot};
use crate::persona_registry::{PersonaId, PersonaSpec, UiDensity};

fn mask_for_owner() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "org.profile.update",
        "org.direction.manage",
        "org.article.manage",
        "org.party.read",
        "authz.role.read",
        "authz.persona.switch",
        "authz.approval.decide",
        "authz.role.clone_edit",
        "authz.role.grant",
        "lic.envelope.read",
        "ledger.period.soft_close",
        "ledger.period.decide_date",
        "ledger.period.hard_seal",
        "ledger.holding.consolidate",
        "edo.envelope.read",
        "edo.document.sign_ukep",
        "bank.statement.read",
        "bank.draft.push_signed",
        "bank.payment.sign_send",
        "treasury.calendar.read",
        "treasury.payment_request.approve",
        "treasury.bdds_limit.manage",
        "tax.register.read",
        "payroll.summary.read",
        "payroll.sensitive.read",
        "report.statutory.read",
        "report.mgmt.read",
        "report.export.download",
        "partner.engagement.handover",
        "ai.copilot.query",
        "ai.proposal.review",
        "ai.autonomy.grant",
    ])
}

fn mask_for_cfo() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "org.direction.manage",
        "org.article.manage",
        "org.party.read",
        "authz.role.read",
        "authz.persona.switch",
        "authz.approval.decide",
        "ledger.coa.read",
        "ledger.entry.read",
        "ledger.period.soft_close",
        "ledger.period.decide_date",
        "ledger.holding.consolidate",
        "doc.primary.read",
        "bank.statement.read",
        "treasury.calendar.read",
        "treasury.payment_request.create",
        "treasury.payment_request.approve",
        "treasury.bdds_limit.manage",
        "tax.register.read",
        "payroll.summary.read",
        "payroll.sensitive.read",
        "report.statutory.read",
        "report.mgmt.read",
        "report.export.download",
        "ai.copilot.query",
        "ai.proposal.review",
    ])
}

fn mask_for_chief_accountant() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "org.profile.update",
        "org.direction.manage",
        "org.article.manage",
        "org.party.read",
        "org.party.upsert",
        "org.party.bank_account.upsert",
        "org.migration.execute",
        "authz.role.read",
        "authz.persona.switch",
        "authz.approval.decide",
        "pii.subject.read",
        "pii.statutory_archive.read",
        "lic.envelope.read",
        "ledger.coa.read",
        "ledger.coa.manage",
        "ledger.entry.read",
        "ledger.draft.stage",
        "ledger.entry.post",
        "ledger.entry.reverse",
        "ledger.month_close.run",
        "ledger.period.decide_date",
        "ledger.period.hard_seal",
        "ledger.holding.consolidate",
        "doc.primary.read",
        "doc.primary.draft",
        "doc.primary.post",
        "doc.primary.post_outgoing",
        "doc.primary.post_incoming",
        "doc.archive.export_93nk",
        "edo.envelope.read",
        "edo.envelope.stage_reply",
        "edo.mchd.manage",
        "edo.document.sign_ukep",
        "bank.statement.read",
        "bank.statement.import_match",
        "bank.statement.post",
        "bank.draft.create",
        "bank.draft.push_unsigned",
        "treasury.calendar.read",
        "treasury.payment_request.create",
        "tax.register.read",
        "tax.calculation.run",
        "tax.ens_notification.prepare",
        "tax.declaration.sign_submit",
        "assets.card.read",
        "assets.lifecycle.post",
        "inventory.stock.read",
        "inventory.movement.post",
        "inventory.stocktake.approve_writeoff",
        "sellers.report.read",
        "sellers.report.ingest_stage",
        "sellers.report.post",
        "payroll.summary.read",
        "payroll.sensitive.read",
        "report.statutory.read",
        "report.mgmt.read",
        "report.export.download",
        "ai.copilot.query",
        "ai.proposal.review",
        "ai.autonomy.grant",
        "seams.finbridge.read",
        "seams.finbridge.manage",
    ])
}

fn mask_for_primary_accountant() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "org.party.read",
        "org.party.upsert",
        "authz.persona.switch",
        "ledger.coa.read",
        "ledger.entry.read",
        "ledger.draft.stage",
        "ledger.entry.post",
        "doc.primary.read",
        "doc.primary.draft",
        "doc.primary.post",
        "doc.primary.post_outgoing",
        "doc.primary.post_incoming",
        "edo.envelope.read",
        "edo.envelope.stage_reply",
        "bank.statement.read",
        "bank.statement.import_match",
        "bank.statement.post",
        "treasury.calendar.read",
        "treasury.payment_request.create",
        "assets.card.read",
        "inventory.stock.read",
        "sellers.report.read",
        "sellers.report.ingest_stage",
        "payroll.summary.read",
        "report.statutory.read",
        "report.export.download",
        "ai.copilot.query",
    ])
}

fn mask_for_bank_treasury_operator() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "org.party.read",
        "authz.persona.switch",
        "bank.statement.read",
        "bank.statement.import_match",
        "bank.statement.post",
        "bank.draft.create",
        "bank.draft.push_unsigned",
        "treasury.calendar.read",
        "treasury.payment_request.create",
        "doc.primary.read",
        "report.mgmt.read",
        "ai.copilot.query",
    ])
}

fn mask_for_hr_payroll() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "authz.persona.switch",
        "pii.subject.read",
        "pii.statutory_archive.read",
        "hr.employee.read",
        "hr.order.manage",
        "payroll.summary.read",
        "payroll.sensitive.read",
        "payroll.run.calculate",
        "payroll.run.post",
        "bank.draft.create",
        "tax.register.read",
        "tax.ens_notification.prepare",
        "report.export.download",
        "ai.copilot.query",
    ])
}

fn mask_for_warehouse_marketplace() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.session.switch",
        "authz.persona.switch",
        "inventory.stock.read",
        "inventory.movement.post",
        "inventory.stocktake.record",
        "sellers.report.read",
        "sellers.report.ingest_stage",
        "sellers.report.post",
        "doc.primary.read",
        "doc.primary.draft",
        "treasury.payment_request.create",
        "ai.copilot.query",
    ])
}

fn mask_for_external_auditor() -> AbilityBitMask {
    let mut mask = AbilityBitMask::EMPTY;
    for spec in ABILITY_CATALOG {
        if spec.write_tier == WriteTier::Tier0Read
            && !matches!(
                spec.key,
                "pii.subject.read"
                    | "pii.statutory_archive.read"
                    | "hr.employee.read"
                    | "payroll.sensitive.read"
            )
        {
            mask = mask.with_bit(spec.bit_index);
        }
    }
    mask
}

fn mask_for_org_admin() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.profile.read",
        "org.profile.update",
        "org.session.switch",
        "org.direction.manage",
        "org.migration.execute",
        "authz.role.read",
        "authz.persona.switch",
        "authz.role.clone_edit",
        "authz.role.grant",
        "lic.envelope.read",
        "studio.package.read",
        "studio.package.edit_sandbox",
        "studio.package.publish_prod",
        "tax.regcontent.manage",
        "plugin.catalog.read",
        "plugin.org.enable",
        "edo.mchd.manage",
        "partner.pool.manage",
        "seams.finbridge.read",
        "seams.finbridge.manage",
    ])
}

fn mask_for_instance_admin() -> AbilityBitMask {
    AbilityBitMask::from_keys(&[
        "org.session.switch",
        "authz.role.read",
        "authz.persona.switch",
        "lic.envelope.read",
        "lic.envelope.override",
        "pii.subject.shred",
        "plugin.catalog.read",
    ])
}

pub(crate) fn build_persona_spec(id: PersonaId) -> PersonaSpec {
    match id {
        PersonaId::Owner => PersonaSpec {
            id,
            title: "Owner / CEO",
            density: UiDensity::Comfortable,
            nav_rail_limit: 5,
            nav_sections: &["cockpit", "cash", "taxes", "pnl", "approvals"],
            keyboard_first: false,
            hide_gl_debit_credit: true,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_owner(),
        },
        PersonaId::Cfo => PersonaSpec {
            id,
            title: "CFO / FinDirector",
            density: UiDensity::Compact,
            nav_rail_limit: 6,
            nav_sections: &[
                "treasury",
                "bdds",
                "consolidation",
                "mgmt_pnl",
                "approvals",
                "what_if",
            ],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_cfo(),
        },
        PersonaId::ChiefAccountant => PersonaSpec {
            id,
            title: "Chief Accountant",
            density: UiDensity::Compact,
            nav_rail_limit: 8,
            nav_sections: &[
                "ledger",
                "primary_docs",
                "edo",
                "bank_statements",
                "taxes",
                "assets_stock",
                "close",
                "reports",
            ],
            keyboard_first: true,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_chief_accountant(),
        },
        PersonaId::PrimaryAccountant => PersonaSpec {
            id,
            title: "Accountant Primary / AP-AR",
            density: UiDensity::Compact,
            nav_rail_limit: 5,
            nav_sections: &["primary_docs", "edo", "bank_statements", "parties", "recon"],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_primary_accountant(),
        },
        PersonaId::BankTreasuryOperator => PersonaSpec {
            id,
            title: "Bank & Treasury Operator",
            density: UiDensity::Compact,
            nav_rail_limit: 4,
            nav_sections: &["statements", "payment_drafts", "calendar", "requests"],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_bank_treasury_operator(),
        },
        PersonaId::HrPayroll => PersonaSpec {
            id,
            title: "Payroll Specialist",
            density: UiDensity::Compact,
            nav_rail_limit: 4,
            nav_sections: &["hr_orders", "timesheets", "payroll_runs", "pii_cards"],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_hr_payroll(),
        },
        PersonaId::WarehouseMarketplace => PersonaSpec {
            id,
            title: "Warehouse / Marketplace Manager",
            density: UiDensity::Comfortable,
            nav_rail_limit: 4,
            nav_sections: &["stock", "movements", "stocktakes", "sellers"],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: true,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_warehouse_marketplace(),
        },
        PersonaId::ExternalAuditor => PersonaSpec {
            id,
            title: "External Auditor Read-Only",
            density: UiDensity::Compact,
            nav_rail_limit: 4,
            nav_sections: &[
                "trial_balance",
                "primary_docs",
                "tax_registers",
                "audit_trail",
            ],
            keyboard_first: false,
            hide_gl_debit_credit: false,
            direction_scoped: false,
            read_only: true,
            max_grant_days: Some(90),
            ability_mask: mask_for_external_auditor(),
        },
        PersonaId::OrgAdmin => PersonaSpec {
            id,
            title: "Organization Admin",
            density: UiDensity::Compact,
            nav_rail_limit: 4,
            nav_sections: &["roles", "plugins", "studio", "org_settings"],
            keyboard_first: false,
            hide_gl_debit_credit: true,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_org_admin(),
        },
        PersonaId::InstanceAdmin => PersonaSpec {
            id,
            title: "Instance Admin",
            density: UiDensity::Compact,
            nav_rail_limit: 4,
            nav_sections: &["roles", "licensing", "plugins", "system"],
            keyboard_first: false,
            hide_gl_debit_credit: true,
            direction_scoped: false,
            read_only: false,
            max_grant_days: None,
            ability_mask: mask_for_instance_admin(),
        },
    }
}

/// Ability required to open a primary source document from a summary or direct link.
pub(crate) const PRIMARY_READ_ABILITY: &str = "doc.primary.read";

/// Safe next step offered after evaluating access to a primary source document basis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BasisAccessStep {
    /// Open the requested primary document directly under current rights.
    OpenDocument,
    /// Return to the summary level with a safe explanation or responsible contact.
    ReturnToSummaryWithContact,
    /// Clear cached document state and prompt refresh or role selection.
    ClearAndReevaluateRole,
}

/// Non-leaking denial reason when a primary source document cannot be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BasisDenialReason {
    /// Active role/persona does not include `doc.primary.read`.
    MissingPrimaryRead,
    /// Target document belongs to a different organization.
    OrganizationMismatch,
    /// Target document lies outside the caller's allowed direction scope.
    DirectionHidden,
    /// Policy epoch changed since the snapshot was compiled (e.g. revocation in another tab).
    PolicyEpochStale,
    /// Request failed another PDP policy constraint.
    AccessDenied,
}

/// Input parameters for checking permission to open a primary source document basis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasisAccessRequest {
    /// Organization owning the target document.
    pub target_org_id: OrgId,
    /// Direction owning the target document (`None` fails closed for non-wildcard scopes).
    pub target_direction_id: Option<String>,
    /// Target document identifier (echoed only when allowed).
    pub document_id: String,
    /// Whether a summary-level amount is already permitted for fallback navigation.
    pub summary_amount_available: bool,
}

/// Authorization outcome for opening a primary source document basis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasisAccessDecision {
    /// Whether opening the primary document is permitted under the active snapshot and epoch.
    pub allowed: bool,
    /// Document identifier, included only when `allowed == true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    /// Safe denial reason when `allowed == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<BasisDenialReason>,
    /// Safe, non-leaking explanation when `allowed == false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// Whether the caller may stay at or return to the summary level.
    pub retain_summary: bool,
    /// Whether UI/bridge must clear cached document panel, hints, search data, and signatures.
    pub clear_panel_and_hints: bool,
    /// Whether a retained summary or scoped read must be explicitly marked as restricted/partial.
    pub summary_is_restricted: bool,
    /// Whether `Pdp` requires recording a read audit entry before releasing document contents.
    pub audit_read_required: bool,
    /// Policy epoch (`authz_rules_version`) verified by this decision.
    pub verified_rules_version: u64,
    /// Safe next step for the calling shell.
    pub next_step: BasisAccessStep,
}

impl BasisAccessDecision {
    fn deny(
        reason: BasisDenialReason,
        explanation: &'static str,
        retain_summary: bool,
        summary_is_restricted: bool,
        verified_rules_version: u64,
        next_step: BasisAccessStep,
    ) -> Self {
        Self {
            allowed: false,
            document_id: None,
            reason: Some(reason),
            explanation: Some(explanation.to_owned()),
            retain_summary,
            clear_panel_and_hints: true,
            summary_is_restricted,
            audit_read_required: false,
            verified_rules_version,
            next_step,
        }
    }
}

/// Evaluates whether `snapshot` may open a primary document basis at `current_rules_version`.
///
/// Check order avoids leaking hidden direction/document existence:
/// 1. `PolicyEpochStale` (`0 TTL` revocation check).
/// 2. `OrganizationMismatch` (tenant boundary).
/// 3. Valid non-empty `document_id`.
/// 4. `MissingPrimaryRead` (base `owner` gets no direction oracle even on direct link).
/// 5. `DirectionHidden` (non-wildcard `direction_scope` enforced for all personas).
/// 6. `Pdp::evaluate` (`ai_forbidden`, `ExternalAuditor`, ABAC, `audit_read` obligation).
#[must_use]
pub fn evaluate_basis_access(
    snapshot: &SubjectSnapshot,
    current_rules_version: u64,
    request: &BasisAccessRequest,
) -> BasisAccessDecision {
    if snapshot.rules_version != current_rules_version {
        return BasisAccessDecision::deny(
            BasisDenialReason::PolicyEpochStale,
            "Доступ изменился. Панель и подсказки очищены — обновите права или выберите роль.",
            false,
            false,
            current_rules_version,
            BasisAccessStep::ClearAndReevaluateRole,
        );
    }
    if request.target_org_id != snapshot.org_id {
        return BasisAccessDecision::deny(
            BasisDenialReason::OrganizationMismatch,
            "Документ недоступен в текущей организации. Проверьте выбранную компанию или роль.",
            false,
            false,
            current_rules_version,
            BasisAccessStep::ClearAndReevaluateRole,
        );
    }
    if request.document_id.trim().is_empty() {
        return BasisAccessDecision::deny(
            BasisDenialReason::AccessDenied,
            "Не указан идентификатор документа. Панель очищена — вернитесь к списку.",
            false,
            false,
            current_rules_version,
            BasisAccessStep::ClearAndReevaluateRole,
        );
    }

    let wildcard_scope = snapshot.direction_scope.iter().any(|d| d == "*");
    if !snapshot.has_effective_ability(PRIMARY_READ_ABILITY) {
        let (explanation, retain_summary, summary_is_restricted, next_step) = if request
            .summary_amount_available
        {
            (
                "Недостаточно прав на чтение первичного документа. Вернитесь к сумме или обратитесь к ответственному.",
                true,
                !wildcard_scope,
                BasisAccessStep::ReturnToSummaryWithContact,
            )
        } else {
            (
                "Недостаточно прав на чтение первичного документа. Панель очищена — выберите другую роль или обратитесь к ответственному.",
                false,
                false,
                BasisAccessStep::ClearAndReevaluateRole,
            )
        };
        return BasisAccessDecision::deny(
            BasisDenialReason::MissingPrimaryRead,
            explanation,
            retain_summary,
            summary_is_restricted,
            current_rules_version,
            next_step,
        );
    }

    if !wildcard_scope {
        let dir_allowed = request
            .target_direction_id
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .is_some_and(|dir| {
                snapshot
                    .direction_scope
                    .iter()
                    .any(|allowed| allowed == dir)
            });
        if !dir_allowed {
            let (explanation, retain_summary, summary_is_restricted, next_step) = if request
                .summary_amount_available
            {
                (
                    "Документ вне доступных направлений. Итог ограничен; обратитесь к ответственному.",
                    true,
                    true,
                    BasisAccessStep::ReturnToSummaryWithContact,
                )
            } else {
                (
                    "Документ недоступен в текущем контексте. Панель очищена — выберите роль или обратитесь к ответственному.",
                    false,
                    false,
                    BasisAccessStep::ClearAndReevaluateRole,
                )
            };
            return BasisAccessDecision::deny(
                BasisDenialReason::DirectionHidden,
                explanation,
                retain_summary,
                summary_is_restricted,
                current_rules_version,
                next_step,
            );
        }
    }

    let abac = AbacContext {
        resource_direction_id: request.target_direction_id.clone(),
        resource_id: Some(request.document_id.clone()),
        ..Default::default()
    };
    let decision = Pdp.evaluate(snapshot, current_rules_version, PRIMARY_READ_ABILITY, &abac);
    match decision.effect {
        DecisionEffect::Allow => BasisAccessDecision {
            allowed: true,
            document_id: Some(request.document_id.clone()),
            reason: None,
            explanation: None,
            retain_summary: request.summary_amount_available,
            clear_panel_and_hints: false,
            summary_is_restricted: request.summary_amount_available && !wildcard_scope,
            audit_read_required: decision.obligations.is_some_and(|o| o.audit_read),
            verified_rules_version: current_rules_version,
            next_step: BasisAccessStep::OpenDocument,
        },
        DecisionEffect::Deny => {
            if decision.reason_code == "aifina.auth.policy_epoch_stale" {
                BasisAccessDecision::deny(
                    BasisDenialReason::PolicyEpochStale,
                    "Доступ изменился. Панель и подсказки очищены — обновите права или выберите роль.",
                    false,
                    false,
                    current_rules_version,
                    BasisAccessStep::ClearAndReevaluateRole,
                )
            } else {
                BasisAccessDecision::deny(
                    BasisDenialReason::AccessDenied,
                    "Открытие документа запрещено текущей политикой доступа. Панель очищена.",
                    false,
                    false,
                    current_rules_version,
                    BasisAccessStep::ClearAndReevaluateRole,
                )
            }
        }
    }
}

#[cfg(test)]
mod basis_access_tests {
    use std::collections::BTreeSet;

    use aifina_core::ActorKind;

    use super::*;
    use crate::persona_registry::{PersonaRoleRegistry, RoleAbilityGrant, UserRoleAssignment};

    fn test_org(suffix: &str) -> Result<OrgId, String> {
        OrgId::parse(&format!("org_01J0000000000000000000000{suffix}")).map_err(|e| e.to_string())
    }

    fn grant(
        reg: &mut PersonaRoleRegistry,
        id: &str,
        org: &OrgId,
        user: &str,
        role_id: &str,
        now: i64,
        valid_to: Option<i64>,
    ) -> Result<(), String> {
        reg.grant_role_to_user(
            UserRoleAssignment {
                id: id.to_owned(),
                org_id: org.clone(),
                user_id: user.to_owned(),
                role_id: role_id.to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: valid_to,
                granted_by: "usr_admin".to_owned(),
                grant_reason: "basis_access_test".to_owned(),
            },
            |_| Ok(()),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    #[test]
    fn owner_lacks_primary_read_even_on_direct_link_and_custom_grant() -> Result<(), String> {
        let org = test_org("1")?;
        let now = 1_775_000_000i64;
        let mut reg = PersonaRoleRegistry::with_seeded_builtins();
        grant(
            &mut reg,
            "a1",
            &org,
            "usr_owner",
            "builtin.owner",
            now,
            None,
        )?;
        // Even if a custom role under Owner tries to add doc.primary.read, mask intersection strips it.
        let cloned = reg
            .clone_role("builtin.owner", &org, "custom.owner_plus_doc", "Owner+")
            .map_err(|e| e.to_string())?;
        reg.update_custom_role_abilities(
            &cloned.id,
            &org,
            vec![RoleAbilityGrant {
                ability_key: PRIMARY_READ_ABILITY.to_owned(),
                condition_axf: None,
            }],
            |_| Ok(()),
        )
        .map_err(|e| e.to_string())?;
        grant(&mut reg, "a2", &org, "usr_owner", &cloned.id, now, None)?;

        let owner_snap = SubjectSnapshot::compile(
            &reg,
            &org,
            "usr_owner",
            ActorKind::Human,
            false,
            PersonaId::Owner,
            vec!["dir_visible".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;
        assert!(!owner_snap.has_effective_ability(PRIMARY_READ_ABILITY));

        let req = BasisAccessRequest {
            target_org_id: org.clone(),
            target_direction_id: Some("dir_secret".to_owned()),
            document_id: "doc_01J00000000000000000000077".to_owned(),
            summary_amount_available: true,
        };
        let decision = evaluate_basis_access(&owner_snap, reg.rules_version(&org), &req);
        assert!(!decision.allowed);
        assert_eq!(decision.reason, Some(BasisDenialReason::MissingPrimaryRead));
        assert_eq!(decision.document_id, None);
        assert!(decision.clear_panel_and_hints);
        assert!(decision.retain_summary);
        assert!(decision.summary_is_restricted);
        assert_eq!(
            decision.next_step,
            BasisAccessStep::ReturnToSummaryWithContact
        );
        let wire = serde_json::to_string(&decision).map_err(|e| e.to_string())?;
        assert!(!wire.contains("dir_secret"));
        assert!(!wire.contains("doc_01J00000000000000000000077"));
        Ok(())
    }

    #[test]
    fn direction_org_revocation_and_retry_with_authorized_role() -> Result<(), String> {
        let org_a = test_org("1")?;
        let org_b = test_org("2")?;
        let now = 1_775_000_000i64;
        let mut reg = PersonaRoleRegistry::with_seeded_builtins();
        grant(
            &mut reg,
            "g_chief",
            &org_a,
            "usr_reader",
            "builtin.chief_accountant",
            now,
            None,
        )?;
        let snap = SubjectSnapshot::compile(
            &reg,
            &org_a,
            "usr_reader",
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            vec!["dir_open".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;

        // Visible direction allowed, restricted summary flag preserved.
        let ok_req = BasisAccessRequest {
            target_org_id: org_a.clone(),
            target_direction_id: Some("dir_open".to_owned()),
            document_id: "doc_01J00000000000000000000011".to_owned(),
            summary_amount_available: true,
        };
        let ok_dec = evaluate_basis_access(&snap, reg.rules_version(&org_a), &ok_req);
        assert!(ok_dec.allowed);
        assert_eq!(
            ok_dec.document_id.as_deref(),
            Some("doc_01J00000000000000000000011")
        );
        assert!(ok_dec.summary_is_restricted);
        assert!(!ok_dec.clear_panel_and_hints);
        assert_eq!(ok_dec.next_step, BasisAccessStep::OpenDocument);

        // Hidden or missing direction denied without echoing hidden direction ID.
        for hidden_dir in [Some("dir_closed".to_owned()), None, Some(String::new())] {
            let denied = evaluate_basis_access(
                &snap,
                reg.rules_version(&org_a),
                &BasisAccessRequest {
                    target_org_id: org_a.clone(),
                    target_direction_id: hidden_dir,
                    document_id: "doc_01J00000000000000000000012".to_owned(),
                    summary_amount_available: true,
                },
            );
            assert!(!denied.allowed);
            assert_eq!(denied.reason, Some(BasisDenialReason::DirectionHidden));
            assert_eq!(denied.document_id, None);
            assert!(denied.clear_panel_and_hints);
            assert!(denied.summary_is_restricted);
            let wire = serde_json::to_string(&denied).map_err(|e| e.to_string())?;
            assert!(!wire.contains("dir_closed"));
            assert!(!wire.contains("doc_01J00000000000000000000012"));
        }

        // Foreign organization denied without retaining summary.
        let cross_org = evaluate_basis_access(
            &snap,
            reg.rules_version(&org_a),
            &BasisAccessRequest {
                target_org_id: org_b,
                target_direction_id: Some("dir_open".to_owned()),
                document_id: "doc_01J00000000000000000000013".to_owned(),
                summary_amount_available: true,
            },
        );
        assert!(!cross_org.allowed);
        assert_eq!(
            cross_org.reason,
            Some(BasisDenialReason::OrganizationMismatch)
        );
        assert!(!cross_org.retain_summary);
        assert!(cross_org.clear_panel_and_hints);
        assert_eq!(cross_org.next_step, BasisAccessStep::ClearAndReevaluateRole);

        // Revocation in another tab bumps rules_version -> immediate 0-TTL denial.
        let revoked_rv = reg.revoke_user_role(&org_a, "usr_reader", "builtin.chief_accountant");
        let stale = evaluate_basis_access(&snap, revoked_rv, &ok_req);
        assert!(!stale.allowed);
        assert_eq!(stale.reason, Some(BasisDenialReason::PolicyEpochStale));
        assert_eq!(stale.document_id, None);
        assert!(!stale.retain_summary);
        assert!(stale.clear_panel_and_hints);
        assert_eq!(stale.next_step, BasisAccessStep::ClearAndReevaluateRole);

        // Empty document ID fails closed.
        let fresh_aud = {
            grant(
                &mut reg,
                "g_aud",
                &org_a,
                "usr_aud",
                "builtin.auditor",
                now,
                Some(now + 86_400),
            )?;
            SubjectSnapshot::compile(
                &reg,
                &org_a,
                "usr_aud",
                ActorKind::Human,
                false,
                PersonaId::ExternalAuditor,
                vec!["*".to_owned()],
                BTreeSet::new(),
                now,
            )
            .map_err(|e| e.to_string())?
        };
        let empty_doc = evaluate_basis_access(
            &fresh_aud,
            reg.rules_version(&org_a),
            &BasisAccessRequest {
                target_org_id: org_a.clone(),
                target_direction_id: None,
                document_id: "   ".to_owned(),
                summary_amount_available: true,
            },
        );
        assert!(!empty_doc.allowed);
        assert_eq!(empty_doc.reason, Some(BasisDenialReason::AccessDenied));

        // Retry with authorized external auditor opens document with audit_read obligation.
        let retry_ok = evaluate_basis_access(&fresh_aud, reg.rules_version(&org_a), &ok_req);
        assert!(retry_ok.allowed);
        assert!(retry_ok.audit_read_required);
        assert!(!retry_ok.summary_is_restricted);
        assert_eq!(retry_ok.next_step, BasisAccessStep::OpenDocument);
        // Existing persona spec contract remains intact.
        assert!(!PersonaId::Owner.spec().ability_mask.contains_bit(29));
        Ok(())
    }

    #[test]
    fn unavailable_summary_omits_return_to_summary_step() -> Result<(), String> {
        let org = test_org("1")?;
        let now = 1_775_000_000i64;
        let mut reg = PersonaRoleRegistry::with_seeded_builtins();
        grant(
            &mut reg,
            "g_owner",
            &org,
            "usr_owner",
            "builtin.owner",
            now,
            None,
        )?;
        grant(
            &mut reg,
            "g_chief",
            &org,
            "usr_chief",
            "builtin.chief_accountant",
            now,
            None,
        )?;
        let owner = SubjectSnapshot::compile(
            &reg,
            &org,
            "usr_owner",
            ActorKind::Human,
            false,
            PersonaId::Owner,
            vec!["dir_open".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;
        let scoped_chief = SubjectSnapshot::compile(
            &reg,
            &org,
            "usr_chief",
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            vec!["dir_open".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;
        let wildcard_chief = SubjectSnapshot::compile(
            &reg,
            &org,
            "usr_chief",
            ActorKind::Human,
            false,
            PersonaId::ChiefAccountant,
            vec!["*".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;

        // Owner without available summary must not be offered ReturnToSummaryWithContact.
        let owner_no_sum = evaluate_basis_access(
            &owner,
            reg.rules_version(&org),
            &BasisAccessRequest {
                target_org_id: org.clone(),
                target_direction_id: Some("dir_secret".to_owned()),
                document_id: "doc_01J00000000000000000000041".to_owned(),
                summary_amount_available: false,
            },
        );
        assert!(!owner_no_sum.allowed);
        assert_eq!(
            owner_no_sum.reason,
            Some(BasisDenialReason::MissingPrimaryRead)
        );
        assert!(!owner_no_sum.retain_summary);
        assert!(!owner_no_sum.summary_is_restricted);
        assert!(owner_no_sum.clear_panel_and_hints);
        assert_eq!(
            owner_no_sum.next_step,
            BasisAccessStep::ClearAndReevaluateRole
        );

        // Scoped reader hitting hidden direction without available summary also clears & reevaluates.
        let dir_no_sum = evaluate_basis_access(
            &scoped_chief,
            reg.rules_version(&org),
            &BasisAccessRequest {
                target_org_id: org.clone(),
                target_direction_id: Some("dir_closed".to_owned()),
                document_id: "doc_01J00000000000000000000042".to_owned(),
                summary_amount_available: false,
            },
        );
        assert!(!dir_no_sum.allowed);
        assert_eq!(dir_no_sum.reason, Some(BasisDenialReason::DirectionHidden));
        assert!(!dir_no_sum.retain_summary);
        assert!(!dir_no_sum.summary_is_restricted);
        assert!(dir_no_sum.clear_panel_and_hints);
        assert_eq!(
            dir_no_sum.next_step,
            BasisAccessStep::ClearAndReevaluateRole
        );

        // Allowed read without available summary opens the document with retain_summary=false.
        for snap in [&scoped_chief, &wildcard_chief] {
            let allow_no_sum = evaluate_basis_access(
                snap,
                reg.rules_version(&org),
                &BasisAccessRequest {
                    target_org_id: org.clone(),
                    target_direction_id: Some("dir_open".to_owned()),
                    document_id: "doc_01J00000000000000000000043".to_owned(),
                    summary_amount_available: false,
                },
            );
            assert!(allow_no_sum.allowed);
            assert!(!allow_no_sum.retain_summary);
            assert!(!allow_no_sum.summary_is_restricted);
            assert!(!allow_no_sum.clear_panel_and_hints);
            assert_eq!(allow_no_sum.next_step, BasisAccessStep::OpenDocument);
        }
        Ok(())
    }
}
