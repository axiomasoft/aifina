use super::{LocalCoreEngine, problem_from_core};
use crate::api::ProblemDetailsDto;
use aifina_authz::{
    BasisAccessDecision, BasisAccessRequest, BasisAccessStep, BasisDenialReason,
    BoundaryFreePayloadValidator, PersonaId, PersonaRoleRegistry, SubjectSnapshot,
    UserRoleAssignment, evaluate_basis_access,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, PrefixedUlid, ProblemDetails,
    TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{QueryRequest, SemanticQuery};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;

const BASIS_SCREEN_KEY: &str = "studio.basis_document";
const SUMMARY_READ_ABILITIES: &[&str] = &[
    "report.mgmt.read",
    "report.statutory.read",
    "treasury.calendar.read",
];

type LiveBasisState = (u64, OrgId, String, Vec<String>);

/// Authoritative local runtime authorization state for primary basis document transitions.
///
/// Replaces per-call throwaway registries and hardcoded epochs so role switches, scope changes,
/// and `0 TTL` revocations are observed both before and after DB reads through `fetch_ui_schema_v2`.
pub(super) struct LocalBasisAuthority {
    registry: PersonaRoleRegistry,
    org_id: OrgId,
    actor_id: ActorId,
    actor_kind: ActorKind,
    active_role_id: String,
    direction_scope: Vec<String>,
}

impl LocalBasisAuthority {
    pub(super) fn standalone(org_id: &OrgId, now_secs: i64) -> Result<Self, ProblemDetailsDto> {
        let org_suffix = &org_id.as_str()[4..];
        let actor_id =
            ActorId::parse(&format!("{}_{org_suffix}", ActorId::PREFIX)).map_err(|e| {
                ProblemDetailsDto::from_parts(
                    500,
                    "urn:aifina:problem:core:invalid_actor_id",
                    "aifina.core.invalid_actor_id",
                    "Actor Context Error",
                    e.to_string(),
                    None,
                )
            })?;
        let mut registry = PersonaRoleRegistry::with_seeded_builtins();
        registry
            .grant_role_to_user(
                UserRoleAssignment {
                    id: format!("asn_local_{}", actor_id.as_str()),
                    org_id: org_id.clone(),
                    user_id: actor_id.as_str().to_owned(),
                    role_id: PersonaId::Owner.builtin_role_key().to_owned(),
                    valid_from_secs: now_secs.saturating_sub(1),
                    valid_to_secs: None,
                    granted_by: actor_id.as_str().to_owned(),
                    grant_reason: "standalone_local_profile".to_owned(),
                },
                |_| Ok(()),
            )
            .map_err(problem_from_core)?;
        Ok(Self {
            registry,
            org_id: org_id.clone(),
            actor_id,
            actor_kind: ActorKind::Human,
            active_role_id: "standalone_owner".to_owned(),
            direction_scope: vec!["*".to_owned()],
        })
    }

    fn live_state(&self) -> LiveBasisState {
        (
            self.registry.rules_version(&self.org_id),
            self.org_id.clone(),
            self.active_role_id.clone(),
            self.direction_scope.clone(),
        )
    }

    fn compile_snapshot_and_state(
        &self,
        now_secs: i64,
    ) -> Result<(Option<SubjectSnapshot>, LiveBasisState), ProblemDetailsDto> {
        let persona = if self.active_role_id == "standalone_owner" {
            PersonaId::Owner
        } else {
            PersonaId::parse(&self.active_role_id).ok_or_else(|| {
                problem_from_core(
                    ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        "role is not permitted to evaluate basis document access",
                    )
                    .with_status(403),
                )
            })?
        };
        let state = self.live_state();
        match SubjectSnapshot::compile(
            &self.registry,
            &self.org_id,
            self.actor_id.as_str(),
            self.actor_kind,
            false,
            persona,
            self.direction_scope.clone(),
            BTreeSet::new(),
            now_secs,
        ) {
            Ok(snapshot) => Ok((Some(snapshot), state)),
            // Active persona lost its role grant (revoked): clear panel & reevaluate role.
            Err(p) if p.code == "aifina.auth.permission_denied" => Ok((None, state)),
            Err(p) => Err(problem_from_core(p)),
        }
    }

    #[cfg(test)]
    fn switch_role(
        &mut self,
        role_id: &str,
        direction_scope: Vec<String>,
        ensure_grant: Option<(&str, Option<i64>)>,
        now_secs: i64,
    ) -> Result<u64, String> {
        if let Some((builtin_role, valid_to_secs)) = ensure_grant {
            self.registry
                .grant_role_to_user(
                    UserRoleAssignment {
                        id: format!("asn_test_{builtin_role}_{now_secs}"),
                        org_id: self.org_id.clone(),
                        user_id: self.actor_id.as_str().to_owned(),
                        role_id: builtin_role.to_owned(),
                        valid_from_secs: now_secs.saturating_sub(1),
                        valid_to_secs,
                        granted_by: "usr_admin".to_owned(),
                        grant_reason: "basis_test_switch".to_owned(),
                    },
                    |_| Ok(()),
                )
                .map_err(|e| e.to_string())?;
        }
        self.active_role_id = role_id.to_owned();
        self.direction_scope = direction_scope;
        Ok(self.registry.bump_rules_version(&self.org_id))
    }

    #[cfg(test)]
    fn revoke_role(&mut self, builtin_role: &str) -> u64 {
        self.registry
            .revoke_user_role(&self.org_id, self.actor_id.as_str(), builtin_role)
    }
}

struct BasisQuery {
    doc_id: DocumentId,
    summary_opt_in: Option<bool>,
    expected_policy_epoch: Option<u64>,
}

fn invalid_basis(message: impl Into<String>) -> ProblemDetailsDto {
    problem_from_core(
        ProblemDetails::from_code("aifina.validation.invalid_payload", message.into())
            .with_status(422),
    )
}

fn parse_basis_query(raw: &str) -> Result<BasisQuery, ProblemDetailsDto> {
    BoundaryFreePayloadValidator::validate_query(Some(raw)).map_err(problem_from_core)?;
    let mut doc_id: Option<DocumentId> = None;
    let mut summary_opt_in: Option<bool> = None;
    let mut expected_policy_epoch: Option<u64> = None;
    for pair in raw.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| invalid_basis("basis query parameter must be key=value"))?;
        if value.is_empty() {
            return Err(invalid_basis(format!("empty value for parameter `{key}`")));
        }
        match key {
            "docId" if doc_id.is_none() => {
                doc_id = Some(
                    DocumentId::parse(value)
                        .map_err(|e| invalid_basis(format!("invalid docId: {e}")))?,
                );
            }
            "summaryAvailable" if summary_opt_in.is_none() => {
                summary_opt_in = Some(match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err(invalid_basis("summaryAvailable must be true or false")),
                });
            }
            "expectedPolicyEpoch" if expected_policy_epoch.is_none() => {
                expected_policy_epoch = Some(
                    value
                        .parse::<u64>()
                        .map_err(|_| invalid_basis("expectedPolicyEpoch must be u64"))?,
                );
            }
            other => {
                return Err(invalid_basis(format!(
                    "disallowed basis query parameter `{other}`"
                )));
            }
        }
    }
    Ok(BasisQuery {
        doc_id: doc_id.ok_or_else(|| invalid_basis("missing required docId parameter"))?,
        summary_opt_in,
        expected_policy_epoch,
    })
}

fn snapshot_can_read_summary(snapshot: &SubjectSnapshot) -> bool {
    !snapshot.direction_scope.is_empty()
        && SUMMARY_READ_ABILITIES
            .iter()
            .any(|ability| snapshot.has_effective_ability(ability))
}

fn cleared_basis_value(decision: &BasisAccessDecision) -> Value {
    json!({
        "decision": decision,
        "document": Value::Null,
        "hints": [],
        "searchData": [],
        "signatures": [],
        "cleared": true
    })
}

fn stale_epoch_decision(verified_rules_version: u64) -> BasisAccessDecision {
    BasisAccessDecision {
        allowed: false,
        document_id: None,
        reason: Some(BasisDenialReason::PolicyEpochStale),
        explanation: Some(
            "Доступ изменился. Панель и подсказки очищены — обновите права или выберите роль."
                .to_owned(),
        ),
        retain_summary: false,
        clear_panel_and_hints: true,
        summary_is_restricted: false,
        audit_read_required: false,
        verified_rules_version,
        next_step: BasisAccessStep::ClearAndReevaluateRole,
    }
}

fn audit_failed_decision(verified_rules_version: u64) -> BasisAccessDecision {
    BasisAccessDecision {
        allowed: false,
        document_id: None,
        reason: Some(BasisDenialReason::AccessDenied),
        explanation: Some(
            "Не удалось зафиксировать обязательный аудит чтения. Панель очищена.".to_owned(),
        ),
        retain_summary: false,
        clear_panel_and_hints: true,
        summary_is_restricted: false,
        audit_read_required: true,
        verified_rules_version,
        next_step: BasisAccessStep::ClearAndReevaluateRole,
    }
}

/// Indistinguishable denial for missing, hidden-direction, and foreign-org documents.
/// Depends strictly on the caller's own rights and scope — never on whether the row exists.
fn uniform_unavailable_decision(
    snapshot: &SubjectSnapshot,
    verified_rules_version: u64,
    summary_available: bool,
) -> BasisAccessDecision {
    let wildcard_scope = snapshot.direction_scope.iter().any(|d| d == "*");
    let retain_summary = summary_available && !snapshot.direction_scope.is_empty();
    let summary_is_restricted = retain_summary && !wildcard_scope;
    let (explanation, next_step) = if retain_summary {
        (
            "Документ недоступен в текущей области доступа. Вернитесь к доступному итогу или обратитесь к ответственному.",
            BasisAccessStep::ReturnToSummaryWithContact,
        )
    } else {
        (
            "Документ недоступен в текущей организации или области доступа. Панель очищена — проверьте компанию или роль.",
            BasisAccessStep::ClearAndReevaluateRole,
        )
    };
    BasisAccessDecision {
        allowed: false,
        document_id: None,
        reason: Some(BasisDenialReason::AccessDenied),
        explanation: Some(explanation.to_owned()),
        retain_summary,
        clear_panel_and_hints: true,
        summary_is_restricted,
        audit_read_required: false,
        verified_rules_version,
        next_step,
    }
}

fn read_authority_state(
    authority: &Arc<RwLock<LocalBasisAuthority>>,
) -> Result<LiveBasisState, ProblemDetailsDto> {
    authority.read().map(|g| g.live_state()).map_err(|_| {
        problem_from_core(
            ProblemDetails::from_code(
                "aifina.auth.authority_unavailable",
                "local basis authority lock poisoned",
            )
            .with_status(500),
        )
    })
}

async fn record_basis_read_audit(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    snapshot: &SubjectSnapshot,
    doc_id: &DocumentId,
) -> Result<(), ProblemDetails> {
    let audit_id = PrefixedUlid::generate("aud")
        .map_err(|e| ProblemDetails::from_code("aifina.auth.audit_failed", e.to_string()))?;
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let actor_kind = format!("{:?}", snapshot.actor_kind).to_ascii_lowercase();
    let tx = host
        .begin_immediate_write()
        .await
        .map_err(|e| ProblemDetails::from_code("aifina.auth.audit_failed", e.to_string()))?;
    {
        let conn = tx
            .conn()
            .map_err(|e| ProblemDetails::from_code("aifina.auth.audit_failed", e.to_string()))?;
        conn.execute(
            "INSERT INTO authz_read_audit(id,org_id,created_at,version,user_id,actor_kind,resource_type,resource_id,sensitivity,occurred_at,channel,row_count)
             VALUES(?1,?2,?3,1,?4,?5,'primary_document',?6,'basis_document',?3,'local_bridge',1)",
            aifina_store_sqlite::rusqlite::params![
                audit_id.as_str(),
                ctx.org_id.as_str(),
                now_ms,
                snapshot.user_id,
                actor_kind,
                doc_id.as_str(),
            ],
        )
        .map_err(|e| ProblemDetails::from_code("aifina.auth.audit_failed", e.to_string()))?;
    }
    tx.commit()
        .map_err(|e| ProblemDetails::from_code("aifina.auth.audit_failed", e.to_string()))
}

async fn resolve_basis_transition(
    host: &Arc<SqliteLifecycleHost>,
    ctx: &TenantCtx,
    authority: &Arc<RwLock<LocalBasisAuthority>>,
    raw_query: &str,
    now_secs: i64,
    before_finalize: impl FnOnce(),
) -> Result<Value, ProblemDetailsDto> {
    let parsed = parse_basis_query(raw_query)?;
    let (snapshot_opt, state_before) = authority
        .read()
        .map_err(|_| {
            problem_from_core(
                ProblemDetails::from_code(
                    "aifina.auth.authority_unavailable",
                    "local basis authority lock poisoned",
                )
                .with_status(500),
            )
        })?
        .compile_snapshot_and_state(now_secs)?;
    let epoch_before = state_before.0;
    let Some(snapshot) = snapshot_opt else {
        return Ok(cleared_basis_value(&stale_epoch_decision(epoch_before)));
    };
    if parsed
        .expected_policy_epoch
        .is_some_and(|expected| expected != epoch_before)
        || snapshot.rules_version != epoch_before
    {
        return Ok(cleared_basis_value(&stale_epoch_decision(epoch_before)));
    }
    if snapshot.org_id != ctx.org_id {
        return Ok(cleared_basis_value(&uniform_unavailable_decision(
            &snapshot,
            epoch_before,
            false,
        )));
    }
    // Never trust client `summaryAvailable=true`: callers may only opt out with `false`.
    let summary_available =
        snapshot_can_read_summary(&snapshot) && parsed.summary_opt_in.unwrap_or(true);

    // Fail closed before touching primary document rows when the active persona lacks read rights.
    if !snapshot.has_effective_ability("doc.primary.read") {
        let decision = evaluate_basis_access(
            &snapshot,
            epoch_before,
            &BasisAccessRequest {
                target_org_id: ctx.org_id.clone(),
                target_direction_id: None,
                document_id: parsed.doc_id.as_str().to_owned(),
                summary_amount_available: summary_available,
            },
        );
        return Ok(cleared_basis_value(&decision));
    }

    let org_id = ctx.org_id.clone();
    let doc_id = parsed.doc_id.clone();
    let read_err = |e: aifina_store_sqlite::standalone_db_opener::SqliteOpenError| {
        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
    };
    let header = host
        .with_tenant_reader(ctx, read_err, move |conn, _ctx| {
            let mut stmt = conn
                .prepare("SELECT org_id, direction_id FROM doc_header WHERE org_id = ?1 AND id = ?2 LIMIT 1")
                .map_err(|e| ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()))?;
            let mut rows = stmt
                .query(aifina_store_sqlite::rusqlite::params![org_id.as_str(), doc_id.as_str()])
                .map_err(|e| ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()))?;
            match rows
                .next()
                .map_err(|e| ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()))?
            {
                Some(row) => {
                    let row_org: String = row.get(0).map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                    })?;
                    let row_dir: Option<String> = row.get(1).map_err(|e| {
                        ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                    })?;
                    Ok(Some((row_org, row_dir)))
                }
                None => Ok(None),
            }
        })
        .await
        .map_err(problem_from_core)?;

    let Some((row_org, row_dir)) = header else {
        return Ok(cleared_basis_value(&uniform_unavailable_decision(
            &snapshot,
            epoch_before,
            summary_available,
        )));
    };
    let target_org_id = OrgId::parse(&row_org).map_err(|e| {
        problem_from_core(ProblemDetails::from_code(
            "aifina.infra.corrupt_row",
            e.to_string(),
        ))
    })?;
    let decision = evaluate_basis_access(
        &snapshot,
        epoch_before,
        &BasisAccessRequest {
            target_org_id,
            target_direction_id: row_dir,
            document_id: parsed.doc_id.as_str().to_owned(),
            summary_amount_available: summary_available,
        },
    );
    if !decision.allowed {
        let safe_decision = if matches!(
            decision.reason,
            Some(BasisDenialReason::DirectionHidden | BasisDenialReason::OrganizationMismatch)
        ) {
            uniform_unavailable_decision(&snapshot, epoch_before, summary_available)
        } else {
            decision
        };
        return Ok(cleared_basis_value(&safe_decision));
    }

    let mut effective_ctx = ctx.clone();
    effective_ctx.active_role_id = snapshot.active_persona.as_str().to_owned();
    effective_ctx.visible_direction_ids = snapshot.direction_scope.join(",");
    effective_ctx.policy_epoch = epoch_before;
    let loaded = crate::adapters::NativeSemanticQuery(host.clone())
        .execute(
            &effective_ctx,
            QueryRequest {
                view_key: aifina_docs::commands::GET.into(),
                filters: json!({ "id": parsed.doc_id.as_str() }),
                cursor: None,
                limit: 1,
            },
        )
        .await;
    let Ok(page) = loaded else {
        return Ok(cleared_basis_value(&uniform_unavailable_decision(
            &snapshot,
            epoch_before,
            summary_available,
        )));
    };

    before_finalize();

    // Post-read 0-TTL check: drop the loaded document if role, scope, org, or epoch changed.
    let state_after = read_authority_state(authority)?;
    if state_after != state_before {
        return Ok(cleared_basis_value(&stale_epoch_decision(state_after.0)));
    }

    // Enforce mandatory read audit before releasing document contents (fail closed on failure).
    if decision.audit_read_required
        && record_basis_read_audit(host, &effective_ctx, &snapshot, &parsed.doc_id)
            .await
            .is_err()
    {
        return Ok(cleared_basis_value(&audit_failed_decision(state_after.0)));
    }

    let state_final = read_authority_state(authority)?;
    if state_final != state_before {
        return Ok(cleared_basis_value(&stale_epoch_decision(state_final.0)));
    }

    Ok(json!({
        "decision": decision,
        "document": page.data,
        "hints": [],
        "searchData": [],
        "signatures": [],
        "cleared": false
    }))
}

impl LocalCoreEngine {
    pub(super) async fn persona_screen(
        &self,
        schema_id: &str,
    ) -> Result<Option<String>, ProblemDetailsDto> {
        let (key, term) = schema_id.split_once('?').unwrap_or((schema_id, ""));
        if key == "onboarding.profile" {
            return canonicalize_jcs_string(
                &super::onboarding::profile().map_err(problem_from_core)?,
            )
            .map(Some)
            .map_err(crate::grid_session::invalid);
        }
        if key == "studio.shell" {
            use aifina_studio::adapters::persona::destination;
            return canonicalize_jcs_string(&serde_json::json!({"active":destination("owner"),
                "destinations":[destination("owner"),destination("chief_accountant")]}))
            .map(Some)
            .map_err(crate::grid_session::invalid);
        }
        if key == super::palette_search::PALETTE_V1_SCREEN_KEY {
            let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
            let now_secs = jiff::Timestamp::now().as_second();
            let value = super::palette_search::resolve_local_palette_v1(
                &self.host,
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                term,
                now_secs,
                Some(&self.palette_db_guard),
            )
            .await?;
            return canonicalize_jcs_string(&value)
                .map(Some)
                .map_err(crate::grid_session::invalid);
        }
        if key == BASIS_SCREEN_KEY {
            let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
            let now_secs = jiff::Timestamp::now().as_second();
            let value = resolve_basis_transition(
                &self.host,
                &ctx,
                &self.basis_authority,
                term,
                now_secs,
                || {},
            )
            .await?;
            return canonicalize_jcs_string(&value)
                .map(Some)
                .map_err(crate::grid_session::invalid);
        }
        if matches!(
            key,
            "analytics.month_close_copilot"
                | "analytics.cfo_whatif"
                | "studio.owner_cockpit"
                | "studio.chief_workbench"
                | "studio.palette"
                | "studio.journal"
        ) {
            let ctx = self.local_tenant_context(CommandReceiptId::generate())?;
            let today = jiff::Timestamp::now()
                .to_zoned(jiff::tz::TimeZone::UTC)
                .date();
            let day = aifina_core::BusinessDate::parse(&today.to_string())
                .map_err(crate::grid_session::invalid)?;
            let persona_mask = match key {
                "studio.owner_cockpit" | "analytics.cfo_whatif" => {
                    aifina_authz::PersonaId::Owner.spec().ability_mask
                }
                _ => aifina_authz::PersonaId::ChiefAccountant.spec().ability_mask,
            };
            let result = aifina_studio::adapters::persona::resolve(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                key,
                term,
                day,
                |ability| {
                    ctx.active_role_id == "standalone_owner"
                        && aifina_authz::lookup_ability(ability)
                            .is_some_and(|spec| persona_mask.contains_bit(spec.bit_index))
                },
            )
            .await
            .map_err(problem_from_core)?;
            if matches!(key, "studio.owner_cockpit" | "studio.chief_workbench") {
                let profile = super::onboarding::profile().map_err(problem_from_core)?;
                let words: Vec<String> = serde_json::from_value(profile["lexicalMap"].clone())
                    .map_err(crate::grid_session::invalid)?;
                result
                    .check_ux(
                        if key == "studio.owner_cockpit" {
                            "owner"
                        } else {
                            "chief_accountant"
                        },
                        &words,
                    )
                    .map_err(problem_from_core)?;
            }
            return canonicalize_jcs_string(&result)
                .map(Some)
                .map_err(crate::grid_session::invalid);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::journal_host::initialize;

    type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

    async fn seed_basis_doc(
        host: &SqliteLifecycleHost,
        org: &OrgId,
        doc_id: &str,
        dir_id: &str,
        number: &str,
        gross: i64,
    ) -> Check {
        let tx = host.begin_immediate_write().await?;
        {
            let db = tx.conn()?;
            db.execute(
                "INSERT OR IGNORE INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
                 VALUES(?1,1,'Basis Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
                [org.as_str()],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
                 VALUES('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1)",
                [],
            )?;
            db.execute(
                "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
                 VALUES(?1,?2,1,?2,?2,1,'/')",
                aifina_store_sqlite::rusqlite::params![org.as_str(), dir_id],
            )?;
            db.execute(
                "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,direction_id)
                 VALUES(?1,?2,1,'upd_503',?3,1,'2026-12-21','POSTED','RUB',?4,0,'manual','{}',1,'operator',1,?5)",
                aifina_store_sqlite::rusqlite::params![doc_id, org.as_str(), number, gross, dir_id],
            )?;
            db.execute(
                "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
                 VALUES(?1,?2,'UPD_503','2026-12-21','2026-12-21','RUB',2,?3,0,?3)",
                aifina_store_sqlite::rusqlite::params![org.as_str(), doc_id, gross],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    async fn fetch_basis(
        core: &crate::frb_generated::RustOpaque<crate::api::AifinaLocalCore>,
        query: &str,
    ) -> Check<Value> {
        let wire = crate::api::fetch_ui_schema_v2(core, format!("{BASIS_SCREEN_KEY}?{query}"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        Ok(serde_json::from_str(&wire)?)
    }

    async fn audit_row_count(host: &SqliteLifecycleHost, org: &OrgId, doc_id: &str) -> Check<i64> {
        let org_s = org.as_str().to_owned();
        let doc_s = doc_id.to_owned();
        let tx = host.begin_immediate_write().await?;
        let count: i64 = tx.conn()?.query_row(
            "SELECT COUNT(*) FROM authz_read_audit WHERE org_id = ?1 AND resource_id = ?2 AND channel = 'local_bridge'",
            aifina_store_sqlite::rusqlite::params![org_s, doc_s],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(count)
    }

    #[tokio::test]
    async fn basis_transition_enforces_live_authority_uniform_denial_and_audit() -> Check {
        let (_root, _db, _seal, org, init) = initialize().await?;
        let doc_open = "doc_01J00000000000000000000011";
        let doc_hidden = "doc_01J00000000000000000000012";
        let doc_missing = "doc_01J00000000000000000000088";
        let doc_other_org = "doc_01J00000000000000000000099";
        let dir_open = "dir_01J00000000000000000000001";
        let dir_closed = "dir_01J00000000000000000000002";
        let other_org = OrgId::parse("org_01J00000000000000000000099")?;

        seed_basis_doc(
            &init.core.engine.host,
            &org,
            doc_open,
            dir_open,
            "SUP-OPEN-180",
            18_000_000,
        )
        .await?;
        seed_basis_doc(
            &init.core.engine.host,
            &org,
            doc_hidden,
            dir_closed,
            "SUP-SECRET-360",
            36_000_000,
        )
        .await?;
        seed_basis_doc(
            &init.core.engine.host,
            &other_org,
            doc_other_org,
            dir_open,
            "SUP-OTHER-ORG",
            5_000_000,
        )
        .await?;

        let now = jiff::Timestamp::now().as_second();
        let authority = &init.core.engine.basis_authority;
        let ctx = init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())
            .map_err(|e| format!("{e:?}"))?;

        // 1. Standalone desktop owner profile maps to PersonaId::Owner (never elevates to
        //    ChiefAccountant), so opening a primary basis document is denied while summary
        //    remains available.
        let standalone_val = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        assert_eq!(standalone_val["cleared"], json!(true));
        assert_eq!(standalone_val["document"], Value::Null);
        assert_eq!(standalone_val["decision"]["allowed"], json!(false));
        assert_eq!(
            standalone_val["decision"]["reason"],
            json!("missing_primary_read")
        );
        assert_eq!(standalone_val["decision"]["retainSummary"], json!(true));
        assert_eq!(
            standalone_val["decision"]["nextStep"],
            json!("return_to_summary_with_contact")
        );
        let standalone_wire = canonicalize_jcs_string(&standalone_val)?;
        assert!(!standalone_wire.contains("SUP-OPEN-180"));
        assert!(!standalone_wire.contains("18000000"));

        // Explicit ChiefAccountant switch opens doc_open via fetch_ui_schema_v2 and matches the
        // legacy NativeSemanticQuery read on the same input (rollback parity).
        authority.write().map_err(|_| "poison")?.switch_role(
            "chief_accountant",
            vec!["*".to_owned()],
            Some(("builtin.chief_accountant", None)),
            now,
        )?;
        let local_val = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        let legacy_page = crate::adapters::NativeSemanticQuery(init.core.engine.host.clone())
            .execute(
                &ctx,
                QueryRequest {
                    view_key: aifina_docs::commands::GET.into(),
                    filters: json!({ "id": doc_open }),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?;
        assert_eq!(local_val["cleared"], json!(false));
        assert_eq!(local_val["decision"]["allowed"], json!(true));
        assert_eq!(local_val["decision"]["nextStep"], json!("open_document"));
        assert_eq!(
            canonicalize_jcs_string(&local_val["document"])?,
            canonicalize_jcs_string(&legacy_page.data)?
        );

        // 2. Switch authoritative role to base Owner via fetch_ui_schema_v2 (L12B-01 + L12B-02).
        authority.write().map_err(|_| "poison")?.switch_role(
            "owner",
            vec!["*".to_owned()],
            Some(("builtin.owner", None)),
            now,
        )?;
        // Missing summaryAvailable uses server-side summary ability (Owner has report.mgmt.read).
        let owner_val = fetch_basis(&init.core, &format!("docId={doc_hidden}")).await?;
        assert_eq!(owner_val["cleared"], json!(true));
        assert_eq!(owner_val["document"], Value::Null);
        assert_eq!(
            owner_val["decision"]["reason"],
            json!("missing_primary_read")
        );
        assert_eq!(owner_val["decision"]["retainSummary"], json!(true));
        assert_eq!(
            owner_val["decision"]["nextStep"],
            json!("return_to_summary_with_contact")
        );
        let owner_wire = canonicalize_jcs_string(&owner_val)?;
        assert!(!owner_wire.contains("SUP-SECRET-360"));
        assert!(!owner_wire.contains("36000000"));
        assert!(!owner_wire.contains(dir_closed));

        // Explicit summaryAvailable=false lets caller opt out without offering summary return.
        let owner_no_sum = fetch_basis(
            &init.core,
            &format!("docId={doc_hidden}&summaryAvailable=false"),
        )
        .await?;
        assert_eq!(owner_no_sum["decision"]["retainSummary"], json!(false));
        assert_eq!(
            owner_no_sum["decision"]["nextStep"],
            json!("clear_and_reevaluate_role")
        );

        // 3. Role without summary rights (org_admin) cannot spoof summaryAvailable=true (L12B-02).
        authority.write().map_err(|_| "poison")?.switch_role(
            "org_admin",
            vec!["*".to_owned()],
            Some(("builtin.org_admin", None)),
            now,
        )?;
        for q in [
            format!("docId={doc_open}"),
            format!("docId={doc_open}&summaryAvailable=true"),
        ] {
            let admin_val = fetch_basis(&init.core, &q).await?;
            assert_eq!(admin_val["cleared"], json!(true));
            assert_eq!(admin_val["decision"]["retainSummary"], json!(false));
            assert_eq!(
                admin_val["decision"]["nextStep"],
                json!("clear_and_reevaluate_role")
            );
        }

        // Revoking summary role clears panel even when caller passes summaryAvailable=true.
        authority.write().map_err(|_| "poison")?.switch_role(
            "owner",
            vec!["*".to_owned()],
            None,
            now,
        )?;
        authority
            .write()
            .map_err(|_| "poison")?
            .revoke_role("builtin.owner");
        let revoked_sum = fetch_basis(
            &init.core,
            &format!("docId={doc_open}&summaryAvailable=true"),
        )
        .await?;
        assert_eq!(revoked_sum["cleared"], json!(true));
        assert_eq!(revoked_sum["decision"]["retainSummary"], json!(false));
        assert_eq!(
            revoked_sum["decision"]["nextStep"],
            json!("clear_and_reevaluate_role")
        );

        // 4. Scoped ChiefAccountant: dir_open allowed (restricted), while hidden, missing, and
        //    foreign-org documents produce BYTE-FOR-BYTE IDENTICAL denials (L12B-03).
        authority.write().map_err(|_| "poison")?.switch_role(
            "chief_accountant",
            vec![dir_open.to_owned()],
            Some(("builtin.chief_accountant", None)),
            now,
        )?;
        let open_val = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        assert_eq!(open_val["cleared"], json!(false));
        assert_eq!(open_val["decision"]["allowed"], json!(true));
        assert_eq!(open_val["decision"]["summaryIsRestricted"], json!(true));
        assert_eq!(open_val["document"]["header"]["id"], json!(doc_open));

        let hidden_wire = canonicalize_jcs_string(
            &fetch_basis(&init.core, &format!("docId={doc_hidden}")).await?,
        )?;
        let missing_wire = canonicalize_jcs_string(
            &fetch_basis(&init.core, &format!("docId={doc_missing}")).await?,
        )?;
        let foreign_wire = canonicalize_jcs_string(
            &fetch_basis(&init.core, &format!("docId={doc_other_org}")).await?,
        )?;
        assert_eq!(hidden_wire, missing_wire);
        assert_eq!(hidden_wire, foreign_wire);
        assert!(!hidden_wire.contains("SUP-SECRET-360"));
        assert!(!hidden_wire.contains("36000000"));
        assert!(!hidden_wire.contains(dir_closed));
        assert!(!hidden_wire.contains("direction_hidden"));
        assert!(!hidden_wire.contains("organization_mismatch"));

        // 5. Mid-flight revocation mutating the REAL LocalBasisAuthority drops loaded document (L12B-01).
        let race_val = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            authority,
            &format!("docId={doc_open}"),
            now,
            || {
                if let Ok(mut g) = authority.write() {
                    g.revoke_role("builtin.chief_accountant");
                }
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(race_val["cleared"], json!(true));
        assert_eq!(race_val["document"], Value::Null);
        assert_eq!(race_val["hints"], json!([]));
        assert_eq!(race_val["searchData"], json!([]));
        assert_eq!(race_val["signatures"], json!([]));
        assert_eq!(race_val["decision"]["reason"], json!("policy_epoch_stale"));
        assert_eq!(
            race_val["decision"]["nextStep"],
            json!("clear_and_reevaluate_role")
        );
        assert!(!canonicalize_jcs_string(&race_val)?.contains("18000000"));

        // 6. Revocation before read via fetch_ui_schema_v2 keeps document cleared (L12B-01).
        let after_revoke = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        assert_eq!(after_revoke["cleared"], json!(true));
        assert_eq!(after_revoke["document"], Value::Null);

        // 7. ExternalAuditor requires durable authz_read_audit before disclosure (L12B-04).
        authority.write().map_err(|_| "poison")?.switch_role(
            "external_auditor",
            vec!["*".to_owned()],
            Some(("builtin.auditor", Some(now + 86_400))),
            now,
        )?;
        let aud_ok = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        assert_eq!(aud_ok["cleared"], json!(false));
        assert_eq!(aud_ok["decision"]["allowed"], json!(true));
        assert_eq!(aud_ok["decision"]["auditReadRequired"], json!(true));
        assert_eq!(aud_ok["document"]["header"]["id"], json!(doc_open));
        assert_eq!(
            audit_row_count(&init.core.engine.host, &org, doc_open).await?,
            1
        );

        // Fail closed when mandatory audit write cannot complete.
        let tx = init.core.engine.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(
            "CREATE TRIGGER trg_fail_basis_audit BEFORE INSERT ON authz_read_audit \
             BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END;",
        )?;
        tx.commit()?;
        let aud_fail = fetch_basis(&init.core, &format!("docId={doc_open}")).await?;
        assert_eq!(aud_fail["cleared"], json!(true));
        assert_eq!(aud_fail["document"], Value::Null);
        assert_eq!(aud_fail["decision"]["allowed"], json!(false));
        assert_eq!(aud_fail["decision"]["auditReadRequired"], json!(true));
        assert_eq!(aud_fail["decision"]["retainSummary"], json!(false));
        assert!(!canonicalize_jcs_string(&aud_fail)?.contains("18000000"));
        assert_eq!(
            audit_row_count(&init.core.engine.host, &org, doc_open).await?,
            1
        );

        // 8. Privilege-escalation query params are rejected before any read.
        for bad_query in [
            format!("docId={doc_open}&role=chief_accountant"),
            format!("docId={doc_open}&org_id={}", other_org.as_str()),
            format!("docId={doc_open}&visibleDirectionIds=*"),
            "docId=not-a-ulid".to_owned(),
            "summaryAvailable=maybe".to_owned(),
        ] {
            let err = crate::api::fetch_ui_schema_v2(
                &init.core,
                format!("{BASIS_SCREEN_KEY}?{bad_query}"),
            )
            .await
            .err()
            .ok_or("expected query rejection")?;
            assert!(
                matches!(err.status, 400 | 422),
                "unexpected status for `{bad_query}`: {err:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn standalone_owner_separates_owner_and_chief_masks() -> Check {
        let (_root, _db, _seal, org, init) = initialize().await?;
        let doc_id = "doc_01J00000000000000000000021";
        let dir_id = "dir_01J00000000000000000000001";
        seed_basis_doc(
            &init.core.engine.host,
            &org,
            doc_id,
            dir_id,
            "OWNER-HIDDEN-21",
            18_000_000,
        )
        .await?;

        let now = jiff::Timestamp::now().as_second();
        // 1. Default standalone_owner compiled through real LocalBasisAuthority is strictly Owner.
        let (snapshot_opt, _state) = init
            .core
            .engine
            .basis_authority
            .read()
            .map_err(|_| "poison")?
            .compile_snapshot_and_state(now)
            .map_err(|e| format!("{e:?}"))?;
        let snapshot = snapshot_opt.ok_or("expected standalone_owner snapshot")?;
        assert_eq!(snapshot.active_persona, PersonaId::Owner);
        assert!(snapshot.has_effective_ability("treasury.calendar.read"));
        assert!(snapshot.has_effective_ability("report.mgmt.read"));
        assert!(!snapshot.has_effective_ability("doc.primary.read"));
        assert!(!snapshot.has_effective_ability("doc.primary.draft"));
        assert!(!snapshot.has_effective_ability("doc.primary.post"));

        // 2. Real LocalCoreEngine::fetch_ui_schema_v2 denies studio.basis_document for standalone_owner
        //    without leaking primary document fields (no silent ChiefAccountant escalation).
        let denied_wire = init
            .core
            .engine
            .fetch_ui_schema_v2(&format!("{BASIS_SCREEN_KEY}?docId={doc_id}"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let denied: Value = serde_json::from_str(&denied_wire)?;
        assert_eq!(denied["cleared"], json!(true));
        assert_eq!(denied["document"], Value::Null);
        assert_eq!(denied["decision"]["allowed"], json!(false));
        assert_eq!(denied["decision"]["reason"], json!("missing_primary_read"));
        assert_eq!(denied["decision"]["retainSummary"], json!(true));
        assert!(!denied_wire.contains("OWNER-HIDDEN-21"));
        assert!(!denied_wire.contains("18000000"));

        // 3. Explicit switch to chief_accountant through real LocalBasisAuthority grants doc.primary.read.
        init.core
            .engine
            .basis_authority
            .write()
            .map_err(|_| "poison")?
            .switch_role(
                "chief_accountant",
                vec!["*".to_owned()],
                Some(("builtin.chief_accountant", None)),
                now,
            )?;
        let (chief_snap_opt, _) = init
            .core
            .engine
            .basis_authority
            .read()
            .map_err(|_| "poison")?
            .compile_snapshot_and_state(now)
            .map_err(|e| format!("{e:?}"))?;
        let chief_snap = chief_snap_opt.ok_or("expected chief_accountant snapshot")?;
        assert_eq!(chief_snap.active_persona, PersonaId::ChiefAccountant);
        assert!(chief_snap.has_effective_ability("doc.primary.read"));
        assert!(!chief_snap.has_effective_ability("bank.draft.push_signed"));

        let allowed_wire = init
            .core
            .engine
            .fetch_ui_schema_v2(&format!("{BASIS_SCREEN_KEY}?docId={doc_id}"))
            .await
            .map_err(|e| format!("{e:?}"))?;
        let allowed: Value = serde_json::from_str(&allowed_wire)?;
        assert_eq!(allowed["cleared"], json!(false));
        assert_eq!(allowed["decision"]["allowed"], json!(true));
        assert_eq!(allowed["document"]["header"]["id"], json!(doc_id));
        Ok(())
    }
}
