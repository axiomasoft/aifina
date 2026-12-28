//! Live PostgreSQL 19 integration tests for single-org full-archive slicing (I35a, Z92/Z93).
//!
//! Reads `AIFINA_I35A_PG_DSN` (must point to an isolated temporary PostgreSQL 19 instance).

use aifina_docs::archive::org_archive_v1::{
    ArchiveAccessCtx, ExternalLogPosition, OrgArchiveManifestV1,
};
use aifina_store_pg::org_archive_pg::{
    OrgArchiveSliceStore, SliceRequest, SliceState, capture_org_slice_pg19,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

const TENANT: &str = "ten_01J00000000000000000000001";
const ORG_O: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const DOC_1: &str = "doc_01J00000000000000000000001";
const DOC_2: &str = "doc_01J00000000000000000000002";
const DOC_3: &str = "doc_01J00000000000000000000003";
const DOC_B1: &str = "doc_01J00000000000000000000009";
const ART_1: &str = "art_01J00000000000000000000001";
const ART_2: &str = "art_01J00000000000000000000002";
const ART_3: &str = "art_01J00000000000000000000003";
const ART_B1: &str = "art_01J00000000000000000000009";
const RCP_40: &str = "rcp_01J00000000000000000000040";
const RCP_41: &str = "rcp_01J00000000000000000000041";
const OUT_1: &str = "evt_01J00000000000000000000001";
const OUT_B1: &str = "evt_01J00000000000000000000009";

fn access(org: &str, dirs: &str) -> ArchiveAccessCtx {
    ArchiveAccessCtx {
        org_id: org.to_owned(),
        visible_direction_ids: dirs.to_owned(),
        has_full_export_capability: true,
        service_terminated: false,
        grant_revoked: false,
        now_utc: 1_796_600_100,
    }
}

fn slice_req(key: &str, digest_byte: &str, stop_before_publish: bool) -> SliceRequest {
    SliceRequest {
        org_id: ORG_O.to_owned(),
        tenant_id: TENANT.to_owned(),
        placement_epoch: 7,
        delegation_version: 4,
        entitlement_version: 12,
        idempotency_key: key.to_owned(),
        content_digest_hex: digest_byte.repeat(32),
        requested_at_utc: 1_796_600_010,
        expires_at_utc: 1_797_204_810,
        post_termination_auth_ref: Some("e60_auth_01".to_owned()),
        build_revision: "a4b4716c".to_owned(),
        db_schema_version: "2026-12-pg19-v1".to_owned(),
        config_hash: "11".repeat(32),
        period_rules_hash: "22".repeat(32),
        external_log_positions: vec![ExternalLogPosition {
            stream: "edo.outbox".to_owned(),
            position: "12".to_owned(),
        }],
        stop_before_publish,
    }
}

type TestRes<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn setup_schema_and_fixture(su: &PgPool) -> TestRes {
    sqlx::raw_sql(
        r#"
        CREATE SCHEMA IF NOT EXISTS axioma;
        CREATE OR REPLACE FUNCTION axioma.current_org_id() RETURNS TEXT LANGUAGE sql STABLE AS $$
            SELECT NULLIF(current_setting('axioma.org_id', true), '') COLLATE "C";
        $$;
        CREATE ROLE i35a_app LOGIN PASSWORD 'app';
        CREATE TABLE public.sys_tenant_sync_seq (
            org_id TEXT PRIMARY KEY,
            last_commit_seq BIGINT NOT NULL
        );
        CREATE TABLE public.doc_header (
            id TEXT NOT NULL,
            org_id TEXT NOT NULL,
            direction_id TEXT,
            currency TEXT NOT NULL,
            total_minor BIGINT NOT NULL,
            created_at BIGINT NOT NULL,
            PRIMARY KEY (org_id, id)
        );
        CREATE TABLE public.doc_archive_manifest (
            id TEXT NOT NULL,
            org_id TEXT NOT NULL,
            document_id TEXT NOT NULL,
            PRIMARY KEY (org_id, id)
        );
        CREATE TABLE public.doc_archive_artifact (
            id TEXT NOT NULL,
            org_id TEXT NOT NULL,
            manifest_id TEXT NOT NULL,
            blob_ref TEXT NOT NULL,
            filename TEXT NOT NULL,
            artifact_sha256 BYTEA NOT NULL,
            PRIMARY KEY (org_id, id)
        );
        CREATE TABLE public.custody_blob (
            org_id TEXT NOT NULL,
            blob_ref TEXT NOT NULL,
            sha256_hex TEXT NOT NULL,
            content_type TEXT NOT NULL,
            size_bytes BIGINT NOT NULL,
            payload_bytes BYTEA NOT NULL,
            PRIMARY KEY (org_id, blob_ref)
        );
        CREATE TABLE public.sys_outbox (
            event_id TEXT PRIMARY KEY,
            org_id TEXT NOT NULL,
            topic TEXT NOT NULL,
            status TEXT NOT NULL,
            occurred_at_ms BIGINT NOT NULL
        );
        CREATE TABLE public.cmd_receipt (
            id TEXT NOT NULL,
            org_id TEXT NOT NULL,
            created_at BIGINT NOT NULL,
            PRIMARY KEY (org_id, id)
        );
        ALTER TABLE public.sys_tenant_sync_seq ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.sys_tenant_sync_seq FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_seq ON public.sys_tenant_sync_seq USING (org_id = axioma.current_org_id());
        ALTER TABLE public.doc_header ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.doc_header FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_doc ON public.doc_header USING (org_id = axioma.current_org_id());
        ALTER TABLE public.doc_archive_manifest ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.doc_archive_manifest FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_man ON public.doc_archive_manifest USING (org_id = axioma.current_org_id());
        ALTER TABLE public.doc_archive_artifact ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.doc_archive_artifact FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_art ON public.doc_archive_artifact USING (org_id = axioma.current_org_id());
        ALTER TABLE public.custody_blob ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.custody_blob FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_blob ON public.custody_blob USING (org_id = axioma.current_org_id());
        ALTER TABLE public.sys_outbox ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.sys_outbox FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_out ON public.sys_outbox USING (org_id = axioma.current_org_id());
        ALTER TABLE public.cmd_receipt ENABLE ROW LEVEL SECURITY;
        ALTER TABLE public.cmd_receipt FORCE ROW LEVEL SECURITY;
        CREATE POLICY org_iso_rcp ON public.cmd_receipt USING (org_id = axioma.current_org_id());
        GRANT USAGE ON SCHEMA public, axioma TO i35a_app;
        GRANT SELECT ON ALL TABLES IN SCHEMA public TO i35a_app;
        "#,
    )
    .execute(su)
    .await?;

    // Seed Org O at position 40: 2 docs (34050 + 33550 = 67600 RUB), 3 originals, 1 pending outbox.
    sqlx::query("INSERT INTO public.sys_tenant_sync_seq VALUES ($1, 40), ($2, 99)")
        .bind(ORG_O)
        .bind(ORG_B)
        .execute(su)
        .await?;
    for (doc, org, dir, minor) in [
        (DOC_1, ORG_O, "dir_a", 34_050_i64),
        (DOC_2, ORG_O, "dir_b", 33_550_i64),
        (DOC_B1, ORG_B, "dir_x", 500_000_i64),
    ] {
        sqlx::query("INSERT INTO public.doc_header VALUES ($1,$2,$3,'RUB',$4,1796600000000)")
            .bind(doc)
            .bind(org)
            .bind(dir)
            .bind(minor)
            .execute(su)
            .await?;
        sqlx::query("INSERT INTO public.doc_archive_manifest VALUES ($1,$2,$1)")
            .bind(doc)
            .bind(org)
            .execute(su)
            .await?;
    }
    for (art, org, doc, fname, data) in [
        (ART_1, ORG_O, DOC_1, "doc1.xml", b"<d>34050</d>".as_slice()),
        (ART_2, ORG_O, DOC_1, "doc1.sig", b"SIG-DOC1-RAW".as_slice()),
        (ART_3, ORG_O, DOC_2, "doc2.xml", b"<d>33550</d>".as_slice()),
        (ART_B1, ORG_B, DOC_B1, "b.xml", b"<b/>".as_slice()),
    ] {
        let sha_bytes = Sha256::digest(data);
        let sha_hex = hex::encode(sha_bytes);
        let blob_ref = format!("vault://sha256/{sha_hex}");
        sqlx::query("INSERT INTO public.doc_archive_artifact VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(art)
            .bind(org)
            .bind(doc)
            .bind(&blob_ref)
            .bind(fname)
            .bind(sha_bytes.as_slice())
            .execute(su)
            .await?;
        sqlx::query(
            "INSERT INTO public.custody_blob VALUES ($1,$2,$3,'application/octet-stream',$4,$5)",
        )
        .bind(org)
        .bind(&blob_ref)
        .bind(&sha_hex)
        .bind(data.len() as i64)
        .bind(data)
        .execute(su)
        .await?;
    }
    sqlx::query("INSERT INTO public.sys_outbox VALUES ($1,$2,'edo.send','PENDING',1796600000000), ($3,$4,'edo.send','PENDING',1796600000000)")
        .bind(OUT_1).bind(ORG_O).bind(OUT_B1).bind(ORG_B)
        .execute(su)
        .await?;
    sqlx::query("INSERT INTO public.cmd_receipt VALUES ($1,$2,1796600000000)")
        .bind(RCP_40)
        .bind(ORG_O)
        .execute(su)
        .await?;
    Ok(())
}

#[tokio::test]
async fn pg19_z92_z93_org_slice_rls_pos41_pause_resume_and_quarantine() {
    let Ok(su_dsn) = std::env::var("AIFINA_I35A_PG_DSN") else {
        eprintln!("SKIP: AIFINA_I35A_PG_DSN not set");
        return;
    };
    let su = PgPool::connect(&su_dsn).await.expect("connect superuser");
    let app_dsn = su_dsn.replace("postgres:testpw", "i35a_app:app");
    setup_schema_and_fixture(&su).await.expect("seed fixture");
    let app = PgPool::connect(&app_dsn).await.expect("connect rls role");

    let mut store = OrgArchiveSliceStore::new();

    // Z92: direction-scoped role MUST be denied full archive.
    let dir_err = capture_org_slice_pg19(
        &app,
        &access(ORG_O, "dir_a"),
        &slice_req("k-dir", "aa", false),
        &mut store,
    )
    .await
    .expect_err("direction role denied");
    assert_eq!(dir_err.status, 403);

    // Z93 step 1: stage snapshot at position 40 and STOP right before publishing.
    let req40 = slice_req("k-40", "ab", true);
    let staged = capture_org_slice_pg19(&app, &access(ORG_O, "*"), &req40, &mut store)
        .await
        .expect("staged");
    assert_eq!(staged.state, SliceState::Staged);
    assert_eq!(staged.snapshot_position, 40);
    assert_eq!(
        store
            .fetch_published(ORG_O, "k-40", &access(ORG_O, "*"))
            .unwrap_err()
            .code,
        "aifina.archive.not_published"
    );

    // Commit operation 41 on live PG19 while k-40 is still unpublished!
    sqlx::query("UPDATE public.sys_tenant_sync_seq SET last_commit_seq = 41 WHERE org_id = $1")
        .bind(ORG_O)
        .execute(&su)
        .await
        .expect("advance pos 41");
    sqlx::query("INSERT INTO public.doc_header VALUES ($1,$2,'dir_a','RUB',999,1796600001000)")
        .bind(DOC_3)
        .bind(ORG_O)
        .execute(&su)
        .await
        .expect("insert doc 41");
    sqlx::query("INSERT INTO public.cmd_receipt VALUES ($1,$2,1796600001000)")
        .bind(RCP_41)
        .bind(ORG_O)
        .execute(&su)
        .await
        .expect("insert rcp 41");

    // Resume k-40: publishes snapshot 40 WITHOUT doc 41 and WITHOUT org B!
    let mut resume40 = req40.clone();
    resume40.stop_before_publish = false;
    let pub40 = capture_org_slice_pg19(&app, &access(ORG_O, "*"), &resume40, &mut store)
        .await
        .expect("published 40");
    assert_eq!(pub40.state, SliceState::Published);
    assert_eq!(pub40.snapshot_position, 40);
    let m40: OrgArchiveManifestV1 = serde_json::from_slice(&pub40.manifest_json).expect("manifest");
    assert_eq!(m40.documents.len(), 2);
    assert_eq!(m40.control_totals_by_book_currency[0].total_minor, "67600");
    assert_eq!(m40.artifacts.len(), 3);
    assert_eq!(m40.pending_queue.len(), 1);
    assert!(m40.documents.iter().all(|d| d.org_id == ORG_O));
    assert!(m40.artifacts.iter().all(|a| a.org_id == ORG_O));
    assert!(m40.pending_queue.iter().all(|q| q.org_id == ORG_O));

    // Replay same key with different digest -> 409 conflict.
    let conflict_err = capture_org_slice_pg19(
        &app,
        &access(ORG_O, "*"),
        &slice_req("k-40", "ff", false),
        &mut store,
    )
    .await
    .expect_err("conflict");
    assert_eq!(conflict_err.code, "aifina.archive.idempotency_conflict");

    // Replay same key & digest -> identical published snapshot 40 (no pos 41 leak).
    let replay40 = capture_org_slice_pg19(&app, &access(ORG_O, "*"), &resume40, &mut store)
        .await
        .expect("replay 40");
    assert_eq!(replay40.manifest_blake3_hex, pub40.manifest_blake3_hex);
    assert_eq!(replay40.snapshot_position, 40);

    // Z93 step 2: corrupt/delete 1 original blob while doc totals stay unchanged -> quarantined!
    let art3_bytes = b"<d>33550</d>".as_slice();
    let art3_ref = format!("vault://sha256/{}", hex::encode(Sha256::digest(art3_bytes)));
    sqlx::query("DELETE FROM public.custody_blob WHERE org_id = $1 AND blob_ref = $2")
        .bind(ORG_O)
        .bind(&art3_ref)
        .execute(&su)
        .await
        .expect("delete blob");
    let bad_req = slice_req("k-41-bad", "cc", false);
    let q_err = capture_org_slice_pg19(&app, &access(ORG_O, "*"), &bad_req, &mut store)
        .await
        .expect_err("missing blob quarantined");
    assert_eq!(q_err.code, "aifina.archive.incomplete");
    assert_eq!(
        store.get(ORG_O, "k-41-bad").expect("record").state,
        SliceState::Quarantined
    );
    assert!(
        store
            .fetch_published(ORG_O, "k-41-bad", &access(ORG_O, "*"))
            .is_err()
    );

    // Restore blob and retry k-41-bad -> converges cleanly at pos 41 (includes DOC_3)!
    sqlx::query(
        "INSERT INTO public.custody_blob VALUES ($1,$2,$3,'application/octet-stream',$4,$5)",
    )
    .bind(ORG_O)
    .bind(&art3_ref)
    .bind(hex::encode(Sha256::digest(art3_bytes)))
    .bind(art3_bytes.len() as i64)
    .bind(art3_bytes)
    .execute(&su)
    .await
    .expect("restore blob");
    let fixed41 = capture_org_slice_pg19(&app, &access(ORG_O, "*"), &bad_req, &mut store)
        .await
        .expect("recovered 41");
    assert_eq!(fixed41.state, SliceState::Published);
    assert_eq!(fixed41.snapshot_position, 41);
    let m41: OrgArchiveManifestV1 = serde_json::from_slice(&fixed41.manifest_json).expect("m41");
    assert_eq!(m41.documents.len(), 3);
    assert_eq!(m41.control_totals_by_book_currency[0].total_minor, "68599");

    // Rollback check: revoke release blocks further download.
    store
        .revoke_incomplete_release(ORG_O, "k-41-bad")
        .expect("revoke");
    assert_eq!(
        store
            .fetch_published(ORG_O, "k-41-bad", &access(ORG_O, "*"))
            .unwrap_err()
            .code,
        "aifina.archive.release_revoked"
    );

    app.close().await;
    su.close().await;
}
