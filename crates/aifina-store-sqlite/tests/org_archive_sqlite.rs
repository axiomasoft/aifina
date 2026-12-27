//! End-to-end SQLite single-organization archive tests (`I35b`, Z92/Z93).
#![forbid(unsafe_code)]

use aifina_docs::archive::org_archive_v1::{
    ArchiveAccessCtx, ExternalLogPosition, OrgArchiveManifestV1,
};
use aifina_store_sqlite::encrypted_vacuum_backup::ensure_single_org_db_scope;
use aifina_store_sqlite::encrypted_vacuum_backup::org_archive::{
    ORG_ARCHIVE_MANIFEST_ENTRY, SqliteOrgArchiveStore, SqliteSliceRequest, SqliteSliceState,
    capture_org_slice_sqlite, verify_and_read_org_archive_bundle,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const ORG_O: &str = "org_01J0000000000000000000000O";
const ORG_B: &str = "org_01J0000000000000000000000B";
const NOW_UTC: u64 = 1_796_600_100;

fn test_dek() -> Zeroizing<[u8; 32]> {
    Zeroizing::new([0x42; 32])
}

fn setup_schema(conn: &rusqlite::Connection) {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sys_tenant_sync_seq (
            org_id TEXT PRIMARY KEY,
            last_commit_seq INTEGER NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS doc_header (
            id TEXT NOT NULL,
            org_id TEXT NOT NULL,
            direction_id TEXT,
            currency TEXT NOT NULL,
            total_minor INTEGER NOT NULL,
            PRIMARY KEY (org_id, id)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS doc_archive_manifest (
            org_id TEXT NOT NULL,
            id TEXT NOT NULL,
            document_id TEXT NOT NULL,
            retention_rule TEXT NOT NULL,
            manifest_jcs TEXT NOT NULL,
            manifest_blake3 BLOB NOT NULL,
            PRIMARY KEY (org_id, id)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS doc_archive_artifact (
            org_id TEXT NOT NULL,
            id TEXT NOT NULL,
            manifest_id TEXT NOT NULL,
            blob_ref TEXT NOT NULL,
            filename TEXT NOT NULL,
            artifact_sha256 BLOB NOT NULL,
            PRIMARY KEY (org_id, id)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS custody_blob (
            org_id TEXT NOT NULL,
            blob_ref TEXT NOT NULL,
            sha256_hex TEXT NOT NULL,
            content_type TEXT NOT NULL,
            size_bytes INTEGER NOT NULL,
            payload_bytes TEXT NOT NULL,
            hold_mode TEXT,
            retain_until_epoch_secs INTEGER,
            created_at TEXT NOT NULL,
            PRIMARY KEY (org_id, blob_ref)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS sys_outbox (
            event_id TEXT PRIMARY KEY,
            org_id TEXT NOT NULL,
            topic TEXT NOT NULL,
            payload_jcs TEXT NOT NULL,
            status TEXT NOT NULL,
            occurred_at_ms INTEGER NOT NULL,
            created_at_ms INTEGER NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS cmd_receipt (
            org_id TEXT NOT NULL,
            id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (org_id, id)
        ) STRICT;",
    )
    .expect("schema ddl");
}

fn insert_blob(
    conn: &rusqlite::Connection,
    org_id: &str,
    art_id: &str,
    manifest_id: &str,
    filename: &str,
    bytes: &[u8],
) -> String {
    let sha = Sha256::digest(bytes);
    let sha_hex = hex::encode(sha);
    let blob_ref = format!("vault://sha256/{sha_hex}");
    conn.execute(
        "INSERT INTO custody_blob (org_id, blob_ref, sha256_hex, content_type, size_bytes, payload_bytes, created_at)
         VALUES (?1, ?2, ?3, 'application/pdf', ?4, ?5, '2026-12-28T00:00:00Z')",
        rusqlite::params![
            org_id,
            blob_ref,
            sha_hex,
            i64::try_from(bytes.len()).expect("len"),
            hex::encode(bytes),
        ],
    )
    .expect("insert custody_blob");
    conn.execute(
        "INSERT INTO doc_archive_artifact (org_id, id, manifest_id, blob_ref, filename, artifact_sha256)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![org_id, art_id, manifest_id, blob_ref, filename, sha.as_slice()],
    )
    .expect("insert artifact");
    sha_hex
}

fn seed_z92(conn: &rusqlite::Connection) -> [String; 3] {
    conn.execute(
        "INSERT INTO sys_tenant_sync_seq (org_id, last_commit_seq) VALUES (?1, 40), (?2, 99)",
        rusqlite::params![ORG_O, ORG_B],
    )
    .expect("seq");

    // Org O: two independent documents 34050 + 33550 = 67600 RUB across two directions.
    conn.execute(
        "INSERT INTO doc_header (id, org_id, direction_id, currency, total_minor) VALUES
         ('doc_01J00000000000000000000001', ?1, 'dir_sales', 'RUB', 34050),
         ('doc_01J00000000000000000000002', ?1, 'dir_ops', 'RUB', 33550),
         ('doc_01J000000000000000000000B1', ?2, 'dir_other', 'RUB', 999999)",
        rusqlite::params![ORG_O, ORG_B],
    )
    .expect("docs");

    conn.execute(
        "INSERT INTO doc_archive_manifest (org_id, id, document_id, retention_rule, manifest_jcs, manifest_blake3) VALUES
         (?1, 'man_01', 'doc_01J00000000000000000000001', 'FZ402_5Y', '{}', X'0000000000000000000000000000000000000000000000000000000000000001'),
         (?1, 'man_02', 'doc_01J00000000000000000000002', 'FZ402_5Y', '{}', X'0000000000000000000000000000000000000000000000000000000000000002'),
         (?2, 'man_b1', 'doc_01J000000000000000000000B1', 'FZ402_5Y', '{}', X'0000000000000000000000000000000000000000000000000000000000000003')",
        rusqlite::params![ORG_O, ORG_B],
    )
    .expect("manifests");

    let s1 = insert_blob(
        conn,
        ORG_O,
        "art_01",
        "man_01",
        "inv1.xml",
        b"original-xml-doc-34050",
    );
    let s2 = insert_blob(
        conn,
        ORG_O,
        "art_02",
        "man_01",
        "inv1.sig",
        b"detached-sig-doc-34050",
    );
    let s3 = insert_blob(
        conn,
        ORG_O,
        "art_03",
        "man_02",
        "act2.pdf",
        b"original-pdf-doc-33550",
    );
    let _sb = insert_blob(
        conn,
        ORG_B,
        "art_b1",
        "man_b1",
        "secret-b.pdf",
        b"foreign-org-b-confidential",
    );

    conn.execute(
        "INSERT INTO sys_outbox (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms) VALUES
         ('evt_o_40', ?1, 'edo.send', '{\"doc\":\"doc_01J00000000000000000000002\"}', 'PENDING', 1796600000000, 1796600000000),
         ('evt_b_99', ?2, 'edo.send', '{}', 'PENDING', 1796600000000, 1796600000000)",
        rusqlite::params![ORG_O, ORG_B],
    )
    .expect("outbox");

    conn.execute(
        "INSERT INTO cmd_receipt (org_id, id, created_at) VALUES
         (?1, 'cmd_40', 1796600000000),
         (?2, 'cmd_b99', 1796600000000)",
        rusqlite::params![ORG_O, ORG_B],
    )
    .expect("receipts");

    [s1, s2, s3]
}

fn access_owner(org_id: &str) -> ArchiveAccessCtx {
    ArchiveAccessCtx {
        org_id: org_id.to_owned(),
        visible_direction_ids: "*".to_owned(),
        has_full_export_capability: true,
        service_terminated: false,
        grant_revoked: false,
        now_utc: NOW_UTC,
    }
}

fn base_req(key: &str, digest_byte: char, stop_before_publish: bool) -> SqliteSliceRequest {
    SqliteSliceRequest {
        org_id: ORG_O.to_owned(),
        placement_epoch: 7,
        delegation_version: 4,
        entitlement_version: 12,
        idempotency_key: key.to_owned(),
        content_digest_hex: digest_byte.to_string().repeat(64),
        requested_at_utc: 1_796_600_000,
        expires_at_utc: 1_796_603_600,
        post_termination_auth_ref: None,
        build_revision: "bb59f6a8".to_owned(),
        db_schema_version: "2026.12.v1".to_owned(),
        config_hash: "aa".repeat(32),
        period_rules_hash: "bb".repeat(32),
        external_log_positions: vec![ExternalLogPosition {
            stream: "edo.outbox".to_owned(),
            position: "40".to_owned(),
        }],
        stop_before_publish,
    }
}

fn read_manifest(archive_path: &Path) -> OrgArchiveManifestV1 {
    let f = File::open(archive_path).expect("open zip");
    let mut z = ZipArchive::new(f).expect("zip");
    let mut entry = z
        .by_name(ORG_ARCHIVE_MANIFEST_ENTRY)
        .expect("manifest entry");
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf).expect("read manifest");
    serde_json::from_slice(&buf).expect("parse manifest")
}

#[test]
fn z92_single_org_export_isolates_org_b_and_denies_single_direction_role() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("db.aifina");
    let dek = test_dek();
    let (conn, _guard) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .expect("open db");
    setup_schema(&conn);
    seed_z92(&conn);

    // 1. Multi-org DB guard rejects single-org node backup before packaging.
    let err = ensure_single_org_db_scope(&conn, ORG_O).expect_err("multi-org must fail");
    assert!(err.to_string().contains("multi-org database rejected"));

    // 2. Single-direction report (F14 OSV projection) is strictly limited to dir_sales (34050).
    let osv_total: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(total_minor), 0) FROM doc_header
             WHERE org_id = ?1 AND direction_id = 'dir_sales'",
            [ORG_O],
            |r| r.get(0),
        )
        .expect("osv query");
    assert_eq!(osv_total, 34_050);

    // 3. Single-direction role is denied full org archive export.
    let mut store = SqliteOrgArchiveStore::open(dir.path().join("state")).expect("store");
    let out_zip = dir.path().join("org-o-40.org-archive.zip");
    let dir_only = ArchiveAccessCtx {
        visible_direction_ids: "dir_sales".to_owned(),
        ..access_owner(ORG_O)
    };
    let denied = capture_org_slice_sqlite(
        &conn,
        &dir_only,
        &base_req("z92-deny", '1', false),
        &out_zip,
        &mut store,
    )
    .expect_err("direction role denied");
    assert_eq!(
        (denied.status, denied.code.as_str()),
        (403, "aifina.archive.direction_scope_denied")
    );
    assert!(!out_zip.exists());

    // 4. Full org export succeeds and produces portable bundle without operator secrets.
    let owner = access_owner(ORG_O);
    let rec = capture_org_slice_sqlite(
        &conn,
        &owner,
        &base_req("z92-full", '2', false),
        &out_zip,
        &mut store,
    )
    .expect("full export");
    assert_eq!(rec.state, SqliteSliceState::Published);
    assert_eq!(rec.snapshot_position, 40);
    assert!(out_zip.exists());

    // Close DB and verify from a clean directory copy with zero DB/keystore/secrets.
    drop(conn);
    let clean_dir = tempfile::tempdir().expect("clean machine");
    let portable_copy = clean_dir.path().join("received.org-archive.zip");
    fs::copy(&out_zip, &portable_copy).expect("copy bundle");

    let verified = verify_and_read_org_archive_bundle(&portable_copy, &owner)
        .expect("open on clean machine without secrets");
    assert_eq!(verified.snapshot_position, 40);
    assert_eq!(verified.verified_document_count, 2);
    assert_eq!(verified.verified_artifact_count, 3);

    let manifest = read_manifest(&portable_copy);
    assert_eq!(manifest.org_id, ORG_O);
    assert_eq!(manifest.control_totals_by_book_currency.len(), 1);
    assert_eq!(manifest.control_totals_by_book_currency[0].entry_count, 2);
    assert_eq!(
        manifest.control_totals_by_book_currency[0].total_minor,
        "67600"
    );
    assert_eq!(manifest.pending_queue.len(), 1);
    assert_eq!(manifest.pending_queue[0].queue_id, "evt_o_40");
    assert_eq!(manifest.last_confirmed_op.op_id, "cmd_40");
    assert_eq!(manifest.last_confirmed_op.position, 40);
    assert!(manifest.documents.iter().all(|d| d.org_id == ORG_O));
    assert!(manifest.artifacts.iter().all(|a| a.org_id == ORG_O));
    assert!(manifest.pending_queue.iter().all(|q| q.org_id == ORG_O));
    assert_eq!(
        manifest.protected_originals_access.key_wrapping_spec,
        "no-operator-secret-required-v1"
    );

    // Org B cannot open Org O's bundle.
    let foreign = verify_and_read_org_archive_bundle(&portable_copy, &access_owner(ORG_B))
        .expect_err("org B denied");
    assert_eq!(
        (foreign.status, foreign.code.as_str()),
        (403, "aifina.archive.org_mismatch")
    );
}

#[test]
fn z93_concurrent_commit_41_missing_original_quarantine_restart_and_rollback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("db.aifina");
    let state_dir = dir.path().join("state");
    let out_zip = dir.path().join("slice-40.org-archive.zip");
    let dek = test_dek();

    let (conn1, _g1) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .expect("open conn1");
    setup_schema(&conn1);
    let [_s1, _s2, s3] = seed_z92(&conn1);

    let owner = access_owner(ORG_O);
    let req40_pause = base_req("slice-40", 'a', true);
    let mut store = SqliteOrgArchiveStore::open(&state_dir).expect("store");
    let staged = capture_org_slice_sqlite(&conn1, &owner, &req40_pause, &out_zip, &mut store)
        .expect("stage at pos 40");
    assert_eq!(staged.state, SqliteSliceState::Staged);
    assert_eq!(staged.snapshot_position, 40);
    assert!(!out_zip.exists());

    // Commit position 41 on the single-writer connection after snapshot 40 is staged.
    conn1
        .execute_batch(
            "UPDATE sys_tenant_sync_seq SET last_commit_seq = 41 WHERE org_id = 'org_01J0000000000000000000000O';
             INSERT INTO doc_header (id, org_id, direction_id, currency, total_minor)
             VALUES ('doc_01J00000000000000000000003', 'org_01J0000000000000000000000O', 'dir_ops', 'RUB', 5000);
             INSERT INTO cmd_receipt (org_id, id, created_at)
             VALUES ('org_01J0000000000000000000000O', 'cmd_41', 1796600010000);",
        )
        .expect("commit pos 41");
    // Simulate process crash/restart by dropping coordinator.
    drop(store);

    // Delete one staged original while document sums remain 67600.
    let missing_blob_path = staged.staging_dir.join("cas").join("sha256").join(&s3);
    let saved_blob_bytes = fs::read(&missing_blob_path).expect("save blob");
    fs::remove_file(&missing_blob_path).expect("remove blob");

    // Reopen coordinator after restart and replay same key -> must quarantine & fail closed.
    let mut store = SqliteOrgArchiveStore::open(&state_dir).expect("reopen store");
    let req40_resume = base_req("slice-40", 'a', false);
    let err = capture_org_slice_sqlite(&conn1, &owner, &req40_resume, &out_zip, &mut store)
        .expect_err("missing original must block");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.archive.incomplete")
    );
    assert!(!out_zip.exists());
    let qrec = store.get(ORG_O, "slice-40").expect("quarantined rec");
    assert_eq!(qrec.state, SqliteSliceState::Quarantined);
    assert_eq!(qrec.last_confirmed_op.op_id, "cmd_40");
    assert_eq!(qrec.last_confirmed_op.position, 40);
    assert!(qrec.quarantine_path.as_ref().is_some_and(|p| p.exists()));
    assert_eq!(
        store
            .fetch_published(ORG_O, "slice-40", &owner)
            .expect_err("blocked")
            .code,
        "aifina.archive.incomplete"
    );

    // Corrupt same-length bytes -> still quarantined!
    let mut corrupted = saved_blob_bytes.clone();
    corrupted[0] ^= 0xFF;
    assert_eq!(corrupted.len(), saved_blob_bytes.len());
    fs::write(&missing_blob_path, &corrupted).expect("write corrupt");
    let err_corrupt = capture_org_slice_sqlite(&conn1, &owner, &req40_resume, &out_zip, &mut store)
        .expect_err("corrupt original must stay blocked");
    assert_eq!(err_corrupt.code, "aifina.archive.incomplete");
    assert!(!out_zip.exists());

    // Reusing same key with different digest (trying to absorb 41) fails 409 conflict.
    let conflict = capture_org_slice_sqlite(
        &conn1,
        &owner,
        &base_req("slice-40", 'b', false),
        &out_zip,
        &mut store,
    )
    .expect_err("digest conflict");
    assert_eq!(
        (conflict.status, conflict.code.as_str()),
        (409, "aifina.archive.idempotency_conflict")
    );

    // Restore original, restart coordinator again, replay same key -> publishes snapshot 40!
    let t0 = Instant::now();
    fs::write(&missing_blob_path, &saved_blob_bytes).expect("restore blob");
    drop(store);
    let mut store = SqliteOrgArchiveStore::open(&state_dir).expect("reopen after restore");
    let published = capture_org_slice_sqlite(&conn1, &owner, &req40_resume, &out_zip, &mut store)
        .expect("recover snapshot 40");
    let _recovery_ms = t0.elapsed().as_millis();
    assert_eq!(published.state, SqliteSliceState::Published);
    assert_eq!(published.snapshot_position, 40);
    assert!(out_zip.exists());
    let manifest40 = read_manifest(&out_zip);
    assert_eq!(manifest40.snapshot_position, 40);
    assert_eq!(manifest40.documents.len(), 2);
    assert_eq!(
        manifest40.control_totals_by_book_currency[0].total_minor,
        "67600"
    );

    // Replaying same key returns exact same snapshot 40 and BLAKE3 digest (never absorbs 41).
    let replay = capture_org_slice_sqlite(&conn1, &owner, &req40_resume, &out_zip, &mut store)
        .expect("idempotent replay");
    assert_eq!(replay.manifest_blake3_hex, published.manifest_blake3_hex);
    assert_eq!(replay.snapshot_position, 40);

    // Including position 41 requires a NEW slice request key.
    let out_zip_41 = dir.path().join("slice-41.org-archive.zip");
    let slice41 = capture_org_slice_sqlite(
        &conn1,
        &owner,
        &base_req("slice-41", 'c', false),
        &out_zip_41,
        &mut store,
    )
    .expect("new slice 41");
    assert_eq!(slice41.snapshot_position, 41);
    let manifest41 = read_manifest(&out_zip_41);
    assert_eq!(manifest41.documents.len(), 3);
    assert_eq!(
        manifest41.control_totals_by_book_currency[0].total_minor,
        "72600"
    );

    // Source DB still intact with all 3 docs.
    let db_doc_count: i64 = conn1
        .query_row(
            "SELECT COUNT(*) FROM doc_header WHERE org_id = ?1",
            [ORG_O],
            |r| r.get(0),
        )
        .expect("db count");
    assert_eq!(db_doc_count, 3);

    // E60 post-termination gate: missing ref fails 403, valid ref allowed.
    let terminated_access = ArchiveAccessCtx {
        service_terminated: true,
        ..owner.clone()
    };
    let e60_err = verify_and_read_org_archive_bundle(&out_zip, &terminated_access)
        .expect_err("terminated without E60 ref");
    assert_eq!(
        (e60_err.status, e60_err.code.as_str()),
        (403, "aifina.archive.post_termination_auth_required")
    );
    let mut e60_req = base_req("slice-40-e60", 'd', false);
    e60_req.post_termination_auth_ref = Some("e60_grant_01JXYZ".to_owned());
    let e60_zip = dir.path().join("slice-41-e60.org-archive.zip");
    capture_org_slice_sqlite(&conn1, &terminated_access, &e60_req, &e60_zip, &mut store)
        .expect("terminated with E60 ref");
    verify_and_read_org_archive_bundle(&e60_zip, &terminated_access)
        .expect("verify terminated with E60 ref");

    // Rollback revoke blocks further download.
    store
        .revoke_incomplete_release(ORG_O, "slice-40")
        .expect("revoke");
    let revoked = store
        .fetch_published(ORG_O, "slice-40", &owner)
        .expect_err("revoked");
    assert_eq!(
        (revoked.status, revoked.code.as_str()),
        (403, "aifina.archive.release_revoked")
    );

    // Negative ZIP checks: unlisted smuggled entry and Zip-Slip rejected.
    let smuggled = dir.path().join("smuggled.zip");
    {
        let mut src = ZipArchive::new(File::open(&out_zip).expect("open")).expect("zip");
        let mut dst = ZipWriter::new(File::create(&smuggled).expect("create"));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for i in 0..src.len() {
            let mut e = src.by_index(i).expect("entry");
            let name = e.name().expect("name").into_owned();
            let mut data = Vec::new();
            e.read_to_end(&mut data).expect("read");
            dst.start_file(&name, opts).expect("start");
            dst.write_all(&data).expect("write");
        }
        dst.start_file("evil_extra.txt", opts).expect("start extra");
        dst.write_all(b"smuggled").expect("write extra");
        dst.finish().expect("finish");
    }
    assert_eq!(
        verify_and_read_org_archive_bundle(&smuggled, &owner)
            .expect_err("smuggled rejected")
            .code,
        "aifina.archive.unlisted_entry"
    );

    let slip = dir.path().join("zipslip.zip");
    {
        let mut dst = ZipWriter::new(File::create(&slip).expect("create"));
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        dst.start_file("../escape.txt", opts).expect("start");
        dst.write_all(b"nope").expect("write");
        dst.finish().expect("finish");
    }
    assert_eq!(
        verify_and_read_org_archive_bundle(&slip, &owner)
            .expect_err("zip slip rejected")
            .code,
        "aifina.archive.zip_slip"
    );
}
