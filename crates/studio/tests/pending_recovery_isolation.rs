//! O15 isolation, real backend receipt parity, revocation, and confirmed continuation tests.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, Money, OrgId, PrefixedUlid, SessionId,
    TenantCtx, TenantId,
};
use aifina_studio::adapters::pending_recovery::{
    AttemptOutcome, CommitOutcome, ContinuationStatus, FileRecoveryStore, OpenedRecovery,
    OwnerOutcome, PendingAttemptIntent, PendingChange, RECOVERY_FORMAT_V2, ReceiptIndexReconciler,
    RecoveredRowDraft, RecoveryEnvelope, RecoveryOwnerScope, RecoveryPayload,
    TenantPolicyAccessVerifier,
};
use serde_json::json;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "aifina-pr-iso-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ulid(prefix: &str, n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts(prefix, 0, 0, n).expect("valid ulid")
}

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid rub")
}

fn tenant_ctx(tenant: TenantId, org: OrgId, actor: ActorId, policy: u64, staff: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: policy,
        staff_epoch: staff,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_envelope(
    scope: RecoveryOwnerScope,
    row_id: PrefixedUlid,
    attempt_key: PrefixedUlid,
    raw_and_minor: (&str, i64),
    expected_seq: u32,
    next_gen: u32,
    outcome: AttemptOutcome,
    note: &str,
) -> RecoveryEnvelope {
    let (raw_input, amount_minor) = raw_and_minor;
    let mut rows = BTreeMap::new();
    rows.insert(
        row_id.to_string(),
        RecoveredRowDraft {
            row_id: row_id.clone(),
            field: "amount".to_owned(),
            raw_input: raw_input.to_owned(),
            saved_revision: 4,
            working_revision: expected_seq,
            recalc_gen: expected_seq,
            qty_scaled11: None,
            price: None,
            amount: Some(rub(amount_minor)),
            currency: CurrencyCode::RUB,
        },
    );
    RecoveryEnvelope::seal(RecoveryPayload {
        format_version: RECOVERY_FORMAT_V2.to_owned(),
        owner_scope: scope,
        schema_id: "docs.goods_receipt".to_owned(),
        policy_epoch: 3,
        staff_epoch: 1,
        base_saved_revision: 4,
        base_working_revision: expected_seq,
        rows,
        pending_intent: Some(PendingAttemptIntent {
            attempt_key,
            row_id,
            field: "amount".to_owned(),
            expected_revision: expected_seq,
            recalc_gen: next_gen,
            change: PendingChange::Amount {
                value: rub(amount_minor),
            },
            outcome,
        }),
        notifications: vec![note.to_owned()],
        checkpoint: None,
    })
    .expect("seal envelope")
}

fn assert_no_leak(err: &aifina_core::ProblemDetails, forbidden: &[&str]) {
    assert_eq!(err.status, 403);
    assert!(
        err.code == "aifina.auth.permission_denied" || err.code == "axioma.auth.permission_denied",
        "unexpected code: {}",
        err.code
    );
    let ref_id = err.decision_ref.as_deref().expect("decision_ref required");
    assert!(ref_id.starts_with("dec_"));
    assert!(!err.retryable);
    let text = format!(
        "{} {} {} {}",
        err.code,
        err.title,
        err.detail,
        err.hint.as_deref().unwrap_or_default()
    );
    for secret in forbidden {
        assert!(!text.contains(secret), "leaked '{secret}' in '{text}'");
    }
}

#[test]
fn o15_real_receipt_cascade_gen_confirmation_reseal_and_second_edit() {
    let dir = TempDirGuard::new("o15-reseal");
    let tenant = TenantId::generate();
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let actor = ActorId::generate();
    let ctx_a1 = tenant_ctx(tenant.clone(), org_a.clone(), actor.clone(), 3, 1);
    let ctx_a2 = tenant_ctx(tenant.clone(), org_a.clone(), actor.clone(), 3, 1);
    let ctx_b = tenant_ctx(tenant.clone(), org_b.clone(), actor.clone(), 3, 1);
    let ctx_other_actor = tenant_ctx(tenant.clone(), org_a.clone(), ActorId::generate(), 3, 1);
    let ctx_other_tenant = tenant_ctx(TenantId::generate(), org_a.clone(), actor.clone(), 3, 1);

    let scope_a = RecoveryOwnerScope {
        tenant_id: tenant.clone(),
        org_id: org_a.clone(),
        actor_id: actor.clone(),
        database_id: "local-sqlite".to_owned(),
        document_id: "doc_01J0000000000000000000000A".to_owned(),
        instance_id: "tab-a".to_owned(),
    };
    let scope_b = RecoveryOwnerScope {
        document_id: "doc_01J0000000000000000000000B".to_owned(),
        instance_id: "tab-b".to_owned(),
        ..scope_a.clone()
    };
    let (row_a, row_b) = (ulid("row", 101), ulid("row", 202));
    let (op_a1, op_a2, op_b) = (ulid("cmd", 101), ulid("cmd", 102), ulid("cmd", 202));

    let mut verifier = TenantPolicyAccessVerifier::new();
    verifier.set_org_epochs(tenant.clone(), org_a.clone(), 3, 1);
    verifier.set_org_epochs(tenant.clone(), org_b.clone(), 3, 1);
    verifier.grant_read(
        tenant.clone(),
        org_a.clone(),
        actor.clone(),
        scope_a.document_id.clone(),
    );
    verifier.grant_read(
        tenant.clone(),
        org_a.clone(),
        actor.clone(),
        scope_b.document_id.clone(),
    );

    // Save two docs with expected_seq=7 -> next_gen=8 (matching live analytics.rs cascadeGen == sequence).
    let env_a = build_envelope(
        scope_a.clone(),
        row_a.clone(),
        op_a1.clone(),
        ("240,50", 24_050),
        7,
        8,
        AttemptOutcome::UnknownOutcome,
        "ALPHA_PRIVATE_NOTIFICATION",
    );
    let env_b = build_envelope(
        scope_b.clone(),
        row_b.clone(),
        op_b.clone(),
        ("9,00", 900),
        3,
        4,
        AttemptOutcome::Unsent,
        "BETA_PRIVATE_NOTIFICATION",
    );
    {
        let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
        let s1 = store
            .begin_write(&ctx_a1, "local-sqlite", &scope_a, &env_a, None, &verifier)
            .expect("stage a");
        assert_eq!(
            store.commit(s1).expect("commit a"),
            CommitOutcome::Committed { journal_seq: 1 }
        );
        let s2 = store
            .begin_write(&ctx_a1, "local-sqlite", &scope_b, &env_b, None, &verifier)
            .expect("stage b");
        assert_eq!(
            store.commit(s2).expect("commit b"),
            CommitOutcome::Committed { journal_seq: 1 }
        );
    }

    // Reopen as restarted client (new session_id). Empty ReceiptIndexReconciler stays blocked.
    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("reopen");
    let empty_reconciler = ReceiptIndexReconciler::new();
    match store
        .open_and_verify(
            &ctx_a2,
            "local-sqlite",
            &scope_a,
            &verifier,
            &empty_reconciler,
        )
        .expect("open blocked")
        .expect("some")
    {
        OpenedRecovery::V2 { continuation, .. } => {
            assert_eq!(continuation, ContinuationStatus::BlockedUnknownOutcome);
            assert_eq!(
                continuation
                    .ensure_can_continue()
                    .expect_err("block")
                    .status,
                409
            );
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    }

    // Mismatched legacy cascadeGen=1 with sequence=8 is rejected (T11-01).
    let bad_receipt = json!({
        "status": "applied",
        "ackClientOpId": op_a1.to_string(),
        "documentId": scope_a.document_id,
        "instanceId": "old-session-tab",
        "schemaId": "docs.goods_receipt",
        "sequence": 8,
        "cascadeGen": 1,
        "patch": [{
            "op": "replace",
            "path": format!("/rows/{row_a}/amount"),
            "value": { "minor": "24050", "currency": "RUB" }
        }],
        "total": { "minor": "24050", "currency": "RUB" }
    });
    assert_eq!(
        OwnerOutcome::from_form_preview_response(
            &scope_a,
            "docs.goods_receipt",
            env_a.payload.pending_intent.as_ref().expect("intent"),
            &bad_receipt,
        )
        .expect_err("mismatched cascadeGen must fail")
        .status,
        409
    );

    // Real QueryAttemptOutcome response across sessions has sequence == cascadeGen == 8.
    let real_q1 = json!({
        "status": "applied",
        "ackClientOpId": op_a1.to_string(),
        "documentId": scope_a.document_id,
        "instanceId": "old-session-tab",
        "schemaId": "docs.goods_receipt",
        "sequence": 8,
        "revision": 0,
        "cascadeGen": 8,
        "patch": [{
            "op": "replace",
            "path": format!("/rows/{row_a}/amount"),
            "value": { "minor": "24050", "currency": "RUB" }
        }],
        "total": { "minor": "24050", "currency": "RUB" }
    });
    let mut reconciler = ReceiptIndexReconciler::new();
    reconciler.record_response(
        &ctx_a2,
        scope_a.document_id.clone(),
        "docs.goods_receipt".to_owned(),
        op_a1.clone(),
        real_q1,
    );

    // Confirmed envelope must have valid integrity_blake3, updated row rev=8, and persist cleanly (T11-04).
    let confirmed_env = match store
        .open_and_verify(&ctx_a2, "local-sqlite", &scope_a, &verifier, &reconciler)
        .expect("reconcile a")
        .expect("some")
    {
        OpenedRecovery::V2 {
            envelope,
            continuation,
        } => {
            assert_eq!(
                continuation,
                ContinuationStatus::ReconciledApplied {
                    applied_revision: 8
                }
            );
            envelope
                .verify()
                .expect("confirmed envelope must stay valid");
            assert_eq!(envelope.payload.base_working_revision, 8);
            assert_eq!(envelope.payload.rows[row_a.as_str()].working_revision, 8);
            assert_eq!(envelope.payload.rows[row_a.as_str()].recalc_gen, 8);
            assert_eq!(envelope.payload.rows[row_a.as_str()].raw_input, "240,50");
            assert!(!envelope.payload.rows.contains_key(row_b.as_str()));
            *envelope
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    };
    let sc = store
        .begin_write(
            &ctx_a2,
            "local-sqlite",
            &scope_a,
            &confirmed_env,
            Some(7),
            &verifier,
        )
        .expect("stage confirmed");
    assert_eq!(
        store.commit(sc).expect("commit confirmed"),
        CommitOutcome::Committed { journal_seq: 2 }
    );

    // Second edit advances 8 -> 9 with cascadeGen == 9 and preserves doc B independently.
    let env_a2 = build_envelope(
        scope_a.clone(),
        row_a.clone(),
        op_a2.clone(),
        ("300,00", 30_000),
        8,
        9,
        AttemptOutcome::UnknownOutcome,
        "ALPHA_SECOND_EDIT",
    );
    let s3 = store
        .begin_write(
            &ctx_a2,
            "local-sqlite",
            &scope_a,
            &env_a2,
            Some(8),
            &verifier,
        )
        .expect("stage 2nd edit");
    assert_eq!(
        store.commit(s3).expect("commit 2nd edit"),
        CommitOutcome::Committed { journal_seq: 3 }
    );
    reconciler.record_response(
        &ctx_a2,
        scope_a.document_id.clone(),
        "docs.goods_receipt".to_owned(),
        op_a2,
        json!({
            "status": "applied",
            "ackClientOpId": ulid("cmd", 102).to_string(),
            "documentId": scope_a.document_id,
            "instanceId": "tab-a",
            "schemaId": "docs.goods_receipt",
            "sequence": 9,
            "revision": 0,
            "cascadeGen": 9,
            "patch": [{
                "op": "replace",
                "path": format!("/rows/{row_a}/amount"),
                "value": { "minor": "30000", "currency": "RUB" }
            }],
            "total": { "minor": "30000", "currency": "RUB" }
        }),
    );
    match store
        .open_and_verify(&ctx_a2, "local-sqlite", &scope_a, &verifier, &reconciler)
        .expect("open 2nd")
        .expect("some")
    {
        OpenedRecovery::V2 {
            envelope,
            continuation,
        } => {
            assert_eq!(
                continuation,
                ContinuationStatus::ReconciledApplied {
                    applied_revision: 9
                }
            );
            envelope.verify().expect("valid 2nd envelope");
            assert_eq!(envelope.payload.rows[row_a.as_str()].working_revision, 9);
            assert_eq!(
                envelope.payload.rows[row_a.as_str()].amount,
                Some(rub(30_000))
            );
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    }

    // Company B and foreign actors/tenants see 0 scopes and get safe 403 across ALL public methods (T11-03).
    assert!(
        store
            .list_scopes_for_caller(&ctx_b, "local-sqlite", &verifier)
            .expect("list b")
            .is_empty()
    );
    let forbidden = [
        scope_a.document_id.as_str(),
        row_a.as_str(),
        "ALPHA_PRIVATE_NOTIFICATION",
        "ALPHA_SECOND_EDIT",
        "240,50",
        "30000",
        org_a.as_str(),
        ctx_a1.session_id.as_str(),
    ];
    for (wrong_ctx, wrong_db) in [
        (&ctx_b, "local-sqlite"),
        (&ctx_other_actor, "local-sqlite"),
        (&ctx_other_tenant, "local-sqlite"),
        (&ctx_a2, "other-sqlite"),
    ] {
        assert_no_leak(
            &store
                .open_and_verify(wrong_ctx, wrong_db, &scope_a, &verifier, &reconciler)
                .expect_err("open denied"),
            &forbidden,
        );
        assert_no_leak(
            &store
                .journal_entries(wrong_ctx, wrong_db, &scope_a, &verifier)
                .expect_err("journal denied"),
            &forbidden,
        );
        assert_no_leak(
            &store
                .begin_write(wrong_ctx, wrong_db, &scope_a, &env_a2, Some(8), &verifier)
                .expect_err("write denied"),
            &forbidden,
        );
    }

    // Revocation (policy epoch, staff epoch, read permission) blocks list, open, journal, and write.
    let mut revoked_policy = verifier.clone();
    revoked_policy.set_org_epochs(tenant.clone(), org_a.clone(), 4, 1);
    let mut revoked_staff = verifier.clone();
    revoked_staff.set_org_epochs(tenant.clone(), org_a.clone(), 3, 2);
    let mut revoked_read = verifier;
    revoked_read.revoke_read(&tenant, &org_a, &actor, &scope_a.document_id);
    for rev_v in [revoked_policy, revoked_staff, revoked_read] {
        assert!(
            !store
                .list_scopes_for_caller(&ctx_a2, "local-sqlite", &rev_v)
                .expect("revoked list")
                .contains(&scope_a)
        );
        assert_no_leak(
            &store
                .open_and_verify(&ctx_a2, "local-sqlite", &scope_a, &rev_v, &reconciler)
                .expect_err("revoked open"),
            &forbidden,
        );
        assert_no_leak(
            &store
                .journal_entries(&ctx_a2, "local-sqlite", &scope_a, &rev_v)
                .expect_err("revoked journal"),
            &forbidden,
        );
        assert_no_leak(
            &store
                .begin_write(&ctx_a2, "local-sqlite", &scope_a, &env_a2, Some(8), &rev_v)
                .expect_err("revoked write"),
            &forbidden,
        );
    }
}
