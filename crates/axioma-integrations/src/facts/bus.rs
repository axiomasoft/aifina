//! Dual-DB transactional fact publishing over `sys_outbox` and subscriber management
//! over `integ_fact_subscription`.

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails};
use aifina_ports::{DualDbSqlTx, SqlParam};
use serde::{Deserialize, Serialize};

use super::{CanonicalFactEnvelope, FactTopic, invalid_fact};

/// Transactional outbox table shared across PostgreSQL 19 and SQLite3MC.
pub const SYS_OUTBOX_TABLE: &str = "sys_outbox";

/// Lifecycle status of a registered canonical fact subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FactSubscriptionStatus {
    /// Actively receiving facts for the subscribed topic.
    Active,
    /// Temporarily paused without losing watermark position.
    Paused,
    /// Disabled by operator or module uninstall.
    Disabled,
}

impl FactSubscriptionStatus {
    /// Storage string matching `integ_fact_subscription.status`.
    #[must_use]
    pub const fn as_storage_str(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Paused => "PAUSED",
            Self::Disabled => "DISABLED",
        }
    }

    /// Parses a persisted storage status string.
    pub fn parse_storage(raw: &str) -> Result<Self, ProblemDetails> {
        match raw {
            "ACTIVE" => Ok(Self::Active),
            "PAUSED" => Ok(Self::Paused),
            "DISABLED" => Ok(Self::Disabled),
            _ => Err(invalid_fact(format!(
                "unknown fact subscription status `{raw}`"
            ))),
        }
    }
}

/// Persisted canonical fact subscription row (`integ_fact_subscription`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactSubscription {
    /// Subscription identifier (`sub_...` / prefixed ULID).
    pub id: PrefixedUlid,
    /// Owning organization identifier.
    pub org_id: OrgId,
    /// Unique subscriber key (e.g. `"accounting_gl"`, `"stock_fifo"`, `"acquiring_recon"`).
    pub subscriber_key: String,
    /// Subscribed canonical fact topic (`urn:axioma:fact:*@v1`).
    pub fact_topic: FactTopic,
    /// Optional direction filter (`None` subscribes to all directions in the org).
    pub direction_id: Option<PrefixedUlid>,
    /// Current lifecycle status.
    pub status: FactSubscriptionStatus,
    /// Last dispatched fact ID watermark, if any.
    pub last_fact_id: Option<PrefixedUlid>,
    /// Timestamp of last dispatch (`Unix epoch milliseconds`), if any.
    pub last_dispatched_at_utc_ms: Option<i64>,
}

/// Receipt returned when publishing a canonical fact to `sys_outbox`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactPublishReceipt {
    /// Published fact/outbox `event_id`.
    pub event_id: PrefixedUlid,
    /// Published canonical topic URN (`sys_outbox.topic`).
    pub topic: FactTopic,
    /// Lowercase SHA-256 hex digest of the canonical RFC 8785 JCS payload.
    pub payload_sha256: String,
    /// `true` when the exact `(org_id, event_id)` was already present with identical payload.
    pub already_published: bool,
}

/// Appends a validated RFC 8785 JCS [`CanonicalFactEnvelope`] into `sys_outbox` atomically
/// inside an active [`DualDbSqlTx`].
///
/// Idempotent on `(org_id, fact_id)`: re-publishing the identical JCS payload returns
/// `already_published = true`; conflicting payload for an existing `fact_id` fails with `422`.
pub async fn publish_fact_to_outbox(
    tx: &mut impl DualDbSqlTx,
    envelope: &CanonicalFactEnvelope,
    now_utc_ms: i64,
) -> Result<FactPublishReceipt, ProblemDetails> {
    let payload_jcs = envelope.to_jcs_string()?;
    let payload_sha256 = envelope.jcs_sha256_hex()?;
    let lock_key = format!("integ:fact:{}", envelope.fact_id.as_str());
    tx.lock_entity(envelope.org_id.as_str(), &lock_key).await?;

    let existing = tx
        .query_rows(
            "SELECT topic, payload_jcs FROM sys_outbox WHERE org_id = $1 AND event_id = $2",
            vec![
                SqlParam::from(envelope.org_id.as_str()),
                SqlParam::from(envelope.fact_id.as_str()),
            ],
        )
        .await?;

    if let Some(row) = existing.first() {
        let existing_topic = row.s("topic")?;
        let existing_payload = row.s("payload_jcs")?;
        if existing_topic == envelope.schema.urn() && existing_payload == payload_jcs {
            return Ok(FactPublishReceipt {
                event_id: envelope.fact_id.clone(),
                topic: envelope.schema,
                payload_sha256,
                already_published: true,
            });
        }
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.fingerprint_mismatch",
            "sys_outbox event_id already exists with different topic or canonical payload",
        )
        .with_status(422));
    }

    tx.execute(
        "INSERT INTO sys_outbox \
         (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms) \
         VALUES ($1, $2, $3, $4, 'PENDING', $5, $6)",
        vec![
            SqlParam::from(envelope.fact_id.as_str()),
            SqlParam::from(envelope.org_id.as_str()),
            SqlParam::from(envelope.schema.urn()),
            SqlParam::Json(payload_jcs),
            SqlParam::from(envelope.occurred_at_utc_ms),
            SqlParam::from(now_utc_ms),
        ],
    )
    .await?;

    Ok(FactPublishReceipt {
        event_id: envelope.fact_id.clone(),
        topic: envelope.schema,
        payload_sha256,
        already_published: false,
    })
}

/// Registers (or updates status/direction of) a canonical fact subscription in `integ_fact_subscription`.
pub async fn register_fact_subscription(
    tx: &mut impl DualDbSqlTx,
    sub: &FactSubscription,
    now_utc_ms: i64,
) -> Result<(), ProblemDetails> {
    if sub.subscriber_key.trim().is_empty() || sub.subscriber_key.len() > 128 {
        return Err(invalid_fact(
            "subscriber_key must be 1..=128 non-blank chars",
        ));
    }
    let lock_key = format!("integ:sub:{}:{}", sub.subscriber_key, sub.fact_topic.urn());
    tx.lock_entity(sub.org_id.as_str(), &lock_key).await?;

    let existing = tx
        .query_rows(
            "SELECT id FROM integ_fact_subscription \
             WHERE org_id = $1 AND subscriber_key = $2 AND fact_topic = $3",
            vec![
                SqlParam::from(sub.org_id.as_str()),
                SqlParam::from(sub.subscriber_key.as_str()),
                SqlParam::from(sub.fact_topic.urn()),
            ],
        )
        .await?;

    let dir_param = SqlParam::OptText(sub.direction_id.as_ref().map(|d| d.as_str().to_owned()));
    if existing.is_empty() {
        tx.execute(
            "INSERT INTO integ_fact_subscription \
             (org_id, id, subscriber_key, fact_topic, direction_id, status, \
              last_fact_id, last_dispatched_at_utc_ms, created_at_utc_ms, updated_at_utc_ms) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $9)",
            vec![
                SqlParam::from(sub.org_id.as_str()),
                SqlParam::from(sub.id.as_str()),
                SqlParam::from(sub.subscriber_key.as_str()),
                SqlParam::from(sub.fact_topic.urn()),
                dir_param,
                SqlParam::from(sub.status.as_storage_str()),
                SqlParam::OptText(sub.last_fact_id.as_ref().map(|id| id.as_str().to_owned())),
                SqlParam::OptInt(sub.last_dispatched_at_utc_ms),
                SqlParam::from(now_utc_ms),
            ],
        )
        .await?;
    } else {
        tx.execute(
            "UPDATE integ_fact_subscription \
             SET direction_id = $4, status = $5, updated_at_utc_ms = $6 \
             WHERE org_id = $1 AND subscriber_key = $2 AND fact_topic = $3",
            vec![
                SqlParam::from(sub.org_id.as_str()),
                SqlParam::from(sub.subscriber_key.as_str()),
                SqlParam::from(sub.fact_topic.urn()),
                dir_param,
                SqlParam::from(sub.status.as_storage_str()),
                SqlParam::from(now_utc_ms),
            ],
        )
        .await?;
    }
    Ok(())
}

/// Lists active subscriptions for `(org_id, fact_topic)`, optionally filtered by `direction_id`.
pub async fn list_active_subscriptions(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    fact_topic: FactTopic,
    direction_id: Option<&PrefixedUlid>,
) -> Result<Vec<FactSubscription>, ProblemDetails> {
    let rows = tx
        .query_rows(
            "SELECT id, subscriber_key, fact_topic, direction_id, status, \
                    last_fact_id, last_dispatched_at_utc_ms \
             FROM integ_fact_subscription \
             WHERE org_id = $1 AND fact_topic = $2 AND status = 'ACTIVE' \
             ORDER BY subscriber_key ASC",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(fact_topic.urn()),
            ],
        )
        .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let row_dir = row
            .os("direction_id")?
            .map(|s| PrefixedUlid::parse(&s).map_err(invalid_fact))
            .transpose()?;
        if let (Some(filter_dir), Some(sub_dir)) = (direction_id, &row_dir)
            && filter_dir != sub_dir
        {
            continue;
        }
        let id = PrefixedUlid::parse(&row.s("id")?).map_err(invalid_fact)?;
        let topic = FactTopic::parse_urn(&row.s("fact_topic")?)?;
        let status = FactSubscriptionStatus::parse_storage(&row.s("status")?)?;
        let last_fact_id = row
            .os("last_fact_id")?
            .map(|s| PrefixedUlid::parse(&s).map_err(invalid_fact))
            .transpose()?;
        out.push(FactSubscription {
            id,
            org_id: org_id.clone(),
            subscriber_key: row.s("subscriber_key")?,
            fact_topic: topic,
            direction_id: row_dir,
            status,
            last_fact_id,
            last_dispatched_at_utc_ms: row.oi("last_dispatched_at_utc_ms")?,
        });
    }
    Ok(out)
}

/// Advances a subscription's durable delivery watermark after a fact has been processed.
pub async fn advance_subscription_watermark(
    tx: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    subscription_id: &PrefixedUlid,
    last_fact_id: &PrefixedUlid,
    now_utc_ms: i64,
) -> Result<bool, ProblemDetails> {
    let updated = tx
        .execute(
            "UPDATE integ_fact_subscription \
             SET last_fact_id = $3, last_dispatched_at_utc_ms = $4, updated_at_utc_ms = $4 \
             WHERE org_id = $1 AND id = $2",
            vec![
                SqlParam::from(org_id.as_str()),
                SqlParam::from(subscription_id.as_str()),
                SqlParam::from(last_fact_id.as_str()),
                SqlParam::from(now_utc_ms),
            ],
        )
        .await?;
    Ok(updated == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{BankAcquiringReconciledFact, CanonicalFactPayload};
    use aifina_core::{BusinessDate, CurrencyCode, TenantCtx, WireMoney};
    use aifina_ports::{SqlCell, SqlRow};
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct MockTx {
        outbox: BTreeMap<(String, String), (String, String)>,
    }

    impl DualDbSqlTx for MockTx {
        async fn lock_entity(&mut self, _org_id: &str, _key: &str) -> Result<(), ProblemDetails> {
            Ok(())
        }

        async fn query_rows(
            &mut self,
            sql: &str,
            args: Vec<SqlParam>,
        ) -> Result<Vec<SqlRow>, ProblemDetails> {
            if sql.contains("FROM sys_outbox")
                && let [SqlParam::Text(org), SqlParam::Text(evt)] = args.as_slice()
                && let Some((topic, payload)) = self.outbox.get(&(org.clone(), evt.clone()))
            {
                let mut m = BTreeMap::new();
                m.insert("topic".into(), SqlCell::Text(topic.clone()));
                m.insert("payload_jcs".into(), SqlCell::Text(payload.clone()));
                return Ok(vec![SqlRow(m)]);
            }
            Ok(Vec::new())
        }

        async fn execute(&mut self, sql: &str, args: Vec<SqlParam>) -> Result<u64, ProblemDetails> {
            if sql.contains("INSERT INTO sys_outbox")
                && let [
                    SqlParam::Text(evt),
                    SqlParam::Text(org),
                    SqlParam::Text(topic),
                    SqlParam::Json(payload),
                    ..,
                ] = args.as_slice()
            {
                self.outbox
                    .insert((org.clone(), evt.clone()), (topic.clone(), payload.clone()));
                return Ok(1);
            }
            Ok(0)
        }

        async fn verify_org(&mut self, _ctx: &TenantCtx) -> Result<(), ProblemDetails> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn publishes_canonical_jcs_fact_idempotently_and_rejects_conflict()
    -> Result<(), Box<dyn std::error::Error>> {
        for topic in FactTopic::ALL {
            assert_eq!(FactTopic::parse_urn(topic.urn())?, topic);
            assert!(topic.urn().starts_with("urn:axioma:fact:"));
            assert!(topic.urn().ends_with("@v1"));
        }

        let org = OrgId::generate();
        let fact_id = PrefixedUlid::generate("evt")?;
        let conn_id = PrefixedUlid::generate("pay")?;
        let payload = CanonicalFactPayload::BankAcquiringReconciled(BankAcquiringReconciledFact {
            connection_id: conn_id,
            settlement_date: BusinessDate::new(2026, 5, 14)?,
            gross_matched: WireMoney::new(100_000, CurrencyCode::EUR),
            fee_total: WireMoney::new(1_500, CurrencyCode::EUR),
            net_settled: WireMoney::new(98_500, CurrencyCode::EUR),
            matched_slip_count: 12,
            unmatched_slip_count: 0,
        });
        let env = CanonicalFactEnvelope::new(
            fact_id.clone(),
            org.clone(),
            "acquiring_engine",
            "batch_2026_05_14",
            1_770_000_000_000,
            payload,
        )?;
        let jcs_bytes = env.to_jcs_bytes()?;
        let decoded = CanonicalFactEnvelope::from_jcs_bytes(&jcs_bytes)?;
        assert_eq!(decoded, env);

        let mut tx = MockTx::default();
        let first = publish_fact_to_outbox(&mut tx, &env, 1_770_000_000_100).await?;
        assert!(!first.already_published);
        assert_eq!(first.topic, FactTopic::BankAcquiringReconciled);

        let replay = publish_fact_to_outbox(&mut tx, &env, 1_770_000_000_200).await?;
        assert!(replay.already_published);
        assert_eq!(replay.payload_sha256, first.payload_sha256);

        let mut tampered = env.clone();
        tampered.aggregate_id = "different_batch".into();
        let conflict = publish_fact_to_outbox(&mut tx, &tampered, 1_770_000_000_300).await;
        assert!(conflict.is_err());
        Ok(())
    }
}
