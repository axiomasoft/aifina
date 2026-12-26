use super::{LocalCoreEngine, problem_from_core};
use crate::api::ProblemDetailsDto;
use aifina_authz::{
    BasisAccessDecision, BasisAccessRequest, BasisAccessStep, BasisDenialReason,
    BoundaryFreePayloadValidator, PersonaId, PersonaRoleRegistry, SubjectSnapshot,
    UserRoleAssignment, evaluate_basis_access,
};
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const BASIS_SCREEN_KEY: &str = "studio.basis_document";

struct BasisQuery {
    doc_id: DocumentId,
    summary_available: bool,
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
    let mut summary_available = true;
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
            "summaryAvailable" => {
                summary_available = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err(invalid_basis("summaryAvailable must be true or false")),
                };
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
        summary_available,
        expected_policy_epoch,
    })
}

fn scope_from_ctx(ctx: &TenantCtx) -> Vec<String> {
    ctx.visible_direction_ids
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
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

fn missing_doc_decision(verified_rules_version: u64) -> BasisAccessDecision {
    BasisAccessDecision {
        allowed: false,
        document_id: None,
        reason: Some(BasisDenialReason::OrganizationMismatch),
        explanation: Some(
            "Документ недоступен в текущей организации. Проверьте выбранную компанию или роль."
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

fn compile_local_basis_snapshot(
    ctx: &TenantCtx,
    now_secs: i64,
) -> Result<(SubjectSnapshot, u64), ProblemDetailsDto> {
    // Only the separate standalone local desktop profile receives primary-document read rights;
    // every other role is compiled strictly from its own persona without automatic elevation.
    let persona = if ctx.active_role_id == "standalone_owner" {
        PersonaId::ChiefAccountant
    } else {
        PersonaId::parse(&ctx.active_role_id).ok_or_else(|| {
            problem_from_core(
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "role is not permitted to evaluate basis document access",
                )
                .with_status(403),
            )
        })?
    };
    let mut registry = PersonaRoleRegistry::with_seeded_builtins();
    registry
        .grant_role_to_user(
            UserRoleAssignment {
                id: format!("asn_local_{}", ctx.actor_id.as_str()),
                org_id: ctx.org_id.clone(),
                user_id: ctx.actor_id.as_str().to_owned(),
                role_id: persona.builtin_role_key().to_owned(),
                valid_from_secs: now_secs.saturating_sub(1),
                valid_to_secs: None,
                granted_by: ctx.actor_id.as_str().to_owned(),
                grant_reason: "local_basis_evaluation".to_owned(),
            },
            |_| Ok(()),
        )
        .map_err(problem_from_core)?;
    let rules_version = ctx.policy_epoch;
    let mut snapshot = SubjectSnapshot::compile(
        &registry,
        &ctx.org_id,
        ctx.actor_id.as_str(),
        ctx.actor_kind,
        false,
        persona,
        scope_from_ctx(ctx),
        BTreeSet::new(),
        now_secs,
    )
    .map_err(problem_from_core)?;
    snapshot.rules_version = rules_version;
    Ok((snapshot, rules_version))
}

async fn resolve_basis_transition(
    host: &std::sync::Arc<SqliteLifecycleHost>,
    ctx: &TenantCtx,
    snapshot: &SubjectSnapshot,
    rules_version: impl Fn() -> u64,
    raw_query: &str,
) -> Result<Value, ProblemDetailsDto> {
    let parsed = parse_basis_query(raw_query)?;
    let epoch_before = rules_version();
    if parsed
        .expected_policy_epoch
        .is_some_and(|expected| expected != epoch_before)
        || snapshot.rules_version != epoch_before
    {
        return Ok(cleared_basis_value(&stale_epoch_decision(epoch_before)));
    }
    if snapshot.org_id != ctx.org_id {
        return Ok(cleared_basis_value(&missing_doc_decision(epoch_before)));
    }
    // Fail closed before touching primary document rows when the active persona lacks read rights.
    if !snapshot.has_effective_ability("doc.primary.read") {
        let decision = evaluate_basis_access(
            snapshot,
            epoch_before,
            &BasisAccessRequest {
                target_org_id: ctx.org_id.clone(),
                target_direction_id: None,
                document_id: parsed.doc_id.as_str().to_owned(),
                summary_amount_available: parsed.summary_available,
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
        return Ok(cleared_basis_value(&missing_doc_decision(epoch_before)));
    };
    let target_org_id = OrgId::parse(&row_org).map_err(|e| {
        problem_from_core(ProblemDetails::from_code(
            "aifina.infra.corrupt_row",
            e.to_string(),
        ))
    })?;
    let decision = evaluate_basis_access(
        snapshot,
        epoch_before,
        &BasisAccessRequest {
            target_org_id,
            target_direction_id: row_dir,
            document_id: parsed.doc_id.as_str().to_owned(),
            summary_amount_available: parsed.summary_available,
        },
    );
    if !decision.allowed {
        return Ok(cleared_basis_value(&decision));
    }

    let loaded = crate::adapters::NativeSemanticQuery(host.clone())
        .execute(
            ctx,
            QueryRequest {
                view_key: aifina_docs::commands::GET.into(),
                filters: json!({ "id": parsed.doc_id.as_str() }),
                cursor: None,
                limit: 1,
            },
        )
        .await;
    let Ok(page) = loaded else {
        return Ok(cleared_basis_value(&missing_doc_decision(epoch_before)));
    };
    // Post-read 0-TTL check: drop the loaded document if access was revoked mid-flight.
    let epoch_after = rules_version();
    if epoch_after != epoch_before || snapshot.rules_version != epoch_after {
        return Ok(cleared_basis_value(&stale_epoch_decision(epoch_after)));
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
            let (snapshot, rules_version) = compile_local_basis_snapshot(&ctx, now_secs)?;
            let value =
                resolve_basis_transition(&self.host, &ctx, &snapshot, || rules_version, term)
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
            let result = aifina_studio::adapters::persona::resolve(
                &crate::adapters::NativeSemanticQuery(self.host.clone()),
                &ctx,
                key,
                term,
                day,
                |_| ctx.active_role_id == "standalone_owner",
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
    use std::cell::Cell;

    use super::*;
    use crate::core::journal_host::initialize;
    use aifina_core::ActorKind;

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

    fn snapshot_for(
        reg: &PersonaRoleRegistry,
        ctx: &TenantCtx,
        persona: PersonaId,
        now: i64,
    ) -> Check<SubjectSnapshot> {
        Ok(SubjectSnapshot::compile(
            reg,
            &ctx.org_id,
            ctx.actor_id.as_str(),
            ActorKind::Human,
            false,
            persona,
            scope_from_ctx(ctx),
            BTreeSet::new(),
            now,
        )?)
    }

    #[tokio::test]
    async fn basis_transition_blocks_owner_hidden_dir_foreign_org_and_revocation() -> Check {
        let (_root, _db, _seal, org, init) = initialize().await?;
        let doc_open = "doc_01J00000000000000000000011";
        let doc_hidden = "doc_01J00000000000000000000012";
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
        let mut ctx = init
            .core
            .engine
            .local_tenant_context(CommandReceiptId::generate())
            .map_err(|e| format!("{e:?}"))?;
        let mut reg = PersonaRoleRegistry::with_seeded_builtins();
        for (id, role) in [
            ("g_owner", "builtin.owner"),
            ("g_chief", "builtin.chief_accountant"),
        ] {
            reg.grant_role_to_user(
                UserRoleAssignment {
                    id: id.to_owned(),
                    org_id: org.clone(),
                    user_id: ctx.actor_id.as_str().to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: None,
                    granted_by: "usr_admin".to_owned(),
                    grant_reason: "basis_test".to_owned(),
                },
                |_| Ok(()),
            )?;
        }

        // 1. Base owner denied without leaking document fields or direction IDs.
        let owner_snap = snapshot_for(&reg, &ctx, PersonaId::Owner, now)?;
        let owner_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &owner_snap,
            || reg.rules_version(&org),
            &format!("docId={doc_hidden}&summaryAvailable=true"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(owner_res["cleared"], json!(true));
        assert_eq!(owner_res["document"], Value::Null);
        assert_eq!(
            owner_res["decision"]["reason"],
            json!("missing_primary_read")
        );
        assert_eq!(
            owner_res["decision"]["nextStep"],
            json!("return_to_summary_with_contact")
        );
        assert_eq!(owner_res["decision"]["retainSummary"], json!(true));
        let owner_wire = canonicalize_jcs_string(&owner_res)?;
        assert!(!owner_wire.contains("SUP-SECRET-360"));
        assert!(!owner_wire.contains("36000000"));
        assert!(!owner_wire.contains(dir_closed));

        // 2. Separate local desktop profile opens the document through fetch_ui_schema_v2.
        let local_wire = crate::api::fetch_ui_schema_v2(
            &init.core,
            format!("{BASIS_SCREEN_KEY}?docId={doc_open}"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        let local_val: Value = serde_json::from_str(&local_wire)?;
        assert_eq!(local_val["cleared"], json!(false));
        assert_eq!(local_val["decision"]["allowed"], json!(true));
        assert_eq!(local_val["decision"]["nextStep"], json!("open_document"));
        assert_eq!(local_val["document"]["header"]["id"], json!(doc_open));
        assert_eq!(
            local_val["document"]["header"]["totals"]["gross"]["minor"],
            json!("18000000")
        );

        // 3. Partial direction scope allows dir_open (marked restricted) and blocks dir_closed.
        ctx.visible_direction_ids = dir_open.to_owned();
        let scoped_chief = snapshot_for(&reg, &ctx, PersonaId::ChiefAccountant, now)?;
        let open_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &scoped_chief,
            || reg.rules_version(&org),
            &format!("docId={doc_open}"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(open_res["cleared"], json!(false));
        assert_eq!(open_res["decision"]["allowed"], json!(true));
        assert_eq!(open_res["decision"]["summaryIsRestricted"], json!(true));
        assert_eq!(open_res["document"]["header"]["id"], json!(doc_open));

        let closed_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &scoped_chief,
            || reg.rules_version(&org),
            &format!("docId={doc_hidden}&summaryAvailable=true"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(closed_res["cleared"], json!(true));
        assert_eq!(closed_res["document"], Value::Null);
        assert_eq!(closed_res["decision"]["reason"], json!("direction_hidden"));
        assert_eq!(closed_res["decision"]["summaryIsRestricted"], json!(true));
        let closed_wire = canonicalize_jcs_string(&closed_res)?;
        assert!(!closed_wire.contains("SUP-SECRET-360"));
        assert!(!closed_wire.contains("36000000"));
        assert!(!closed_wire.contains(dir_closed));

        // 4. Foreign-org document is hidden without revealing existence.
        let foreign_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &scoped_chief,
            || reg.rules_version(&org),
            &format!("docId={doc_other_org}"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(foreign_res["cleared"], json!(true));
        assert_eq!(foreign_res["document"], Value::Null);
        assert_eq!(
            foreign_res["decision"]["reason"],
            json!("organization_mismatch")
        );
        assert_eq!(foreign_res["decision"]["retainSummary"], json!(false));

        // 5. Mid-flight revocation (post-read epoch bump) drops the loaded document completely.
        let calls = Cell::new(0u64);
        let base_rv = reg.rules_version(&org);
        let race_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &scoped_chief,
            || {
                let n = calls.get();
                calls.set(n + 1);
                if n == 0 { base_rv } else { base_rv + 1 }
            },
            &format!("docId={doc_open}"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(race_res["cleared"], json!(true));
        assert_eq!(race_res["document"], Value::Null);
        assert_eq!(race_res["hints"], json!([]));
        assert_eq!(race_res["searchData"], json!([]));
        assert_eq!(race_res["signatures"], json!([]));
        assert_eq!(race_res["decision"]["reason"], json!("policy_epoch_stale"));
        assert_eq!(
            race_res["decision"]["nextStep"],
            json!("clear_and_reevaluate_role")
        );
        assert!(!canonicalize_jcs_string(&race_res)?.contains("18000000"));

        // 6. Revocation before read and stale expectedPolicyEpoch also clear immediately.
        let revoked_rv =
            reg.revoke_user_role(&org, ctx.actor_id.as_str(), "builtin.chief_accountant");
        let revoked_res = resolve_basis_transition(
            &init.core.engine.host,
            &ctx,
            &scoped_chief,
            || revoked_rv,
            &format!("docId={doc_open}"),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(revoked_res["cleared"], json!(true));
        assert_eq!(revoked_res["document"], Value::Null);
        assert_eq!(
            revoked_res["decision"]["reason"],
            json!("policy_epoch_stale")
        );

        // 7. Privilege-escalation query params are rejected before any read.
        for bad_query in [
            format!("docId={doc_open}&role=chief_accountant"),
            format!("docId={doc_open}&org_id={}", other_org.as_str()),
            format!("docId={doc_open}&visibleDirectionIds=*"),
            "docId=not-a-ulid".to_owned(),
            "summaryAvailable=maybe".to_owned(),
        ] {
            let err = resolve_basis_transition(
                &init.core.engine.host,
                &ctx,
                &owner_snap,
                || revoked_rv,
                &bad_query,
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
}
