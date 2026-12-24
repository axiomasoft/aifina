//! Tests for scoped durable pending-attempt recovery (O15, format fencing, rollback).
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
use aifina_studio::adapters::{
    DraftState, form_checkpoint,
    pending_recovery::{
        AttemptOutcome, CommitOutcome, ContinuationStatus, EmbeddedStateToken, FileRecoveryStore,
        OpenedRecovery, OutcomeReconciler, OwnerOutcome, PendingAttemptIntent, PendingChange,
        RECOVERY_FORMAT_V2, RecoveredRowDraft, RecoveryAccessVerifier, RecoveryEnvelope,
        RecoveryOwnerScope, RecoveryPayload,
    },
};
use aifina_studio::domain::form_session::{DirtyConeDag, FormSession};
use serde_json::json;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "aifina-pending-recovery-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp recovery dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct StubVerifier {
    policy_epoch: u64,
    staff_epoch: u64,
    can_read: bool,
}

impl RecoveryAccessVerifier for StubVerifier {
    fn live_policy_epoch(&self, _ctx: &TenantCtx) -> u64 {
        self.policy_epoch
    }
    fn live_staff_epoch(&self, _ctx: &TenantCtx) -> u64 {
        self.staff_epoch
    }
    fn can_read_document(&self, _ctx: &TenantCtx, _schema_id: &str, _document_id: &str) -> bool {
        self.can_read
    }
}

struct StubReconciler(OwnerOutcome);

impl OutcomeReconciler for StubReconciler {
    fn query_outcome(
        &self,
        _ctx: &TenantCtx,
        _scope: &RecoveryOwnerScope,
        _intent: &PendingAttemptIntent,
    ) -> OwnerOutcome {
        self.0.clone()
    }
}

fn ulid(prefix: &str, n: u64) -> PrefixedUlid {
    PrefixedUlid::from_parts(prefix, 0, 0, n).expect("valid ulid")
}

fn rub(minor: i64) -> Money {
    Money::new(minor, CurrencyCode::RUB).expect("valid rub")
}

fn tenant_ctx(tenant: TenantId, org: OrgId, actor: ActorId, policy_epoch: u64) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    }
}

fn build_envelope(
    scope: RecoveryOwnerScope,
    row_id: PrefixedUlid,
    attempt_key: PrefixedUlid,
    raw_and_minor: (&str, i64),
    working_revision: u32,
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
            working_revision,
            recalc_gen: 1,
            qty_scaled11: None,
            price: None,
            amount: Some(rub(amount_minor)),
            currency: CurrencyCode::RUB,
        },
    );
    let payload = RecoveryPayload {
        format_version: RECOVERY_FORMAT_V2.to_owned(),
        owner_scope: scope,
        schema_id: "docs.goods_receipt".to_owned(),
        policy_epoch: 3,
        staff_epoch: 1,
        base_saved_revision: 4,
        base_working_revision: working_revision,
        rows,
        pending_intent: Some(PendingAttemptIntent {
            attempt_key,
            row_id,
            field: "amount".to_owned(),
            expected_revision: working_revision,
            recalc_gen: 1,
            change: PendingChange::Amount {
                value: rub(amount_minor),
            },
            outcome,
        }),
        notifications: vec![note.to_owned()],
        checkpoint: None,
    };
    RecoveryEnvelope::seal(payload).expect("seal envelope")
}

fn assert_no_leak(err: &aifina_core::ProblemDetails, forbidden: &[&str]) {
    assert_eq!(err.status, 403);
    assert_eq!(err.code, "aifina.auth.permission_denied");
    let ref_id = err
        .decision_ref
        .as_deref()
        .expect("safe support reference required");
    assert!(
        ref_id.starts_with("dec_"),
        "unexpected decision_ref: {ref_id}"
    );
    assert!(!err.retryable);
    let haystack = format!(
        "{} {} {} {}",
        err.code,
        err.title,
        err.detail,
        err.hint.as_deref().unwrap_or_default()
    );
    for secret in forbidden {
        assert!(
            !haystack.contains(secret),
            "access denied error leaked '{secret}' in '{haystack}'"
        );
    }
}

#[test]
fn o15_isolates_two_docs_survives_restart_company_switch_and_revocation() {
    let dir = TempDirGuard::new("o15");
    let tenant = TenantId::generate();
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let actor = ActorId::generate();
    let ctx_a = tenant_ctx(tenant.clone(), org_a.clone(), actor.clone(), 3);
    let ctx_b = tenant_ctx(tenant.clone(), org_b.clone(), actor.clone(), 3);
    let ctx_other_actor = tenant_ctx(tenant.clone(), org_a.clone(), ActorId::generate(), 3);
    let ctx_other_tenant = tenant_ctx(TenantId::generate(), org_a.clone(), actor.clone(), 3);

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
    let row_a = ulid("row", 101);
    let row_b = ulid("row", 202);
    let op_a = ulid("cmd", 101);
    let op_b = ulid("cmd", 202);

    let env_a = build_envelope(
        scope_a.clone(),
        row_a.clone(),
        op_a.clone(),
        ("240,50", 24_050),
        7,
        AttemptOutcome::UnknownOutcome,
        "ALPHA_PRIVATE_NOTIFICATION",
    );
    let env_b = build_envelope(
        scope_b.clone(),
        row_b.clone(),
        op_b.clone(),
        ("9,00", 900),
        3,
        AttemptOutcome::Unsent,
        "BETA_PRIVATE_NOTIFICATION",
    );

    // Save two documents of the same schema and drop the store to simulate closing the client.
    {
        let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open store");
        let s1 = store.begin_write(&scope_a, &env_a).expect("stage a");
        assert_eq!(
            store.commit(s1).expect("commit a"),
            CommitOutcome::Committed { journal_seq: 1 }
        );
        let s2 = store.begin_write(&scope_b, &env_b).expect("stage b");
        assert_eq!(
            store.commit(s2).expect("commit b"),
            CommitOutcome::Committed { journal_seq: 1 }
        );
    }

    // Reopen as a fresh client instance (updated client, new session_id).
    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("reopen store");
    let allow = StubVerifier {
        policy_epoch: 3,
        staff_epoch: 1,
        can_read: true,
    };

    // Company B sees zero drafts and zero notifications from Company A.
    assert!(
        store
            .list_scopes_for_caller(&ctx_b, "local-sqlite")
            .expect("list b")
            .is_empty()
    );
    let forbidden = [
        scope_a.document_id.as_str(),
        row_a.as_str(),
        "ALPHA_PRIVATE_NOTIFICATION",
        "240,50",
        "24050",
        org_a.as_str(),
        ctx_a.session_id.as_str(),
    ];
    for (wrong_ctx, wrong_db) in [
        (&ctx_b, "local-sqlite"),
        (&ctx_other_actor, "local-sqlite"),
        (&ctx_other_tenant, "local-sqlite"),
        (&ctx_a, "other-sqlite"),
    ] {
        let err = store
            .open_and_verify(
                wrong_ctx,
                wrong_db,
                &scope_a,
                &allow,
                &StubReconciler(OwnerOutcome::Unavailable),
            )
            .expect_err("foreign scope must be denied");
        assert_no_leak(&err, &forbidden);
    }

    // Return to Company A with a new session_id: both documents remain distinct by row ID.
    let ctx_a_restarted = tenant_ctx(tenant, org_a.clone(), actor, 3);
    let listed = store
        .list_scopes_for_caller(&ctx_a_restarted, "local-sqlite")
        .expect("list a");
    assert_eq!(listed, vec![scope_a.clone(), scope_b.clone()]);

    // Reconcile doc_a using the real /api/v1/ui/form-preview JSON receipt shape.
    let http_receipt = json!({
        "ackClientOpId": op_a.to_string(),
        "documentId": scope_a.document_id,
        "instanceId": scope_a.instance_id,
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
    let outcome_a = OwnerOutcome::from_form_preview_response(
        &scope_a,
        "docs.goods_receipt",
        env_a.payload.pending_intent.as_ref().expect("intent"),
        &http_receipt,
    )
    .expect("parse real form-preview receipt");
    match store
        .open_and_verify(
            &ctx_a_restarted,
            "local-sqlite",
            &scope_a,
            &allow,
            &StubReconciler(outcome_a),
        )
        .expect("open a")
        .expect("exists a")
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
            continuation.ensure_can_continue().expect("can continue");
            assert_eq!(envelope.payload.rows[row_a.as_str()].raw_input, "240,50");
            assert_eq!(
                envelope.payload.notifications,
                vec!["ALPHA_PRIVATE_NOTIFICATION"]
            );
            assert!(!envelope.payload.rows.contains_key(row_b.as_str()));
            assert_eq!(
                envelope.payload.pending_intent.expect("intent").outcome,
                AttemptOutcome::Confirmed {
                    applied_revision: 8
                }
            );
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    }
    match store
        .open_and_verify(
            &ctx_a_restarted,
            "local-sqlite",
            &scope_b,
            &allow,
            &StubReconciler(OwnerOutcome::Unavailable),
        )
        .expect("open b")
        .expect("exists b")
    {
        OpenedRecovery::V2 {
            envelope,
            continuation,
        } => {
            assert_eq!(
                continuation,
                ContinuationStatus::ReadyToRetry { attempt_key: op_b }
            );
            assert_eq!(envelope.payload.rows[row_b.as_str()].raw_input, "9,00");
            assert_eq!(
                envelope.payload.notifications,
                vec!["BETA_PRIVATE_NOTIFICATION"]
            );
            assert!(!envelope.payload.rows.contains_key(row_a.as_str()));
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    }

    // Revocation checks (policy epoch, staff epoch, read permission): safe support ref only, no deletion.
    for verifier in [
        StubVerifier {
            policy_epoch: 4,
            staff_epoch: 1,
            can_read: true,
        },
        StubVerifier {
            policy_epoch: 3,
            staff_epoch: 2,
            can_read: true,
        },
        StubVerifier {
            policy_epoch: 3,
            staff_epoch: 1,
            can_read: false,
        },
    ] {
        let err = store
            .open_and_verify(
                &ctx_a_restarted,
                "local-sqlite",
                &scope_a,
                &verifier,
                &StubReconciler(OwnerOutcome::NotApplied),
            )
            .expect_err("revoked caller must be denied");
        assert_no_leak(&err, &forbidden);
    }
    assert!(store.raw_bytes(&scope_a).expect("raw").is_some());
}

#[test]
fn incompatible_future_format_and_tampered_digest_preserve_bytes_and_close_writes() {
    let dir = TempDirGuard::new("incompatible");
    let tenant = TenantId::generate();
    let org = OrgId::generate();
    let actor = ActorId::generate();
    let ctx = tenant_ctx(tenant.clone(), org.clone(), actor.clone(), 3);
    let scope = RecoveryOwnerScope {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        database_id: "local-sqlite".to_owned(),
        document_id: "doc_01J0000000000000000000000F".to_owned(),
        instance_id: "tab-f".to_owned(),
    };
    let future_bytes =
        br#"{"formatVersion":"aifina.form_recovery/v99","futureField":"keep-for-v99-reader"}"#;
    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    store
        .seed_raw_record(&scope, future_bytes)
        .expect("seed future format");

    let allow = StubVerifier {
        policy_epoch: 3,
        staff_epoch: 1,
        can_read: true,
    };
    let err = store
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope,
            &allow,
            &StubReconciler(OwnerOutcome::NotApplied),
        )
        .expect_err("v99 must be rejected");
    assert_eq!(err.status, 422);
    assert_eq!(err.code, "aifina.studio.incompatible_recovery_format");
    assert!(store.is_slot_write_closed(&scope));

    // Attempted overwrite must fail closed and leave bytes byte-for-byte identical.
    let v2 = build_envelope(
        scope.clone(),
        ulid("row", 1),
        ulid("cmd", 1),
        ("100,00", 10_000),
        1,
        AttemptOutcome::Unsent,
        "new",
    );
    let write_err = store
        .begin_write(&scope, &v2)
        .expect_err("writes must stay closed");
    assert_eq!(write_err.status, 422);
    assert_eq!(write_err.code, "aifina.studio.recovery_write_closed");
    assert_eq!(
        store.raw_bytes(&scope).expect("raw").as_deref(),
        Some(future_bytes.as_slice())
    );

    // Tampered v2 envelope also closes writes without destroying original bytes.
    let scope_t = RecoveryOwnerScope {
        instance_id: "tab-tampered".to_owned(),
        ..scope
    };
    let valid = build_envelope(
        scope_t.clone(),
        ulid("row", 2),
        ulid("cmd", 2),
        ("50,00", 5_000),
        2,
        AttemptOutcome::Unsent,
        "ok",
    );
    let mut tampered = serde_json::to_value(&valid).expect("json");
    tampered["notifications"] = json!(["tampered"]);
    let tampered_bytes = serde_json::to_vec(&tampered).expect("vec");
    store
        .seed_raw_record(&scope_t, &tampered_bytes)
        .expect("seed tampered");
    let err = store
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope_t,
            &allow,
            &StubReconciler(OwnerOutcome::NotApplied),
        )
        .expect_err("tampered envelope must fail integrity");
    assert_eq!(err.code, "aifina.studio.incompatible_recovery_format");
    assert!(store.is_slot_write_closed(&scope_t));
    assert_eq!(
        store.raw_bytes(&scope_t).expect("raw").as_deref(),
        Some(tampered_bytes.as_slice())
    );
}

#[test]
fn legacy_v1_form_checkpoint_reads_compatibly_and_stays_immutable() {
    let dir = TempDirGuard::new("legacy-v1");
    let tenant = TenantId::generate();
    let org = OrgId::generate();
    let actor = ActorId::generate();
    let ctx = tenant_ctx(tenant.clone(), org.clone(), actor.clone(), 3);
    let scope = RecoveryOwnerScope {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        database_id: "local-sqlite".to_owned(),
        document_id: "doc_01J0000000000000000000000L".to_owned(),
        instance_id: "tab-legacy".to_owned(),
    };

    let row1 = ulid("row", 1);
    let dag = DirtyConeDag::new([("amount".into(), "sum".into())]).expect("dag");
    let form = FormSession::new(
        BTreeMap::from([(row1.clone(), BTreeMap::new())]),
        CurrencyCode::RUB,
        2,
        dag,
    )
    .expect("form");
    let token = form_checkpoint(&form).expect("checkpoint");
    let embedded = EmbeddedStateToken::from_state_token(&token);
    let legacy_bytes = serde_json::to_vec(&embedded).expect("serialize legacy v1");

    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    store
        .seed_raw_record(&scope, &legacy_bytes)
        .expect("seed v1");

    // Revoked caller cannot inspect legacy v1 bytes either.
    let denied = store
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope,
            &StubVerifier {
                policy_epoch: 3,
                staff_epoch: 1,
                can_read: false,
            },
            &StubReconciler(OwnerOutcome::Unavailable),
        )
        .expect_err("denied legacy read");
    assert_no_leak(&denied, &[row1.as_str(), "RUB"]);

    let allow = StubVerifier {
        policy_epoch: 3,
        staff_epoch: 1,
        can_read: true,
    };
    match store
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope,
            &allow,
            &StubReconciler(OwnerOutcome::Unavailable),
        )
        .expect("legacy read")
        .expect("some legacy")
    {
        OpenedRecovery::LegacyV1 {
            digest_hex,
            currency,
            row_keys,
            sequence,
            ..
        } => {
            assert_eq!(digest_hex, embedded.digest);
            assert_eq!(currency, "RUB");
            assert_eq!(sequence, 0);
            assert_eq!(row_keys, vec![row1.to_string()]);
        }
        OpenedRecovery::V2 { .. } => panic!("expected legacy v1"),
    }
    assert!(store.is_slot_write_closed(&scope));
    assert_eq!(
        store.raw_bytes(&scope).expect("raw").as_deref(),
        Some(legacy_bytes.as_slice())
    );
}

#[test]
fn crash_before_and_after_commit_reconciliation_mismatch_and_rollback_journal() {
    let dir = TempDirGuard::new("tx-crash");
    let tenant = TenantId::generate();
    let org = OrgId::generate();
    let actor = ActorId::generate();
    let ctx = tenant_ctx(tenant.clone(), org.clone(), actor.clone(), 3);
    let scope = RecoveryOwnerScope {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        database_id: "local-sqlite".to_owned(),
        document_id: "doc_01J0000000000000000000000T".to_owned(),
        instance_id: "tab-tx".to_owned(),
    };
    let row = ulid("row", 42);
    let op1 = ulid("cmd", 1);
    let op2 = ulid("cmd", 2);
    let allow = StubVerifier {
        policy_epoch: 3,
        staff_epoch: 1,
        can_read: true,
    };

    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    // Baseline committed revision 7.
    let env1 = build_envelope(
        scope.clone(),
        row.clone(),
        op1.clone(),
        ("100,00", 10_000),
        7,
        AttemptOutcome::Confirmed {
            applied_revision: 7,
        },
        "rev-7",
    );
    let s1 = store.begin_write(&scope, &env1).expect("stage 1");
    assert_eq!(
        store.commit(s1).expect("commit 1"),
        CommitOutcome::Committed { journal_seq: 1 }
    );

    // Crash BEFORE commit: staged write is aborted / dropped; rev 7 remains intact.
    let env2 = build_envelope(
        scope.clone(),
        row.clone(),
        op2.clone(),
        ("250,00", 25_000),
        8,
        AttemptOutcome::UnknownOutcome,
        "rev-8",
    );
    let s_aborted = store.begin_write(&scope, &env2).expect("stage abort");
    store.abort(s_aborted).expect("abort");
    let s_dropped = store.begin_write(&scope, &env2).expect("stage drop");
    drop(s_dropped);
    assert_eq!(store.journal_entries(&scope).expect("journal").len(), 1);
    let legacy = DraftState::default();
    let legacy_receipt = legacy
        .edit(json!({
            "rowId": row.to_string(),
            "field": "amount",
            "value": { "minor": "10000", "currency": "RUB" },
            "clientOpId": op1.to_string(),
        }))
        .expect("legacy handler works on rollback before commit");
    assert_eq!(legacy_receipt.sequence, 1);

    // Crash AFTER commit (response lost): committed on disk, idempotent replay avoids duplicate entry.
    let s2 = store.begin_write(&scope, &env2).expect("stage 2");
    assert_eq!(
        store.commit(s2).expect("commit 2"),
        CommitOutcome::Committed { journal_seq: 2 }
    );
    let s2_replay = store.begin_write(&scope, &env2).expect("stage 2 replay");
    assert_eq!(
        store.commit(s2_replay).expect("commit 2 replay"),
        CommitOutcome::AlreadyCommitted { journal_seq: 2 }
    );
    assert_eq!(store.journal_entries(&scope).expect("journal").len(), 2);

    // Reopen fresh store: while owner is unavailable, continuation is blocked.
    drop(store);
    let mut reopened = FileRecoveryStore::open_dir(&dir.0).expect("reopen");
    match reopened
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope,
            &allow,
            &StubReconciler(OwnerOutcome::Unavailable),
        )
        .expect("open unavailable")
        .expect("some")
    {
        OpenedRecovery::V2 { continuation, .. } => {
            assert_eq!(continuation, ContinuationStatus::BlockedUnknownOutcome);
            let err = continuation
                .ensure_can_continue()
                .expect_err("must block second edit");
            assert_eq!(err.code, "aifina.studio.unknown_outcome_pending");
            assert_eq!(err.status, 409);
        }
        OpenedRecovery::LegacyV1 { .. } => panic!("expected v2"),
    }

    // Mismatched confirmation (different amount) must be rejected without advancing.
    let mismatch = reopened
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope,
            &allow,
            &StubReconciler(OwnerOutcome::Applied {
                attempt_key: op2.clone(),
                row_id: row.clone(),
                field: "amount".to_owned(),
                applied_revision: 9,
                recalc_gen: 1,
                change: PendingChange::Amount { value: rub(99_999) },
            }),
        )
        .expect_err("mismatched confirmation must fail");
    assert_eq!(mismatch.code, "aifina.studio.reconciliation_mismatch");
    assert_eq!(mismatch.status, 409);

    // Revision overflow (u32::MAX) during reconciliation must fail closed instead of wrapping.
    let scope_max = RecoveryOwnerScope {
        instance_id: "tab-max".to_owned(),
        ..scope.clone()
    };
    let op_max = ulid("cmd", 99);
    let env_max = build_envelope(
        scope_max.clone(),
        row.clone(),
        op_max.clone(),
        ("1,00", 100),
        u32::MAX,
        AttemptOutcome::UnknownOutcome,
        "max-rev",
    );
    let sm = reopened
        .begin_write(&scope_max, &env_max)
        .expect("stage max");
    reopened.commit(sm).expect("commit max");
    let overflow = reopened
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope_max,
            &allow,
            &StubReconciler(OwnerOutcome::Applied {
                attempt_key: op_max,
                row_id: row,
                field: "amount".to_owned(),
                applied_revision: u32::MAX,
                recalc_gen: 1,
                change: PendingChange::Amount { value: rub(100) },
            }),
        )
        .expect_err("u32::MAX overflow must fail closed");
    assert_eq!(overflow.code, "aifina.studio.reconciliation_mismatch");
    assert_eq!(overflow.status, 409);

    // Rollback barrier after commit: halt writes, inspect append-only journal, verify zero loss.
    reopened.halt_writes();
    let halted = reopened
        .begin_write(&scope, &env2)
        .expect_err("halted writes must return 503");
    assert_eq!(halted.status, 503);
    let journal = reopened.journal_entries(&scope).expect("journal");
    assert_eq!(journal.len(), 2);
    assert_eq!(journal[0].attempt_key.as_ref(), Some(&op1));
    assert_eq!(journal[1].attempt_key.as_ref(), Some(&op2));
    assert_eq!(journal[1].working_revision, 8);
}
