use super::*;
use aifina_ports::{CommandEnvelope, CommandReceipt, QueryPage};
use serde_json::Value;

tokio::task_local! { static GRANT:Option<SeatLeaseGrant>; }

/// Bind the caller's capability outside the command payload, outbox and receipt fingerprint.
pub async fn with_seat_grant<F: Future>(grant: Option<SeatLeaseGrant>, f: F) -> F::Output {
    GRANT.scope(grant, f).await
}

fn current_grant() -> Result<SeatLeaseGrant, ProblemDetails> {
    GRANT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(invalid)
}

pub(crate) async fn verify_seat_grant_on_conn(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
) -> Result<(), ProblemDetails> {
    let grant = current_grant()?;
    lock_holder_on_conn(conn, ctx, &grant, false).await
}

pub(crate) async fn verify_write_admission(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
) -> Result<(), PgStoreError> {
    verify_seat_grant_on_conn(tx.conn(), ctx)
        .await
        .map_err(PgStoreError::LicenseProblem)
}

pub(crate) async fn list(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
) -> Result<QueryPage, PgStoreError> {
    let rows = Seats {
        tx,
        ctx,
        license: None,
    }
    .list_active_seats()
    .await
    .map_err(PgStoreError::LicenseProblem)?;
    Ok(QueryPage {
        data: serde_json::json!(rows),
        next_cursor: None,
    })
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ProblemDetails> {
    serde_json::from_value(v).map_err(|_| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", "Invalid seat request")
            .with_status(422)
    })
}

/// Execute seat eviction inside a caller-owned transaction (for atomic rollback/commit tests).
pub async fn evict_seat_in_tx(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    lease_id: &PrefixedUlid,
    expected_fencing_seq: Option<i64>,
    confirm: bool,
) -> Result<Value, ProblemDetails> {
    let outcome = Seats {
        tx,
        ctx,
        license: None,
    }
    .evict_seat(lease_id, expected_fencing_seq, confirm)
    .await?;
    Ok(serde_json::json!({
        "status": outcome.status,
        "clientGraceWindow": outcome.client_grace_window,
        "fencingSeq": outcome.fencing_seq,
        "released": outcome.released,
    }))
}

pub(crate) async fn dispatch(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    store: &PgEntitlementStore,
    cmd: CommandEnvelope,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut repo = Seats {
        tx,
        ctx,
        license: Some(store),
    };
    let data = match cmd.command_key.as_str() {
        "lic.seat.acquire" => {
            serde_json::json!(repo.acquire_seat(decode(cmd.payload)?).await?)
        }
        "lic.seat.heartbeat" => {
            serde_json::json!(repo.heartbeat_seat(current_grant()?).await?)
        }
        "lic.seat.release" => {
            repo.release_seat(current_grant()?).await?;
            serde_json::json!({"released":true})
        }
        "lic.seat.evict" => {
            let lease = PrefixedUlid::parse_with_prefix(
                "lse",
                cmd.payload["leaseId"].as_str().ok_or_else(invalid)?,
            )
            .map_err(|_| invalid())?;
            let expected_fencing_seq = match cmd.payload.get("expectedFencingSeq") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_i64().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "expectedFencingSeq must be an integer",
                    )
                    .with_status(422)
                })?),
            };
            let confirm = match cmd.payload.get("confirm") {
                None | Some(Value::Null) => false,
                Some(v) => v.as_bool().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "confirm must be a boolean",
                    )
                    .with_status(422)
                })?,
            };
            let outcome = repo
                .evict_seat(&lease, expected_fencing_seq, confirm)
                .await?;
            serde_json::json!({
                "status": outcome.status,
                "clientGraceWindow": outcome.client_grace_window,
                "fencingSeq": outcome.fencing_seq,
                "released": outcome.released,
            })
        }
        _ => return Err(invalid()),
    };
    Ok(CommandReceipt {
        cmd_receipt_id: aifina_core::CommandReceiptId::generate(),
        status_code: 200,
        data,
        idempotency_replayed: false,
    })
}

/// Minimum priority tier allowed to occupy reserved priority seats.
pub const PRIORITY_THRESHOLD: i16 = 100;

/// Minimum RDSH idle duration (in seconds) before a non-kiosk seat is LRU-evictable.
pub const RDSH_IDLE_EVICT_SEC: i64 = 300;

/// Returns `true` when `priority_tier` meets or exceeds the reserved-seat threshold.
#[must_use]
pub fn is_priority_eligible(priority_tier: i16) -> bool {
    priority_tier >= PRIORITY_THRESHOLD
}

/// Returns `true` when a seat is eligible for LRU eviction.
/// `ClientKind::KioskPos` is always excluded from LRU eviction.
#[must_use]
pub fn is_lru_evict_eligible(client_kind: ClientKind, idle_secs: i64) -> bool {
    !matches!(client_kind, ClientKind::KioskPos) && idle_secs >= RDSH_IDLE_EVICT_SEC
}

/// Returns `true` when a borrowed seat has not yet expired.
#[must_use]
pub fn is_borrow_active(expires_at_secs: i64, now_secs: i64) -> bool {
    now_secs < expires_at_secs
}

/// Returns `true` when the presented `fencing_seq` matches the current holder generation.
#[must_use]
pub fn is_fencing_current(held_seq: i64, presented_seq: i64) -> bool {
    presented_seq == held_seq
}

/// Returns `true` when a new seat request may be admitted under the pool cap and
/// reserved-priority partition without exceeding `max_seats`.
#[must_use]
pub fn can_admit_seat(
    active_seats: i64,
    max_seats: i64,
    reserved_priority_seats: i64,
    priority_tier: i16,
) -> bool {
    if max_seats <= 0 || active_seats >= max_seats {
        return false;
    }
    if is_priority_eligible(priority_tier) {
        return true;
    }
    let standard_cap = max_seats.saturating_sub(reserved_priority_seats.max(0));
    active_seats < standard_cap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_never_exceeds_pool_cap_and_enforces_priority_boundary() {
        // Pool of 10 seats with 2 reserved for priority >= 100.
        assert!(can_admit_seat(7, 10, 2, 99));
        assert!(!can_admit_seat(8, 10, 2, 99));
        assert!(can_admit_seat(8, 10, 2, 100));
        assert!(can_admit_seat(9, 10, 2, 100));
        assert!(!can_admit_seat(10, 10, 2, 100));
        assert!(!can_admit_seat(0, 0, 0, 100));
    }

    #[test]
    fn kiosk_pos_is_excluded_from_lru_eviction() {
        assert!(!is_lru_evict_eligible(ClientKind::KioskPos, 0));
        assert!(!is_lru_evict_eligible(ClientKind::KioskPos, 299));
        assert!(!is_lru_evict_eligible(ClientKind::KioskPos, 300));
        assert!(!is_lru_evict_eligible(ClientKind::KioskPos, 9_999));
    }

    #[test]
    fn rdsh_idle_boundary_299_and_300_seconds() {
        for kind in [
            ClientKind::FlutterDesktop,
            ClientKind::FlutterMobile,
            ClientKind::WebBrowser,
        ] {
            assert!(!is_lru_evict_eligible(kind, 299));
            assert!(is_lru_evict_eligible(kind, 300));
            assert!(is_lru_evict_eligible(kind, 301));
        }
    }

    #[test]
    fn borrow_seat_expiry_boundary() {
        assert!(is_borrow_active(1_000, 999));
        assert!(!is_borrow_active(1_000, 1_000));
        assert!(!is_borrow_active(1_000, 1_001));
    }

    #[test]
    fn fencing_seq_rejects_stale_and_mismatched_generations() {
        assert!(is_fencing_current(5, 5));
        assert!(!is_fencing_current(5, 4));
        assert!(!is_fencing_current(5, 6));
    }
}
