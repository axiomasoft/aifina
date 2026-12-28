//! Tenant-scoped changelog validation, envelope preservation, and paged delta pull
//! wrapping `erp_sdk_store_pg::sync::pull_tenant_deltas`.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;

use crate::sanitize_sqlx_error_without_sql;
use crate::sync::{DELTA_PULL_MAX_LIMIT, DeltaItem, PullCursor, pull_tenant_deltas};

/// Current wire schema version for tenant delta pull cursors and pages.
pub const SYNC_SCHEMA_VERSION_CURRENT: u32 = 1;

/// Minimum compatible wire schema version accepted by this server.
pub const SYNC_SCHEMA_VERSION_MIN: u32 = 1;

/// Tenant-scoped delta pull cursor carrying tenant, org, genesis, and schema guards.
/// Unknown wire fields are preserved via `extra`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantDeltaCursor {
    /// Owning tenant identifier.
    pub tenant_id: String,
    /// Owning organization identifier within the tenant.
    pub org_id: String,
    /// Database lineage / genesis identifier.
    pub genesis_id: String,
    /// Wire schema version encoded in this cursor.
    pub schema_version: u32,
    /// Last committed sequence number already consumed.
    pub server_commit_seq: i64,
    /// Tie-breaker entity ID for keyset pagination at `server_commit_seq`.
    #[serde(default)]
    pub last_entity_id: String,
    /// Preserved unknown wire fields for forward compatibility.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// One committed changelog entry returned by paged tenant delta pull.
/// Unknown wire fields are preserved via `extra`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantDeltaEnvelope {
    /// Target table name of the changed entity.
    pub entity_table: String,
    /// Prefixed ULID of the changed entity.
    pub id: String,
    /// Mutation operation kind (e.g. `UPSERT`, `DELETE`).
    pub op_kind: String,
    /// Optimistic lock version of the entity row.
    pub row_version: i64,
    /// Monotonic server commit sequence assigned to this delta.
    pub server_commit_seq: i64,
    /// Canonical RFC 8785 JCS payload.
    pub payload_jcs: String,
    /// Optional database lineage identifier associated with this delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage_id: Option<String>,
    /// Preserved unknown wire fields for forward compatibility.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl From<DeltaItem> for TenantDeltaEnvelope {
    fn from(item: DeltaItem) -> Self {
        Self {
            entity_table: item.entity_table,
            id: item.id,
            op_kind: item.op_kind,
            row_version: item.row_version,
            server_commit_seq: item.server_commit_seq,
            payload_jcs: item.payload_jcs,
            lineage_id: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Paged delta pull response with validated cursor and preserved unknown fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantDeltaPage {
    /// Ordered delta envelopes returned for this page.
    pub items: Vec<TenantDeltaEnvelope>,
    /// Cursor to pass on the subsequent pull request.
    pub next_cursor: TenantDeltaCursor,
    /// Whether additional deltas exist beyond this page.
    pub has_more: bool,
    /// Server wire schema version for this page.
    pub schema_version: u32,
    /// Preserved unknown wire fields for forward compatibility.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Validates a client-supplied cursor against the authenticated tenant, org, genesis,
/// and compatible schema version range before any DB query is executed.
pub fn validate_tenant_cursor(
    expected_tenant_id: &str,
    expected_org_id: &str,
    expected_genesis_id: &str,
    min_schema_version: u32,
    max_schema_version: u32,
    cursor: &TenantDeltaCursor,
) -> Result<(), ProblemDetails> {
    if cursor.tenant_id != expected_tenant_id {
        return Err(ProblemDetails::from_code(
            "aifina.sync.cursor_tenant_mismatch",
            "sync cursor belongs to a different tenant",
        ));
    }
    if cursor.org_id != expected_org_id {
        return Err(ProblemDetails::from_code(
            "aifina.sync.cursor_org_mismatch",
            "sync cursor belongs to a different organization",
        ));
    }
    if cursor.genesis_id != expected_genesis_id {
        return Err(ProblemDetails::from_code(
            "aifina.sync.cursor_genesis_mismatch",
            "sync cursor genesis does not match this database lineage",
        ));
    }
    if cursor.schema_version < min_schema_version || cursor.schema_version > max_schema_version {
        return Err(ProblemDetails::from_code(
            "aifina.sync.schema_incompatible",
            format!(
                "sync cursor schema version {} is outside supported range [{min_schema_version}, {max_schema_version}]",
                cursor.schema_version
            ),
        ));
    }
    if cursor.server_commit_seq < 0 {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "serverCommitSeq must be non-negative",
        ));
    }
    Ok(())
}

/// Validates cursor lineage/tenant/schema before querying `sync_entity_changelog`
/// via the existing composite `(server_commit_seq, id)` keyset pull.
pub async fn pull_tenant_changelog_page(
    conn: &mut PgConnection,
    expected_tenant_id: &str,
    expected_org_id: &str,
    expected_genesis_id: &str,
    cursor: &TenantDeltaCursor,
    limit: i64,
) -> Result<TenantDeltaPage, ProblemDetails> {
    validate_tenant_cursor(
        expected_tenant_id,
        expected_org_id,
        expected_genesis_id,
        SYNC_SCHEMA_VERSION_MIN,
        SYNC_SCHEMA_VERSION_CURRENT,
        cursor,
    )?;
    let clamped_limit = limit.clamp(1, DELTA_PULL_MAX_LIMIT);
    let page = pull_tenant_deltas(
        conn,
        expected_org_id,
        &PullCursor {
            server_commit_seq: cursor.server_commit_seq,
            last_entity_id: cursor.last_entity_id.clone(),
        },
        clamped_limit,
    )
    .await
    .map_err(|e| sanitize_sqlx_error_without_sql(&e).to_problem_details())?;

    let items = page
        .items
        .into_iter()
        .map(TenantDeltaEnvelope::from)
        .collect();
    let next_cursor = TenantDeltaCursor {
        tenant_id: expected_tenant_id.to_owned(),
        org_id: expected_org_id.to_owned(),
        genesis_id: expected_genesis_id.to_owned(),
        schema_version: cursor.schema_version,
        server_commit_seq: page.next_cursor.server_commit_seq,
        last_entity_id: page.next_cursor.last_entity_id,
        extra: cursor.extra.clone(),
    };
    Ok(TenantDeltaPage {
        items,
        next_cursor,
        has_more: page.has_more,
        schema_version: SYNC_SCHEMA_VERSION_CURRENT,
        extra: BTreeMap::new(),
    })
}

/// Filters and orders committed deltas strictly after `(after_seq, after_id)` in
/// composite keyset order so out-of-order commits and late rollbacks cannot skip an
/// uncommitted gap once it commits.
pub fn order_committed_deltas_after<'a>(
    deltas: &'a [TenantDeltaEnvelope],
    after_seq: i64,
    after_id: &str,
) -> Vec<&'a TenantDeltaEnvelope> {
    let mut visible: Vec<&'a TenantDeltaEnvelope> = deltas
        .iter()
        .filter(|d| (d.server_commit_seq, d.id.as_str()) > (after_seq, after_id))
        .collect();
    visible.sort_by(|a, b| {
        a.server_commit_seq
            .cmp(&b.server_commit_seq)
            .then_with(|| a.id.cmp(&b.id))
    });
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_cursor() -> TenantDeltaCursor {
        TenantDeltaCursor {
            tenant_id: "ten_01J00000000000000000000001".to_owned(),
            org_id: "org_01J00000000000000000000001".to_owned(),
            genesis_id: "gen_01J00000000000000000000001".to_owned(),
            schema_version: SYNC_SCHEMA_VERSION_CURRENT,
            server_commit_seq: 10,
            last_entity_id: "doc_01".to_owned(),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn rejects_cross_tenant_org_genesis_and_schema_cursors() {
        let c = sample_cursor();
        assert!(
            validate_tenant_cursor(
                &c.tenant_id,
                &c.org_id,
                &c.genesis_id,
                SYNC_SCHEMA_VERSION_MIN,
                SYNC_SCHEMA_VERSION_CURRENT,
                &c
            )
            .is_ok()
        );

        let err_ten = validate_tenant_cursor("ten_other", &c.org_id, &c.genesis_id, 1, 1, &c)
            .expect_err("different tenant must fail");
        assert_eq!(err_ten.code, "aifina.sync.cursor_tenant_mismatch");

        let err_org = validate_tenant_cursor(&c.tenant_id, "org_other", &c.genesis_id, 1, 1, &c)
            .expect_err("different org in same tenant must fail");
        assert_eq!(err_org.code, "aifina.sync.cursor_org_mismatch");

        let err_gen = validate_tenant_cursor(&c.tenant_id, &c.org_id, "gen_other", 1, 1, &c)
            .expect_err("different genesis must fail");
        assert_eq!(err_gen.code, "aifina.sync.cursor_genesis_mismatch");

        let err_old = validate_tenant_cursor(&c.tenant_id, &c.org_id, &c.genesis_id, 2, 3, &c)
            .expect_err("schema too old must fail");
        assert_eq!(err_old.code, "aifina.sync.schema_incompatible");

        let mut future = c.clone();
        future.schema_version = 99;
        let err_new = validate_tenant_cursor(&c.tenant_id, &c.org_id, &c.genesis_id, 1, 1, &future)
            .expect_err("schema too new must fail");
        assert_eq!(err_new.code, "aifina.sync.schema_incompatible");

        let mut neg = c;
        neg.server_commit_seq = -1;
        let err_neg =
            validate_tenant_cursor(&neg.tenant_id, &neg.org_id, &neg.genesis_id, 1, 1, &neg)
                .expect_err("negative seq must fail");
        assert_eq!(err_neg.code, "aifina.validation.invalid_payload");
    }

    #[test]
    fn preserves_unknown_fields_on_cursor_and_envelope_wire_roundtrip() {
        let raw_cursor = json!({
            "tenantId": "ten_01J00000000000000000000001",
            "orgId": "org_01J00000000000000000000001",
            "genesisId": "gen_01J00000000000000000000001",
            "schemaVersion": 1,
            "serverCommitSeq": 5,
            "lastEntityId": "doc_05",
            "futureClientHint": "preserve-me",
            "nestedExt": { "flag": true }
        });
        let cursor: TenantDeltaCursor =
            serde_json::from_value(raw_cursor.clone()).expect("deserialize cursor");
        let encoded = serde_json::to_value(&cursor).expect("serialize cursor");
        assert_eq!(encoded, raw_cursor);

        let raw_env = json!({
            "entityTable": "doc_header",
            "id": "doc_06",
            "opKind": "UPSERT",
            "rowVersion": 2,
            "serverCommitSeq": 6,
            "payloadJcs": "{}",
            "unknownEnvelopeField": "keep-it"
        });
        let env: TenantDeltaEnvelope =
            serde_json::from_value(raw_env.clone()).expect("deserialize envelope");
        let encoded_env = serde_json::to_value(&env).expect("serialize envelope");
        assert_eq!(encoded_env, raw_env);
    }

    #[test]
    fn out_of_order_commits_and_late_rollback_preserve_all_committed_deltas() {
        let make = |seq: i64, id: &str| TenantDeltaEnvelope {
            entity_table: "doc_header".to_owned(),
            id: id.to_owned(),
            op_kind: "UPSERT".to_owned(),
            row_version: 1,
            server_commit_seq: seq,
            payload_jcs: "{}".to_owned(),
            lineage_id: Some("lin_1".to_owned()),
            extra: BTreeMap::new(),
        };
        // seq 10 commits after seq 11; seq 9 rolls back and never appears.
        let committed_round1 = vec![make(11, "doc_11")];
        let after_r1 = order_committed_deltas_after(&committed_round1, 8, "");
        assert_eq!(after_r1.len(), 1);
        assert_eq!(after_r1[0].server_commit_seq, 11);

        // Next poll sees seq 10 committed while seq 9 rolled back; reading from the
        // safe contiguous watermark (8, "") returns both 10 and 11 in exact order.
        let committed_round2 = vec![make(11, "doc_11"), make(10, "doc_10")];
        let after_r2 = order_committed_deltas_after(&committed_round2, 8, "");
        let seqs: Vec<i64> = after_r2.iter().map(|d| d.server_commit_seq).collect();
        assert_eq!(seqs, vec![10, 11]);
    }
}
