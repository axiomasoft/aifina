//! Hosted schema contract and authenticated HTTP checks with a local encrypted data plane.
//! No server process or live PG policy claims are made by this target.
#![forbid(unsafe_code)]
use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_schema_gen::primary_doc_tables;
use aifina_store_sqlite::{
    adapters::{apply_data_plane_migrations, tax},
    engines::ocr,
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::{
    document_scenario::Call, edo_delivery_scenario::Res, ocr_attachment_scenario::*,
};
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tower::ServiceExt;
use zeroize::Zeroizing;

#[test]
fn pg_upgrade_orders_composite_parents_and_installs_paired_policies() -> Res {
    let ddl = primary_doc_tables::upgrade_sql(true)?;
    for (table, parents) in [
        ("doc_primary_header", &[("id", "doc_header")][..]),
        ("doc_primary_line", &[("document_id", "doc_primary_header")]),
        (
            "doc_supplier_item_map",
            &[("supplier_party_id", "party_party")],
        ),
        (
            "doc_primary_dedup_idx",
            &[
                ("supplier_party_id", "party_party"),
                ("id", "doc_primary_header"),
            ],
        ),
    ] {
        let (_, tail) = ddl
            .split_once(&format!("CREATE TABLE IF NOT EXISTS public.{table} "))
            .ok_or_else(|| format!("missing {table}"))?;
        let (body, _) = tail.split_once(';').ok_or("DDL statement")?;
        assert!(body.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
        for (field, parent) in parents {
            assert!(body.contains(&format!(
                "FOREIGN KEY (org_id, {field}) REFERENCES {parent} (org_id, id)"
            )));
        }
        assert!(ddl.contains(&format!(
            "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
        )));
    }
    Ok(())
}

struct Host {
    db: SqliteLifecycleHost,
    cas: LocalVaultCasAdapter,
    root: PathBuf,
}

fn failure(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.storage_error", e.to_string()).with_status(500)
}
impl CommandBus for Host {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(cmd.command_key, ocr::INTAKE);
            let input = canonicalize_jcs_string(&cmd.payload).map_err(failure)?;
            let facts = ocr::prepare(&self.cas, &self.root, ctx, &input).await?;
            let tx = self.db.begin_immediate_write().await.map_err(failure)?;
            let raw = tax::command(
                tx.conn().map_err(failure)?,
                ctx,
                &cmd.command_key,
                &serde_json::to_value(facts).map_err(failure)?,
                &cmd.idempotency_key,
                1000,
            )?;
            tx.commit().map_err(failure)?;
            Ok(CommandReceipt {
                cmd_receipt_id: ctx.correlation_id.clone(),
                idempotency_replayed: false,
                status_code: 201,
                data: serde_json::from_str(&raw).map_err(failure)?,
            })
        })
    }
}
impl SemanticQuery for Host {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(q.view_key, ocr::GET);
            let ctx = ctx.clone();
            self.db
                .with_reader(move |db| Ok(tax::query(db, &ctx, &q.view_key, &q.filters, 1000)))
                .await
                .map_err(failure)?
        })
    }
}

async fn request(
    app: &Router,
    call: Option<&Call>,
    id: &str,
    status: u16,
    code: &str,
) -> Res<Value> {
    let req = if let Some(c) = call {
        Request::post("/api/v1/docs/ocr/intake")
            .header("Idempotency-Key", &c.idempotency)
            .header("Content-Type", "application/json")
            .header("Authorization", "Bearer operator")
            .body(Body::from(canonicalize_jcs_bytes(&c.body)?))?
    } else {
        Request::get(format!("/api/v1/docs/ocr/drafts/{id}"))
            .header("Authorization", "Bearer operator")
            .body(Body::empty())?
    };
    let reply = app.clone().oneshot(req).await?;
    let actual = reply.status().as_u16();
    let media = reply.headers()["content-type"].to_str()?.to_owned();
    let raw = reply.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(actual, status, "{body}");
    if !code.is_empty() {
        assert!(media.starts_with("application/problem+json"));
        assert_eq!(body["code"], code);
        assert_eq!(body["status"], status);
    }
    Ok(body)
}

#[tokio::test]
async fn authenticated_intake_and_draft_reject_conflicts_before_side_effects() -> Res {
    let tmp = tempfile::tempdir()?;
    let key = Zeroizing::new([7; 32]);
    let host = Arc::new(Host {
        db: SqliteLifecycleHost::open(
            tmp.path().join("db"),
            &key,
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            1,
        )?,
        cas: LocalVaultCasAdapter::new(tmp.path().join("vault"), key)?,
        root: tmp.path().join("receipts"),
    });
    let ctx = TenantCtx {
        org_id: OrgId::parse(ORG)?,
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
    };
    let tx = host.db.begin_immediate_write().await?;
    apply_data_plane_migrations(tx.conn()?)?;
    tx.conn()?.execute_batch(&seed(&ctx))?;
    tx.conn()?
        .execute_batch(&primary(1, 775, 16, 24400000, 1, "RUB", PAID)?)?;
    tx.commit()?;
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    state.authz.grant_role(
        UserRoleAssignment {
            id: "asn_ocr".into(),
            org_id: ctx.org_id.clone(),
            user_id: ctx.actor_id.to_string(),
            role_id: "builtin.chief_accountant".into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "OCR fixture".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        "operator",
        BearerSession {
            tenant_id: ctx.tenant_id.clone(),
            org_id: ctx.org_id.clone(),
            actor_id: ctx.actor_id.clone(),
            actor_kind: ctx.actor_kind,
            session_id: ctx.session_id.clone(),
            active_role_id: ctx.active_role_id.clone(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    state.command_bus = host.clone();
    state.semantic_query = host.clone();
    let app = build_router(Arc::new(state));
    let first = confirm(
        scan(&host.cas, &host.root, &ctx, "one", PAID, 24400000).await?,
        1,
    );
    let ok = request(&app, Some(&first), "", 201, "").await?;
    let id = ok["data"]["aggregateId"]
        .as_str()
        .ok_or("missing receipt")?;
    check(
        &request(&app, None, id, 200, "").await?["data"],
        PAID,
        false,
    )?;
    request(&app, None, &doc(99), 404, "aifina.resource.not_found").await?;
    let other = confirm(
        scan(&host.cas, &host.root, &ctx, "two", PAID, 24400000).await?,
        1,
    );
    let conflict = request(&app, Some(&other), "", 409, DUP).await?;
    assert_eq!(conflict["detail"], "POSSIBLE_DUPLICATE_HARD_BLOCK");
    let mut wrong = scan(&host.cas, &host.root, &ctx, "one", OTHER, 24400000).await?;
    wrong.idempotency.push_str("-other");
    request(&app, Some(&wrong), "", 422, INVALID).await?;
    let mut forged = scan(&host.cas, &host.root, &ctx, "forged", PAID, 24400000).await?;
    forged.body["evidence"] = json!({"qr":"unsafe"});
    request(&app, Some(&forged), "", 422, INVALID).await?;
    let tx = host.db.begin_immediate_write().await?;
    let counts: (i64, i64, i64, i64) = tx.conn()?.query_row(
        "SELECT
        (SELECT COUNT(*) FROM doc_attachment WHERE org_id=?1),
        (SELECT COUNT(*) FROM doc_draft_entry WHERE org_id=?1 AND source='OCR'),
        (SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1 AND deal_fingerprint_sha256=?2),
        (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1)",
        [ORG, HASH],
        |r| r.try_into(),
    )?;
    assert_eq!(counts, (1, 1, 1, 0));
    tx.commit()?;
    Ok(())
}
