//! Crash atomicity, concurrent writer serialization, CAS/idempotency conflict, and rollback transfer tests.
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
    DraftState,
    pending_recovery::{
        AttemptOutcome, CommitOutcome, FileRecoveryStore, PendingAttemptIntent, PendingChange,
        RECOVERY_FORMAT_V2, ReceiptIndexReconciler, RecoveredRowDraft, RecoveryEnvelope,
        RecoveryOwnerScope, RecoveryPayload, TenantPolicyAccessVerifier,
    },
};
use serde_json::json;

static DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("aifina-pr-rb-{label}-{}-{seq}", std::process::id()));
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

fn setup() -> (TenantCtx, RecoveryOwnerScope, TenantPolicyAccessVerifier) {
    let (tenant, org, actor) = (TenantId::generate(), OrgId::generate(), ActorId::generate());
    let ctx = TenantCtx {
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        actor_id: actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 3,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: BTreeMap::new(),
    };
    let scope = RecoveryOwnerScope {
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        actor_id: actor.clone(),
        database_id: "local-sqlite".to_owned(),
        document_id: "doc_01J0000000000000000000000T".to_owned(),
        instance_id: "tab-tx".to_owned(),
    };
    let mut verifier = TenantPolicyAccessVerifier::new();
    verifier.set_org_epochs(tenant, org, 3, 1);
    verifier.grant_read(
        ctx.tenant_id.clone(),
        ctx.org_id.clone(),
        actor,
        scope.document_id.clone(),
    );
    (ctx, scope, verifier)
}

fn env(
    scope: RecoveryOwnerScope,
    row: PrefixedUlid,
    op: PrefixedUlid,
    raw: &str,
    minor: i64,
    seq: u32,
    outcome: AttemptOutcome,
) -> RecoveryEnvelope {
    let mut rows = BTreeMap::new();
    rows.insert(
        row.to_string(),
        RecoveredRowDraft {
            row_id: row.clone(),
            field: "amount".to_owned(),
            raw_input: raw.to_owned(),
            saved_revision: 4,
            working_revision: seq,
            recalc_gen: seq,
            qty_scaled11: None,
            price: None,
            amount: Some(rub(minor)),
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
        base_working_revision: seq,
        rows,
        pending_intent: Some(PendingAttemptIntent {
            attempt_key: op,
            row_id: row,
            field: "amount".to_owned(),
            expected_revision: seq,
            recalc_gen: seq.saturating_add(1),
            change: PendingChange::Amount { value: rub(minor) },
            outcome,
        }),
        notifications: vec!["note".to_owned()],
        checkpoint: None,
    })
    .expect("seal")
}

#[test]
fn atomic_bundle_crash_concurrency_cas_conflict_and_rollback_transfer() {
    let dir = TempDirGuard::new("atomic-cas");
    let target_dir = TempDirGuard::new("rollback-target");
    let (ctx, scope, verifier) = setup();
    let (row, op1, op2, op3) = (
        ulid("row", 42),
        ulid("cmd", 1),
        ulid("cmd", 2),
        ulid("cmd", 3),
    );

    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    let e1 = env(
        scope.clone(),
        row.clone(),
        op1.clone(),
        "100,00",
        10_000,
        7,
        AttemptOutcome::Confirmed {
            applied_revision: 7,
        },
    );
    let e2 = env(
        scope.clone(),
        row.clone(),
        op2.clone(),
        "250,00",
        25_000,
        8,
        AttemptOutcome::UnknownOutcome,
    );
    let e2_conflict = env(
        scope.clone(),
        row.clone(),
        op2,
        "999,00",
        99_900,
        8,
        AttemptOutcome::UnknownOutcome,
    );
    let e3 = env(
        scope.clone(),
        row.clone(),
        op3,
        "300,00",
        30_000,
        9,
        AttemptOutcome::Unsent,
    );
    let e4 = env(
        scope.clone(),
        row.clone(),
        ulid("cmd", 4),
        "400,00",
        40_000,
        9,
        AttemptOutcome::Unsent,
    );

    let s1 = store
        .begin_write(&ctx, "local-sqlite", &scope, &e1, None, &verifier)
        .expect("s1");
    assert_eq!(
        store.commit(s1).expect("c1"),
        CommitOutcome::Committed { journal_seq: 1 }
    );

    // Crash BEFORE commit: abort, drop, and leftover truncated staging file leave seq 1 intact.
    let sa = store
        .begin_write(&ctx, "local-sqlite", &scope, &e2, Some(7), &verifier)
        .expect("sa");
    store.abort(sa).expect("abort");
    drop(
        store
            .begin_write(&ctx, "local-sqlite", &scope, &e2, Some(7), &verifier)
            .expect("sd"),
    );
    fs::write(
        dir.0
            .join(format!("{}.staging.999.tmp", scope.slot_key().expect("k"))),
        b"{truncated",
    )
    .expect("crash tmp");
    assert_eq!(
        store
            .journal_entries(&ctx, "local-sqlite", &scope, &verifier)
            .expect("j1")
            .len(),
        1
    );

    // Crash AFTER commit: idempotent replay returns AlreadyCommitted without duplicating history.
    let s2 = store
        .begin_write(&ctx, "local-sqlite", &scope, &e2, Some(7), &verifier)
        .expect("s2");
    assert_eq!(
        store.commit(s2).expect("c2"),
        CommitOutcome::Committed { journal_seq: 2 }
    );
    let s2r = store
        .begin_write(&ctx, "local-sqlite", &scope, &e2, Some(7), &verifier)
        .expect("s2r");
    assert_eq!(
        store.commit(s2r).expect("c2r"),
        CommitOutcome::AlreadyCommitted { journal_seq: 2 }
    );

    // Conflicting reuse of op2 & stale base revision both fail with 409 (T11-07).
    let sc = store
        .begin_write(
            &ctx,
            "local-sqlite",
            &scope,
            &e2_conflict,
            Some(7),
            &verifier,
        )
        .expect("sc");
    assert_eq!(
        store.commit(sc).expect_err("conflict").code,
        "aifina.studio.idempotency_conflict"
    );
    let ss = store
        .begin_write(&ctx, "local-sqlite", &scope, &e3, Some(7), &verifier)
        .expect("ss");
    assert_eq!(
        store.commit(ss).expect_err("stale rev").code,
        "aifina.studio.revision_conflict"
    );

    // Concurrent race between two writers on rev 8: exactly one commits seq 3, the other gets 409.
    let results = std::thread::scope(|s| {
        let (p, c, sc_ref, v, e3_ref, e4_ref) = (&dir.0, &ctx, &scope, &verifier, &e3, &e4);
        let h1 = s.spawn(move || {
            let mut st = FileRecoveryStore::open_dir(p).expect("open w1");
            let staged = st
                .begin_write(c, "local-sqlite", sc_ref, e3_ref, Some(8), v)
                .expect("stage w1");
            st.commit(staged)
        });
        let h2 = s.spawn(move || {
            let mut st = FileRecoveryStore::open_dir(p).expect("open w2");
            let staged = st
                .begin_write(c, "local-sqlite", sc_ref, e4_ref, Some(8), v)
                .expect("stage w2");
            st.commit(staged)
        });
        (h1.join().expect("j1"), h2.join().expect("j2"))
    });
    let (ok_count, conflict_count) =
        [results.0, results.1]
            .into_iter()
            .fold((0, 0), |(o, c), r| match r {
                Ok(CommitOutcome::Committed { journal_seq: 3 }) => (o + 1, c),
                Err(e) if e.status == 409 => (o, c + 1),
                other => panic!("unexpected race outcome: {other:?}"),
            });
    assert_eq!((ok_count, conflict_count), (1, 1));
    let journal = store
        .journal_entries(&ctx, "local-sqlite", &scope, &verifier)
        .expect("j3");
    assert_eq!(
        journal.iter().map(|e| e.journal_seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );

    // Transfer BEFORE halt is rejected; durable halt blocks a SECOND independent store instance (T11-08).
    let mut target = FileRecoveryStore::open_dir(&target_dir.0).expect("open target");
    assert_eq!(
        store
            .transfer_accepted_to(&mut target, &ctx, "local-sqlite", &scope, &verifier)
            .expect_err("requires halt")
            .status,
        409
    );
    store.halt_writes().expect("halt");
    let mut second = FileRecoveryStore::open_dir(&dir.0).expect("open second");
    assert!(second.is_writes_halted());
    assert_eq!(
        second
            .begin_write(&ctx, "local-sqlite", &scope, &e3, Some(9), &verifier)
            .expect_err("503")
            .status,
        503
    );

    // Transfer accepted entries to clean target store, verify zero loss, idempotency, and legacy reader.
    let summary = store
        .transfer_accepted_to(&mut target, &ctx, "local-sqlite", &scope, &verifier)
        .expect("transfer");
    assert_eq!(summary.entries_transferred, 3);
    assert_eq!(summary.latest_working_revision, 9);
    assert_eq!(summary.rollback_owner, "release_operator/support");
    assert_eq!(
        store
            .transfer_accepted_to(&mut target, &ctx, "local-sqlite", &scope, &verifier)
            .expect("repeat")
            .entries_transferred,
        0
    );
    let target_history = target
        .journal_entries(&ctx, "local-sqlite", &scope, &verifier)
        .expect("target journal");
    assert_eq!(target_history.len(), 3);
    assert_eq!(target_history[2].envelope_digest, summary.latest_digest);
    let transferred_amount = target_history[2].snapshot.payload.rows[row.as_str()]
        .amount
        .expect("amount");
    let legacy = DraftState::default();
    let legacy_receipt = legacy
        .edit(json!({
            "rowId": row.to_string(),
            "field": "amount",
            "value": { "minor": transferred_amount.minor.to_string(), "currency": transferred_amount.currency.as_str() },
            "clientOpId": op1.to_string(),
        }))
        .expect("legacy reader accepts transferred value");
    assert_eq!(legacy_receipt.sequence, 1);

    // Divergent current/history bundle is rejected with 422 preserving exact bytes (T11-06).
    let rec_path = dir
        .0
        .join(format!("{}.rec.json", scope.slot_key().expect("key")));
    let mut bad_bundle: serde_json::Value =
        serde_json::from_slice(&fs::read(&rec_path).expect("read")).expect("json");
    bad_bundle["current"]["notifications"] = json!(["divergent"]);
    let bad_bytes = serde_json::to_vec(&bad_bundle).expect("vec");
    fs::write(&rec_path, &bad_bytes).expect("write divergent bundle");
    let mut third = FileRecoveryStore::open_dir(&dir.0).expect("open third");
    assert_eq!(
        third
            .open_and_verify(
                &ctx,
                "local-sqlite",
                &scope,
                &verifier,
                &ReceiptIndexReconciler::new()
            )
            .expect_err("divergent")
            .status,
        422
    );
    assert_eq!(fs::read(&rec_path).expect("read"), bad_bytes);
}
