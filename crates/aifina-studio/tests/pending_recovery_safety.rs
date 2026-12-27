//! Format fencing, corrupt-v2 restart guard, legacy v1 compatibility, and u32::MAX overflow tests.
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
    form_checkpoint,
    pending_recovery::{
        AttemptOutcome, EmbeddedStateToken, FileRecoveryStore, OpenedRecovery,
        PendingAttemptIntent, PendingChange, RECOVERY_FORMAT_V2, ReceiptIndexReconciler,
        RecoveredRowDraft, RecoveryEnvelope, RecoveryOwnerScope, RecoveryPayload,
        TenantPolicyAccessVerifier,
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
            "aifina-pr-safe-{label}-{}-{seq}",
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

fn setup(
    doc_suffix: &str,
    tab: &str,
) -> (TenantCtx, RecoveryOwnerScope, TenantPolicyAccessVerifier) {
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
        document_id: format!("doc_01J0000000000000000000000{doc_suffix}"),
        instance_id: tab.to_owned(),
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
fn corrupt_v2_and_future_v99_block_direct_write_across_restart_and_preserve_bytes() {
    let dir = TempDirGuard::new("fences");
    let (ctx, scope, verifier) = setup("F", "tab-f");
    let rec_path = dir
        .0
        .join(format!("{}.rec.json", scope.slot_key().expect("key")));
    let future_bytes =
        br#"{"formatVersion":"aifina.form_recovery/v99","futureField":"keep-for-v99-reader"}"#;
    fs::write(&rec_path, future_bytes).expect("seed v99");

    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    let valid_new = env(
        scope.clone(),
        ulid("row", 1),
        ulid("cmd", 1),
        "100,00",
        10_000,
        1,
        AttemptOutcome::Unsent,
    );
    assert_eq!(
        store
            .begin_write(&ctx, "local-sqlite", &scope, &valid_new, None, &verifier)
            .expect_err("v99 write blocked")
            .code,
        "aifina.studio.recovery_write_closed"
    );
    assert!(store.is_slot_write_closed(&scope));
    assert_eq!(fs::read(&rec_path).expect("read"), future_bytes);

    // Tampered v2 also blocks a fresh second store calling begin_write directly (T11-05).
    let scope_t = RecoveryOwnerScope {
        instance_id: "tab-tampered".to_owned(),
        ..scope
    };
    let t_path = dir
        .0
        .join(format!("{}.rec.json", scope_t.slot_key().expect("key")));
    let valid_t = env(
        scope_t.clone(),
        ulid("row", 2),
        ulid("cmd", 2),
        "50,00",
        5_000,
        2,
        AttemptOutcome::Unsent,
    );
    let mut tampered = serde_json::to_value(&valid_t).expect("json");
    tampered["notifications"] = json!(["tampered"]);
    let tampered_bytes = serde_json::to_vec(&tampered).expect("vec");
    fs::write(&t_path, &tampered_bytes).expect("seed tampered v2");

    let mut second_store = FileRecoveryStore::open_dir(&dir.0).expect("second store");
    assert_eq!(
        second_store
            .begin_write(&ctx, "local-sqlite", &scope_t, &valid_t, Some(2), &verifier)
            .expect_err("tampered v2 direct write must fail closed")
            .code,
        "aifina.studio.recovery_write_closed"
    );
    assert_eq!(fs::read(&t_path).expect("read"), tampered_bytes);

    // Legacy v1 form_checkpoint reads compatibly with permission and stays immutable.
    let scope_l = RecoveryOwnerScope {
        instance_id: "tab-legacy".to_owned(),
        ..scope_t
    };
    let l_path = dir
        .0
        .join(format!("{}.rec.json", scope_l.slot_key().expect("key")));
    let row1 = ulid("row", 1);
    let dag = DirtyConeDag::new([("amount".into(), "sum".into())]).expect("dag");
    let form = FormSession::new(
        BTreeMap::from([(row1.clone(), BTreeMap::new())]),
        CurrencyCode::RUB,
        2,
        dag,
    )
    .expect("form");
    let embedded = EmbeddedStateToken::from_state_token(&form_checkpoint(&form).expect("cp"));
    let legacy_bytes = serde_json::to_vec(&embedded).expect("v1 bytes");
    fs::write(&l_path, &legacy_bytes).expect("seed v1");
    let mut denied_v = verifier.clone();
    denied_v.revoke_read(
        &ctx.tenant_id,
        &ctx.org_id,
        &ctx.actor_id,
        &scope_l.document_id,
    );
    assert_eq!(
        second_store
            .open_and_verify(
                &ctx,
                "local-sqlite",
                &scope_l,
                &denied_v,
                &ReceiptIndexReconciler::new()
            )
            .expect_err("denied v1")
            .status,
        403
    );
    match second_store
        .open_and_verify(
            &ctx,
            "local-sqlite",
            &scope_l,
            &verifier,
            &ReceiptIndexReconciler::new(),
        )
        .expect("read v1")
        .expect("some")
    {
        OpenedRecovery::LegacyV1 {
            digest_hex,
            currency,
            row_keys,
            ..
        } => {
            assert_eq!(digest_hex, embedded.digest);
            assert_eq!(currency, "RUB");
            assert_eq!(row_keys, vec![row1.to_string()]);
        }
        OpenedRecovery::V2 { .. } => panic!("expected legacy v1"),
    }
    assert!(second_store.is_slot_write_closed(&scope_l));
    assert_eq!(fs::read(&l_path).expect("read"), legacy_bytes);
}

#[test]
fn u32_max_revision_overflow_fails_closed_on_reconciliation() {
    let dir = TempDirGuard::new("max-rev");
    let (ctx, scope, verifier) = setup("M", "tab-max");
    let (row, op) = (ulid("row", 9), ulid("cmd", 99));
    let e_max = env(
        scope.clone(),
        row.clone(),
        op.clone(),
        "1,00",
        100,
        u32::MAX,
        AttemptOutcome::UnknownOutcome,
    );
    let mut store = FileRecoveryStore::open_dir(&dir.0).expect("open");
    let s = store
        .begin_write(&ctx, "local-sqlite", &scope, &e_max, None, &verifier)
        .expect("stage max");
    store.commit(s).expect("commit max");
    let mut reconciler = ReceiptIndexReconciler::new();
    reconciler.record_response(
        &ctx,
        scope.document_id.clone(),
        "docs.goods_receipt".to_owned(),
        op.clone(),
        json!({
            "status": "applied",
            "ackClientOpId": op.to_string(),
            "documentId": scope.document_id,
            "instanceId": scope.instance_id,
            "schemaId": "docs.goods_receipt",
            "sequence": u32::MAX,
            "cascadeGen": u32::MAX,
            "patch": [{
                "op": "replace",
                "path": format!("/rows/{row}/amount"),
                "value": { "minor": "100", "currency": "RUB" }
            }],
            "total": { "minor": "100", "currency": "RUB" }
        }),
    );
    assert_eq!(
        store
            .open_and_verify(&ctx, "local-sqlite", &scope, &verifier, &reconciler)
            .expect_err("u32::MAX overflow must fail closed")
            .code,
        "aifina.studio.reconciliation_mismatch"
    );
}
