//! Contract verification tests for `aifina.org_archive.v1` (I34, Z92/Z93, E60, rollback).

use aifina_docs::archive::org_archive_v1::{
    ALL_DATA_CLASSES, ArchiveAccessCtx, ArchiveArtifactEntry, ArchiveClassInventory,
    ArchiveCompleteness, ArchiveDataClass, ArchiveDocumentEntry, ArchiveException, ArchiveMoney,
    ArchiveQueueEntry, ArchiveRequestIdentity, BookCurrencyControlTotal, ExternalDependency,
    ExternalLogPosition, KNOWN_REQUIRED_SECTIONS, LastConfirmedOp, LegacyReadOutcome,
    ORG_ARCHIVE_KIND, ORG_ARCHIVE_SCHEMA_VERSION, OrgArchiveManifestV1, ProtectedOriginalsAccess,
    ReaderCompat, read_with_legacy_reader, verify_org_archive_v1,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const ORG_O: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const DOC_1: &str = "doc_01J00000000000000000000001";
const DOC_2: &str = "doc_01J00000000000000000000002";
const DOC_3: &str = "doc_01J00000000000000000000003";

fn owner_access() -> ArchiveAccessCtx {
    ArchiveAccessCtx {
        org_id: ORG_O.to_owned(),
        visible_direction_ids: "*".to_owned(),
        has_full_export_capability: true,
        service_terminated: false,
        grant_revoked: false,
        now_utc: 1_796_600_100,
    }
}

fn artifact(
    artifact_id: &str,
    org_id: &str,
    doc_id: &str,
    filename: &str,
    payload: &[u8],
) -> (ArchiveArtifactEntry, String, Vec<u8>) {
    let sha = hex::encode(Sha256::digest(payload));
    let b3 = blake3::hash(payload).to_hex().to_string();
    let blob_ref = format!("vault://sha256/{sha}");
    (
        ArchiveArtifactEntry {
            artifact_id: artifact_id.to_owned(),
            org_id: org_id.to_owned(),
            doc_id: doc_id.to_owned(),
            filename: filename.to_owned(),
            blob_ref: blob_ref.clone(),
            size_bytes: payload.len() as u64,
            sha256_hex: sha,
            blake3_hex: b3,
        },
        blob_ref,
        payload.to_vec(),
    )
}

fn z92_fixture() -> (OrgArchiveManifestV1, BTreeMap<String, Vec<u8>>) {
    let (a1, r1, b1) = artifact(
        "art_01",
        ORG_O,
        DOC_1,
        "doc1-orig.xml",
        b"<doc id='1'>34050</doc>",
    );
    let (a2, r2, b2) = artifact(
        "art_02",
        ORG_O,
        DOC_1,
        "doc1-orig.sig",
        b"SIG-DOC-1-DETACHED",
    );
    let (a3, r3, b3) = artifact(
        "art_03",
        ORG_O,
        DOC_2,
        "doc2-orig.xml",
        b"<doc id='2'>33550</doc>",
    );
    let mut blobs = BTreeMap::new();
    blobs.insert(r1, b1);
    blobs.insert(r2, b2);
    blobs.insert(r3, b3);

    let classes = ALL_DATA_CLASSES
        .iter()
        .map(|&dc| ArchiveClassInventory {
            data_class: dc,
            row_count: match dc {
                ArchiveDataClass::Documents => 2,
                ArchiveDataClass::Originals => 3,
                ArchiveDataClass::Queue => 1,
                _ => 2,
            },
            size_bytes: 128,
            sha256_hex: "aa".repeat(32),
            blake3_hex: "bb".repeat(32),
            range_min: Some("1".to_owned()),
            range_max: Some("40".to_owned()),
            checked_refs: 2,
            broken_refs: 0,
            independent_check: "count+digest+range".to_owned(),
        })
        .collect();

    let manifest = OrgArchiveManifestV1 {
        schema_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
        archive_kind: ORG_ARCHIVE_KIND.to_owned(),
        org_id: ORG_O.to_owned(),
        placement_epoch: 7,
        delegation_version: 4,
        entitlement_version: 12,
        db_schema_version: "2026-12-pg19-v1".to_owned(),
        build_revision: "a4b4716c".to_owned(),
        config_hash: "11".repeat(32),
        period_rules_hash: "22".repeat(32),
        snapshot_position: 40,
        last_confirmed_op: LastConfirmedOp {
            op_id: "cmd_01J00000000000000000000040".to_owned(),
            position: 40,
            committed_at_utc: 1_796_600_000,
        },
        external_log_positions: vec![ExternalLogPosition {
            stream: "edo.outbox".to_owned(),
            position: "12".to_owned(),
        }],
        completeness: ArchiveCompleteness::Complete,
        exceptions: vec![],
        external_dependencies: vec![ExternalDependency {
            name: "retention-keyring".to_owned(),
            kind: "external_keyring".to_owned(),
            required_for_read: false,
            notes: "excluded for 152-FZ crypto-shredding".to_owned(),
        }],
        exclusions: vec![
            "active_sessions".to_owned(),
            "service_secrets".to_owned(),
            "delegate_grants".to_owned(),
            "active_payment_orders".to_owned(),
            "retention_keyring".to_owned(),
            "foreign_orgs".to_owned(),
        ],
        protected_originals_access: ProtectedOriginalsAccess {
            mode: "recipient_key_wrap".to_owned(),
            recipient_verified: true,
            key_wrapping_spec: "envelope-dek-v1".to_owned(),
        },
        request_identity: ArchiveRequestIdentity {
            request_id: "req_01J00000000000000000000092".to_owned(),
            idempotency_key: "org-archive-o-pos-40".to_owned(),
            content_digest_hex: "33".repeat(32),
            requested_at_utc: 1_796_600_010,
            expires_at_utc: 1_797_204_810,
            post_termination_auth_ref: Some("e60_auth_01J00000000000000000000001".to_owned()),
        },
        reader_compat: ReaderCompat {
            min_reader_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
            current_writer_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
            required_sections: KNOWN_REQUIRED_SECTIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            optional_sections: vec!["externalLogPositions".to_owned(), "legacyNotes".to_owned()],
        },
        classes,
        control_totals_by_book_currency: vec![BookCurrencyControlTotal {
            book_code: "BU".to_owned(),
            currency: "RUB".to_owned(),
            entry_count: 2,
            total_minor: "67600".to_owned(),
        }],
        documents: vec![
            ArchiveDocumentEntry {
                doc_id: DOC_1.to_owned(),
                org_id: ORG_O.to_owned(),
                direction_id: "dir_a".to_owned(),
                book_code: "BU".to_owned(),
                position: 39,
                amount: ArchiveMoney {
                    minor: "34050".to_owned(),
                    currency: "RUB".to_owned(),
                },
                attachment_ids: vec!["art_01".to_owned(), "art_02".to_owned()],
            },
            ArchiveDocumentEntry {
                doc_id: DOC_2.to_owned(),
                org_id: ORG_O.to_owned(),
                direction_id: "dir_b".to_owned(),
                book_code: "BU".to_owned(),
                position: 40,
                amount: ArchiveMoney {
                    minor: "33550".to_owned(),
                    currency: "RUB".to_owned(),
                },
                attachment_ids: vec!["art_03".to_owned()],
            },
        ],
        artifacts: vec![a1, a2, a3],
        pending_queue: vec![ArchiveQueueEntry {
            queue_id: "out_01".to_owned(),
            org_id: ORG_O.to_owned(),
            kind: "edo.send_envelope".to_owned(),
            idempotency_key: "idem-edo-001".to_owned(),
            status: "PENDING".to_owned(),
            created_at_position: 40,
        }],
    };
    (manifest, blobs)
}

#[test]
fn z92_full_archive_verifies_and_blocks_direction_and_org_leaks() {
    let (manifest, blobs) = z92_fixture();
    let json = serde_json::to_vec(&manifest).expect("serialize");

    let ok = verify_org_archive_v1(&json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect("full archive verifies");
    assert_eq!(ok.snapshot_position, 40);
    assert_eq!(ok.verified_document_count, 2);
    assert_eq!(ok.verified_artifact_count, 3);

    // Direction-scoped role MUST NOT receive full org archive.
    let mut dir_scoped = owner_access();
    dir_scoped.visible_direction_ids = "dir_a".to_owned();
    let err = verify_org_archive_v1(&json, &blobs, &dir_scoped, KNOWN_REQUIRED_SECTIONS)
        .expect_err("direction role denied");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.archive.direction_scope_denied")
    );

    // Missing full-export capability denied even with "*".
    let mut no_cap = owner_access();
    no_cap.has_full_export_capability = false;
    let err = verify_org_archive_v1(&json, &blobs, &no_cap, KNOWN_REQUIRED_SECTIONS)
        .expect_err("capability required");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.archive.direction_scope_denied")
    );

    // Caller of org B cannot read org O archive.
    let mut org_b = owner_access();
    org_b.org_id = ORG_B.to_owned();
    let err = verify_org_archive_v1(&json, &blobs, &org_b, KNOWN_REQUIRED_SECTIONS)
        .expect_err("org mismatch denied");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.archive.org_mismatch")
    );

    // Embedded foreign org B document fails closed.
    let mut leaked = manifest;
    leaked.documents[1].org_id = ORG_B.to_owned();
    let leaked_json = serde_json::to_vec(&leaked).expect("serialize");
    let err = verify_org_archive_v1(
        &leaked_json,
        &blobs,
        &owner_access(),
        KNOWN_REQUIRED_SECTIONS,
    )
    .expect_err("foreign org leak blocked");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.archive.cross_org_leak")
    );
}

#[test]
fn z93_detects_missing_or_corrupt_original_and_pos41_even_with_equal_totals() {
    let (manifest, blobs) = z92_fixture();
    let json = serde_json::to_vec(&manifest).expect("serialize");
    let baseline = verify_org_archive_v1(&json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect("baseline ok");

    // Delete one original while totals remain 67600 RUB.
    let mut missing = blobs.clone();
    let dropped_key = manifest.artifacts[2].blob_ref.clone();
    missing.remove(&dropped_key);
    let err = verify_org_archive_v1(&json, &missing, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect_err("missing blob blocked");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.archive.missing_original")
    );

    // Replace one original with same-length tampered bytes while totals remain 67600 RUB.
    let mut tampered = blobs.clone();
    let target = tampered.get_mut(&dropped_key).expect("present");
    target[0] ^= 0x01;
    let err = verify_org_archive_v1(&json, &tampered, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect_err("tampered blob blocked");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.archive.original_digest_mismatch")
    );

    // Restoring original converges to identical manifest BLAKE3 digest.
    let restored = verify_org_archive_v1(&json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect("restored ok");
    assert_eq!(restored.manifest_blake3_hex, baseline.manifest_blake3_hex);

    // Snapshot boundary: position 41 doc inside snapshot 40 is rejected.
    let mut drift = manifest.clone();
    drift.documents.push(ArchiveDocumentEntry {
        doc_id: DOC_3.to_owned(),
        org_id: ORG_O.to_owned(),
        direction_id: "dir_a".to_owned(),
        book_code: "BU".to_owned(),
        position: 41,
        amount: ArchiveMoney {
            minor: "100".to_owned(),
            currency: "RUB".to_owned(),
        },
        attachment_ids: vec![],
    });
    let drift_json = serde_json::to_vec(&drift).expect("serialize");
    let err = verify_org_archive_v1(
        &drift_json,
        &blobs,
        &owner_access(),
        KNOWN_REQUIRED_SECTIONS,
    )
    .expect_err("pos 41 rejected");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.archive.snapshot_boundary_exceeded")
    );
}

#[test]
fn e60_incomplete_unknown_section_and_two_reader_compatibility() {
    let (manifest, blobs) = z92_fixture();
    let json = serde_json::to_vec(&manifest).expect("serialize");

    // E60 terminated without separate auth ref is denied.
    let mut term = owner_access();
    term.service_terminated = true;
    assert!(verify_org_archive_v1(&json, &blobs, &term, KNOWN_REQUIRED_SECTIONS).is_ok());
    let mut no_e60 = manifest.clone();
    no_e60.request_identity.post_termination_auth_ref = None;
    let no_e60_json = serde_json::to_vec(&no_e60).expect("serialize");
    let err = verify_org_archive_v1(&no_e60_json, &blobs, &term, KNOWN_REQUIRED_SECTIONS)
        .expect_err("e60 auth required");
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "aifina.archive.post_termination_auth_required")
    );

    // Revoked grant and expired window fail closed.
    let mut revoked = owner_access();
    revoked.grant_revoked = true;
    assert_eq!(
        verify_org_archive_v1(&json, &blobs, &revoked, KNOWN_REQUIRED_SECTIONS)
            .unwrap_err()
            .code,
        "aifina.archive.grant_revoked"
    );
    let mut expired = owner_access();
    expired.now_utc = manifest.request_identity.expires_at_utc + 1;
    assert_eq!(
        verify_org_archive_v1(&json, &blobs, &expired, KNOWN_REQUIRED_SECTIONS)
            .unwrap_err()
            .code,
        "aifina.archive.request_expired"
    );

    // Incomplete manifest reports last confirmed op and refuses completion.
    let mut inc = manifest.clone();
    inc.completeness = ArchiveCompleteness::Incomplete;
    inc.exceptions.push(ArchiveException {
        data_class: "originals".to_owned(),
        item_id: "art_03".to_owned(),
        reason: "blob unavailable".to_owned(),
        owner: "storage_owner".to_owned(),
    });
    let inc_json = serde_json::to_vec(&inc).expect("serialize");
    let err = verify_org_archive_v1(&inc_json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect_err("incomplete rejected");
    assert_eq!(err.code, "aifina.archive.incomplete");
    assert!(err.detail.contains("cmd_01J00000000000000000000040"));

    // Unknown REQUIRED section blocks restore (rollback guard).
    let mut future_req = manifest.clone();
    future_req
        .reader_compat
        .required_sections
        .push("newCryptoEnvelopeV2".to_owned());
    let future_req_json = serde_json::to_vec(&future_req).expect("serialize");
    let err = verify_org_archive_v1(
        &future_req_json,
        &blobs,
        &owner_access(),
        KNOWN_REQUIRED_SECTIONS,
    )
    .expect_err("unknown required section rejected");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.archive.unknown_required_section")
    );

    // Unknown OPTIONAL section is tolerated and surfaced in ignored_optional_sections.
    let mut val: serde_json::Value = serde_json::from_slice(&json).expect("value");
    val["legacyNotes"] = serde_json::json!("safe optional metadata");
    let opt_json = serde_json::to_vec(&val).expect("serialize");
    let ok = verify_org_archive_v1(&opt_json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
        .expect("optional section allowed");
    assert!(
        ok.ignored_optional_sections
            .contains(&"legacyNotes".to_owned())
    );

    // Forbidden live section fails closed.
    val["active_sessions"] = serde_json::json!([]);
    let bad_json = serde_json::to_vec(&val).expect("serialize");
    assert_eq!(
        verify_org_archive_v1(&bad_json, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
            .unwrap_err()
            .code,
        "aifina.archive.forbidden_section_present"
    );

    // Two-reader compatibility against checked-in examples file.
    let examples_raw = include_str!("../../../contracts/seams/org_archive_v1.examples.json");
    let examples: serde_json::Value = serde_json::from_str(examples_raw).expect("examples JSON");
    let full_bytes = serde_json::to_vec(&examples["fullV1Pair"]).expect("full pair");
    let reduced_bytes = serde_json::to_vec(&examples["reducedLegacyPair"]).expect("reduced pair");
    let f14_bytes = serde_json::to_vec(&examples["f14ReportComparison"]).expect("f14");
    let doc_bytes =
        serde_json::to_vec(&examples["singleDocumentManifestComparison"]).expect("doc manifest");

    assert_eq!(
        read_with_legacy_reader(&full_bytes).unwrap_err().code,
        "aifina.archive.reader_upgrade_required"
    );
    assert_eq!(
        read_with_legacy_reader(&reduced_bytes).expect("legacy accepts reduced pair"),
        LegacyReadOutcome::LegacyBackupAccepted {
            format_version: "aifina.backup.v1".to_owned(),
        }
    );
    assert!(
        verify_org_archive_v1(&f14_bytes, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
            .is_err()
    );
    assert!(
        verify_org_archive_v1(&doc_bytes, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS)
            .is_err()
    );

    // Duplicate JSON keys rejected by strict I-JSON parser before verification.
    let dup =
        br#"{"schemaVersion":"aifina.org_archive.v1","schemaVersion":"aifina.org_archive.v1"}"#;
    assert!(verify_org_archive_v1(dup, &blobs, &owner_access(), KNOWN_REQUIRED_SECTIONS).is_err());

    // Control total mismatch detected even with all blobs intact.
    let mut bad_total = manifest;
    bad_total.control_totals_by_book_currency[0].total_minor = "99999".to_owned();
    let bad_total_json = serde_json::to_vec(&bad_total).expect("serialize");
    assert_eq!(
        verify_org_archive_v1(
            &bad_total_json,
            &blobs,
            &owner_access(),
            KNOWN_REQUIRED_SECTIONS
        )
        .unwrap_err()
        .code,
        "aifina.archive.control_total_mismatch"
    );
}
