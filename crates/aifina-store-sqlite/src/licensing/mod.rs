//! Encrypted SQLite 3.54 licensing store, `BEGIN IMMEDIATE` paired `(lic_clock_anchor,
//! lic_state)` enforcement, and durable `ControLLM` AI credit ledger.

pub mod credits;
pub mod draft_outbox_repo;
pub mod enforce;
#[cfg(test)]
mod payroll_mode_smoke;
pub mod state;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use aifina_core::ProblemDetails;
use aifina_licensing::{
    AxlicSchemaValidator, HwTraitKind, TrustedKeyRing, compile_axlic_schema_validator,
    versioned::AXLIC_SCHEMA_JSON,
};
use jiff::Timestamp;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

/// SQLite 3.54 `STRICT` DDL for P2.6 licensing, monotonic clock anchor, and AI credits.
pub const SQLITE_P26_LICENSING_DDL_SQL: &str = include_str!("../../sql/0004_licensing.sql");

/// Applies P2.6 licensing migrations idempotently on an open encrypted SQLite writer connection.
/// Upgrades pre-existing `lic_state` tables and locks unverified rows fail-closed.
pub fn apply_sqlite_licensing_migrations(conn: &Connection) -> Result<(), ProblemDetails> {
    conn.execute_batch(aifina_schema_gen::seat_lease_tables::SQLITE)
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS lic_state (
            id TEXT NOT NULL PRIMARY KEY,
            created_at INTEGER NOT NULL,
            lease TEXT,
            verification_state TEXT NOT NULL,
            updated_at INTEGER NOT NULL,
            hw_fingerprint_salts_json TEXT,
            monotonic_clock_anchor INTEGER
        ) STRICT;",
    )
    .map_err(|e| ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string()))?;

    let mut stmt = conn
        .prepare("PRAGMA table_info('lic_state')")
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
    let cols: BTreeSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string()))?
        .collect::<Result<BTreeSet<_>, _>>()
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;

    let additions = [
        (
            "scope_key",
            "ALTER TABLE lic_state ADD COLUMN scope_key TEXT",
        ),
        (
            "account_id",
            "ALTER TABLE lic_state ADD COLUMN account_id TEXT",
        ),
        (
            "instance_id",
            "ALTER TABLE lic_state ADD COLUMN instance_id TEXT",
        ),
        (
            "envelope_seq",
            "ALTER TABLE lic_state ADD COLUMN envelope_seq INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "payload_sha256",
            "ALTER TABLE lic_state ADD COLUMN payload_sha256 TEXT",
        ),
        (
            "signed_envelope_jcs",
            "ALTER TABLE lic_state ADD COLUMN signed_envelope_jcs TEXT",
        ),
        (
            "ed25519_key_id",
            "ALTER TABLE lic_state ADD COLUMN ed25519_key_id TEXT",
        ),
        (
            "ed25519_signature_b64",
            "ALTER TABLE lic_state ADD COLUMN ed25519_signature_b64 TEXT",
        ),
        (
            "plane_a_state",
            "ALTER TABLE lic_state ADD COLUMN plane_a_state TEXT NOT NULL DEFAULT 'READ_ONLY_EXPIRED'",
        ),
        (
            "tamper_detected",
            "ALTER TABLE lic_state ADD COLUMN tamper_detected INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "tamper_reason",
            "ALTER TABLE lic_state ADD COLUMN tamper_reason TEXT",
        ),
    ];

    for (col_name, ddl) in additions {
        if !cols.contains(col_name) {
            conn.execute_batch(ddl).map_err(|e| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
            })?;
        }
    }

    let legacy:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('lic_ai_credit_reservation') WHERE name='state')
        AND NOT EXISTS(SELECT 1 FROM pragma_table_info('lic_ai_credit_reservation') WHERE name='tariff')",[],|r|r.get(0)).map_err(state::sqlite_err)?;
    if legacy {
        conn.execute_batch(
            "SAVEPOINT upgrade_credits;
            ALTER TABLE lic_ai_credit_budget RENAME TO old_credit_budget;
            ALTER TABLE lic_ai_credit_reservation RENAME TO old_credit_lease;",
        )
        .map_err(state::sqlite_err)?;
    }
    conn.execute_batch(SQLITE_P26_LICENSING_DDL_SQL)
        .map_err(state::sqlite_err)?;
    if legacy {
        conn.execute_batch("INSERT INTO lic_ai_credit_budget(org_id,period_ym,configured_limit_minor,limit_minor,reserved_minor,spent_minor,updated_at)
            SELECT org_id,period_ym,configured_limit_minor,limit_minor,reserved_minor,spent_minor,updated_at FROM old_credit_budget;
            INSERT INTO lic_ai_credit_reservation(id,org_id,period_ym,operation_key_uuid,plan_id,step_id,lease_token,cmd_receipt_id,
            tx1_lease_token,request_fingerprint,reserved_minor,settled_minor,state,lease_expires_at_epoch,created_at,settled_at,
            tariff,usage_minor,usage_ticks,receipt_reserved,receipt_spent,receipt_limit)
            SELECT 'ail_0'||substr(hex(randomblob(13)),1,25),r.org_id,r.period_ym,operation_key_uuid,plan_id,step_id,lease_token,cmd_receipt_id,
            tx1_lease_token,request_fingerprint,r.reserved_minor,settled_minor,
            CASE state WHEN 'RESERVED' THEN 'HELD' WHEN 'EXPIRE_RELEASED' THEN 'EXPIRED' ELSE state END,
            lease_expires_at_epoch,created_at,settled_at,'legacy',settled_minor,0,b.reserved_minor,spent_minor,min(limit_minor,configured_limit_minor)
            FROM old_credit_lease r LEFT JOIN old_credit_budget b USING(org_id,period_ym);
            DROP TABLE old_credit_lease; DROP TABLE old_credit_budget; RELEASE upgrade_credits;").map_err(state::sqlite_err)?;
    }
    Ok(())
}

/// Checks pair consistency across `(lic_clock_anchor, lic_scope_state, lic_state)` if licensing
/// tables are already present in SQLite (used on `open` / `resume_storage`).
pub fn verify_sqlite_licensing_pair_if_present(conn: &Connection) -> Result<(), ProblemDetails> {
    let has_scope: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='lic_scope_state'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
    if has_scope == 0 {
        return Ok(());
    }
    let has_anchor: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='lic_clock_anchor'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
    if has_anchor == 0 {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "TAMPER_FAIL_CLOSED: lic_clock_anchor table missing alongside lic_scope_state",
        ));
    }

    let mismatch_count: i64 = conn
        .query_row(
            r#"
            SELECT count(*)
            FROM lic_scope_state s
            LEFT JOIN lic_clock_anchor c ON c.scope_key = s.scope_key
            LEFT JOIN lic_state l ON l.id = s.lic_state_id
            WHERE c.scope_key IS NULL
               OR l.id IS NULL
               OR c.envelope_seq <> s.last_accepted_envelope_seq
               OR l.envelope_seq <> s.last_accepted_envelope_seq
               OR COALESCE(l.payload_sha256, '') <> s.payload_sha256
               OR COALESCE(l.signed_envelope_jcs, '') <> s.signed_envelope_jcs
               OR COALESCE(l.verification_state, '') = 'UNVERIFIED_LOCKED'
            "#,
            [],
            |r| r.get(0),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", e.to_string())
        })?;
    if mismatch_count > 0 {
        return Err(ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "TAMPER_FAIL_CLOSED: mismatch between lic_clock_anchor, lic_scope_state, and lic_state on SQLite open",
        ));
    }
    Ok(())
}

/// Configuration for [`SqliteEntitlementStore`] (verifying keys only; never signing keys).
#[derive(Clone)]
pub struct SqliteLicensingConfig {
    /// Trusted `.axlic` Ed25519 verifying key ring (`keyId -> VerifyingKey`).
    pub verifying_keys: TrustedKeyRing,
    /// Optional custom JSON Schema Draft 2020-12 string.
    pub custom_schema_json: Option<String>,
    /// Optional local instance ID (`inst_...`) for `standalone_solo`.
    pub local_instance_id: Option<String>,
    /// Optional `3-of-5` local hardware traits.
    pub local_hw_traits: Option<BTreeMap<HwTraitKind, String>>,
}

/// Local SQLite 3.54 licensing store + ControLLM credit manager.
#[derive(Clone)]
pub struct SqliteEntitlementStore {
    pub(crate) config: SqliteLicensingConfig,
    pub(crate) schema_validator: Arc<AxlicSchemaValidator>,
}

impl SqliteEntitlementStore {
    /// Constructs a local SQLite store, failing closed if `verifying_keys` is empty or schema invalid.
    pub fn try_new(config: SqliteLicensingConfig) -> Result<Self, ProblemDetails> {
        if config.verifying_keys.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "SQLite licensing verifying key ring cannot be empty",
            )
            .with_status(503));
        }
        let schema_str = config
            .custom_schema_json
            .as_deref()
            .unwrap_or(AXLIC_SCHEMA_JSON);
        let validator = compile_axlic_schema_validator(schema_str)?;
        Ok(Self {
            config,
            schema_validator: Arc::new(validator),
        })
    }

    /// Canonical scope key `(account_id, instance_id)` (`instanceId = null` safe).
    #[must_use]
    pub fn scope_key_for(account_id: &str, instance_id: Option<&str>) -> String {
        format!("{account_id}::{}", instance_id.unwrap_or("__NULL__"))
    }

    /// Deterministic Crockford ULID matching DB checks.
    #[must_use]
    pub fn deterministic_ulid(prefix: &str, seed: &str) -> String {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let digest = Sha256::digest(seed.as_bytes());
        let mut out = String::with_capacity(prefix.len() + 27);
        out.push_str(prefix);
        out.push('_');
        out.push('0');
        for i in 0..25 {
            out.push(ALPHABET[usize::from(digest[i % digest.len()] & 0x1F)] as char);
        }
        out
    }

    /// Current UNIX epoch seconds.
    #[must_use]
    pub fn now_epoch_secs() -> i64 {
        Timestamp::now().as_second()
    }
}
