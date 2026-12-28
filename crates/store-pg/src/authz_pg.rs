//! PostgreSQL 19 `TenantTx` adapters for P2.4 authz persistence, 8-GUC verification,
//! `authz_read_audit` (`Δ1` fail-closed same-TX WORM insert), `sys_audit_record`,
//! `core_membership.last_active_persona`, `authz_rules_version`, and FLS ledger reads.

use std::collections::BTreeSet;

use aifina_authz::{
    JournalLineRow, MandatorySecurityRewriter, QuerySecurityMode, ReadAuditEntry,
    RewrittenJournalResult, SodAuditRecord, SubjectSnapshot, requires_audit_read,
};
use aifina_core::{ActorKind, CurrencyCode, Money, PrefixedUlid};
use sqlx::Row;

use crate::pool_factory::PgStoreError;
use crate::tenant_tx::{TenantPrologueCtx, TenantTx, map_sqlx_error};

/// Canonical `authz_ability.key` required on `authz_resource_grant` rows for executive-secret access.
pub const EXECUTIVE_PAYROLL_ABILITY_KEY: &str = "payroll.sensitive.read";

/// Reads back all 8 transaction-local `axioma.*` GUCs from the live PostgreSQL connection.
pub async fn read_current_8guc_context(
    tx: &mut TenantTx<'_>,
) -> Result<TenantPrologueCtx, PgStoreError> {
    let org_id = tx.org_id().to_owned();
    let row = sqlx::query(
        "SELECT
            COALESCE(current_setting('axioma.tenant_id', true), ''),
            COALESCE(current_setting('axioma.org_id', true), ''),
            COALESCE(current_setting('axioma.actor_id', true), ''),
            COALESCE(current_setting('axioma.active_persona', true), ''),
            COALESCE(current_setting('axioma.visible_direction_ids', true), ''),
            COALESCE(current_setting('axioma.read_sensitive', true), 'false'),
            COALESCE(current_setting('axioma.sandbox', true), 'false'),
            COALESCE(current_setting('axioma.placement_epoch', true), '0')",
    )
    .fetch_one(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id))?;

    let read_sens_str: String = row
        .try_get(5)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let sandbox_str: String = row
        .try_get(6)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let epoch_str: String = row
        .try_get(7)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    Ok(TenantPrologueCtx {
        tenant_id: row
            .try_get(0)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        org_id: row
            .try_get(1)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        actor_id: row
            .try_get(2)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        active_persona: row
            .try_get(3)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        visible_direction_ids: row
            .try_get(4)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
        read_sensitive: read_sens_str == "true" || read_sens_str == "on" || read_sens_str == "1",
        sandbox: sandbox_str == "true" || sandbox_str == "on" || sandbox_str == "1",
        placement_epoch: epoch_str.parse::<i64>().unwrap_or(0),
    })
}

/// Inserts a WORM `authz_read_audit` record inside the active `TenantTx` (`Δ1`).
pub async fn insert_authz_read_audit_in_tx(
    tx: &mut TenantTx<'_>,
    entry: &ReadAuditEntry,
) -> Result<(), PgStoreError> {
    let org_id = entry.org_id.to_string();
    let actor_kind = match entry.actor_kind {
        ActorKind::Human => "human",
        ActorKind::Ai => "ai",
        ActorKind::Service => "service",
    };
    sqlx::query(
        "SELECT axioma.fn_record_authz_read_audit($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&entry.id)
    .bind(entry.occurred_at_ms)
    .bind(&org_id)
    .bind(&entry.user_id)
    .bind(actor_kind)
    .bind(entry.initiator_user_id.as_deref())
    .bind(&entry.resource_type)
    .bind(&entry.resource_id)
    .bind(entry.sensitivity.as_str())
    .bind(&entry.channel)
    .bind(entry.row_count)
    .execute(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id))?;
    Ok(())
}

/// Inserts a WORM `sys_audit_record` row inside the active mutation `TenantTx`.
pub async fn insert_sys_audit_record_in_tx(
    tx: &mut TenantTx<'_>,
    entry: &SodAuditRecord,
    actor_kind: ActorKind,
    correlation_id: &str,
    now_ms: i64,
) -> Result<(), PgStoreError> {
    let org_id = entry.org_id.to_string();
    let rec_id = PrefixedUlid::generate("aud").map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let ak = match actor_kind {
        ActorKind::Human => "human",
        ActorKind::Ai => "ai",
        ActorKind::Service => "service",
    };
    sqlx::query(
        "INSERT INTO public.sys_audit_record
            (id, created_at, org_id, actor_kind, actor_id, initiator_user_id, action,
             object_type, object_id, reason, correlation_id)
         VALUES ($1, $2, $3, $4, $5, $5, $6, $7, $8, $9, $10)",
    )
    .bind(rec_id.as_str())
    .bind(now_ms)
    .bind(&org_id)
    .bind(ak)
    .bind(&entry.principal_id)
    .bind(&entry.action)
    .bind(&entry.rule_code)
    .bind(&entry.object_id)
    .bind(&entry.reason)
    .bind(correlation_id)
    .execute(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id))?;
    Ok(())
}

/// Updates `core_membership.last_active_persona` inside `TenantTx` under `FORCE RLS`.
pub async fn persist_last_active_persona_in_tx(
    tx: &mut TenantTx<'_>,
    org_id: &str,
    user_id: &str,
    persona: &str,
) -> Result<u64, PgStoreError> {
    let res = sqlx::query(
        "UPDATE public.core_membership
         SET last_active_persona = $3
         WHERE org_id = $1 AND user_id = $2",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(persona)
    .execute(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(res.rows_affected())
}

/// Inserts a strictly monotonic `authz_rules_version` bump inside the active `TenantTx` (`0 TTL`),
/// serialized per `org_id` via `pg_advisory_xact_lock` with monotonic CAS (`version > current_max`).
pub async fn bump_authz_rules_version_in_tx(
    tx: &mut TenantTx<'_>,
    org_id: &str,
    subject_user_id: Option<&str>,
    version: i64,
    bumped_at_ms: i64,
    cause: &str,
) -> Result<(), PgStoreError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('authz_rules_version:' || $1, 0))")
        .bind(org_id)
        .execute(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id))?;

    let current_max: Option<i64> =
        sqlx::query("SELECT MAX(version) FROM public.authz_rules_version WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| map_sqlx_error(e, org_id))?
            .try_get(0)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    if version <= 0 || current_max.is_some_and(|max_ver| version <= max_ver) {
        return Err(PgStoreError::IdempotencyRevisionMismatch(format!(
            "authz_rules_version CAS conflict for org `{org_id}`: requested {version} <= persisted {:?}",
            current_max.unwrap_or(0)
        )));
    }

    let id = PrefixedUlid::generate("arv").map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sqlx::query(
        "INSERT INTO public.authz_rules_version
            (id, created_at, org_id, version, subject_user_id, bumped_at, cause)
         VALUES ($1, $2, $3, $4, $5, $2, $6)",
    )
    .bind(id.as_str())
    .bind(bumped_at_ms)
    .bind(org_id)
    .bind(version)
    .bind(subject_user_id)
    .bind(cause)
    .execute(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, org_id))?;
    Ok(())
}

/// Reads `fin_journal_line` joined with `fin_journal_entry` inside `TenantTx` (under PG 19
/// `FORCE RLS`), loads live `authz_resource_grant` rows for executive-secret access validated
/// against PostgreSQL `NOW()`, exact ability `payroll.sensitive.read`, and executive-payroll
/// `resource_type`, and applies `MandatorySecurityRewriter` dual-leg filtering before aggregation.
pub async fn query_journal_lines_fls_in_tx(
    tx: &mut TenantTx<'_>,
    snapshot: &SubjectSnapshot,
    mode: QuerySecurityMode,
) -> Result<RewrittenJournalResult, PgStoreError> {
    query_journal_lines_fls_at_in_tx(tx, snapshot, mode, None).await
}

/// Same as [`query_journal_lines_fls_in_tx`], also enforcing an optional live caller UTC
/// evaluation timestamp (`evaluation_now_ms`, strictly `>= NOW()` via `GREATEST`, NEVER the
/// cached `snapshot.compiled_at_secs`).
pub async fn query_journal_lines_fls_at_in_tx(
    tx: &mut TenantTx<'_>,
    snapshot: &SubjectSnapshot,
    mode: QuerySecurityMode,
    evaluation_now_ms: Option<i64>,
) -> Result<RewrittenJournalResult, PgStoreError> {
    let org_id = snapshot.org_id.to_string();

    // B5: Load ONLY active `allow` grants matching exact `payroll.sensitive.read` ability and
    // executive-payroll resource_type, checking expiry strictly against live PostgreSQL `NOW()`
    // (and optional live caller timestamp via GREATEST) — NEVER cached `snapshot.compiled_at_secs`!
    let mut effective_snap = snapshot.clone();
    let grant_rows = sqlx::query(
        "SELECT g.resource_type, g.resource_id
         FROM public.authz_resource_grant g
         JOIN public.authz_ability a
           ON a.id = g.ability_id
         WHERE g.org_id = $1
           AND g.subject_user_id = $2
           AND g.edge_kind = 'allow'
           AND a.key = $3
           AND a.status = 'active'
           AND g.resource_type IN (
               'payroll_register',
               'pay_calc_register',
               'pay_gl_subledger_link',
               'executive_payroll'
           )
           AND (
               g.valid_to IS NULL
               OR g.valid_to > GREATEST(
                   (FLOOR(EXTRACT(EPOCH FROM NOW()) * 1000))::BIGINT,
                   COALESCE($4::BIGINT, (FLOOR(EXTRACT(EPOCH FROM NOW()) * 1000))::BIGINT)
               )
           )",
    )
    .bind(&org_id)
    .bind(&snapshot.user_id)
    .bind(EXECUTIVE_PAYROLL_ABILITY_KEY)
    .bind(evaluation_now_ms)
    .fetch_all(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id))?;

    let mut pg_grants: BTreeSet<(String, String)> = BTreeSet::new();
    for grow in grant_rows {
        let rtype: String = grow
            .try_get(0)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let rid: String = grow
            .try_get(1)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        pg_grants.insert((rtype, rid));
    }

    let rows = sqlx::query(
        "SELECT l.entry_id, l.id, COALESCE(av.code, l.account_version_id) AS account_code,
                l.direction_id, l.currency,
                CASE WHEN l.side = 'debit' THEN l.amount_minor ELSE 0 END AS debit_minor,
                CASE WHEN l.side = 'credit' THEN l.amount_minor ELSE 0 END AS credit_minor,
                l.is_sensitive_entry AS is_sens,
                (COALESCE(cls.is_executive_secret, FALSE) OR COALESCE(ra.article_kind = 'executive_payroll', FALSE)) AS is_exec_secret,
                cls.executive_resource_type AS exec_res_type,
                COALESCE(
                    cls.executive_resource_id,
                    CASE
                        WHEN COALESCE(cls.is_executive_secret, FALSE) OR COALESCE(ra.article_kind = 'executive_payroll', FALSE)
                        THEN COALESCE(e.document_id, l.article_id)
                        ELSE NULL
                    END
                ) AS exec_res_id
         FROM public.fin_journal_line l
         JOIN public.fin_journal_entry e ON e.org_id = l.org_id AND e.id = l.entry_id
         LEFT JOIN public.fin_journal_line_classification cls
                ON cls.org_id = l.org_id AND cls.entry_id = l.entry_id
         LEFT JOIN public.fin_account_version av
                ON av.org_id = l.org_id AND av.id = l.account_version_id
         LEFT JOIN public.ref_article ra
                ON ra.org_id = l.org_id AND ra.id = l.article_id
         WHERE l.org_id = $1
         ORDER BY l.entry_id, l.line_no, l.id",
    )
    .bind(&org_id)
    .fetch_all(tx.conn())
    .await
    .map_err(|e| map_sqlx_error(e, &org_id))?;

    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        let currency_str: String = row
            .try_get(4)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let currency = CurrencyCode::parse(&currency_str).map_err(|e| {
            PgStoreError::Backend(format!(
                "invalid journal line currency `{currency_str}`: {e}"
            ))
        })?;
        let debit_minor: i64 = row
            .try_get(5)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let credit_minor: i64 = row
            .try_get(6)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let is_sens: bool = row
            .try_get(7)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let is_exec_secret: bool = row
            .try_get(8)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let exec_res_type: Option<String> = row
            .try_get(9)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let exec_res_id: Option<String> = row
            .try_get(10)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;

        let matched_exec_res_id = if is_exec_secret {
            exec_res_id.and_then(|rid| {
                let in_pg = match exec_res_type.as_deref() {
                    Some(req_rt) => pg_grants.contains(&(req_rt.to_owned(), rid.clone())),
                    None => pg_grants.iter().any(|(_, id)| id == &rid),
                };
                if in_pg {
                    effective_snap.executive_secret_grants.insert(rid.clone());
                    Some(rid)
                } else if snapshot.executive_secret_grants.contains(&rid) {
                    Some(rid)
                } else {
                    None
                }
            })
        } else {
            exec_res_id
        };

        lines.push(JournalLineRow {
            entry_id: row
                .try_get(0)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
            line_id: row
                .try_get(1)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
            account_code: row
                .try_get(2)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
            direction_id: row
                .try_get(3)
                .map_err(|e| PgStoreError::Backend(e.to_string()))?,
            debit: Money {
                minor: debit_minor,
                currency,
            },
            credit: Money {
                minor: credit_minor,
                currency,
            },
            is_sensitive_entry: is_sens || is_exec_secret,
            is_executive_secret: is_exec_secret,
            executive_resource_id: matched_exec_res_id,
        });
    }

    Ok(MandatorySecurityRewriter::filter_journal_lines(
        &effective_snap,
        mode,
        &lines,
    ))
}

/// Inserts `authz_read_audit` in `tx` when required by `Δ1` and commits BEFORE returning `payload`.
pub async fn commit_audited_pg_read<T>(
    mut tx: TenantTx<'_>,
    snapshot: &SubjectSnapshot,
    entry: &ReadAuditEntry,
    payload: T,
) -> Result<T, PgStoreError> {
    if requires_audit_read(snapshot.active_persona, entry.sensitivity) {
        insert_authz_read_audit_in_tx(&mut tx, entry).await?;
    }
    tx.commit().await?;
    Ok(payload)
}

/// Persisted `public.authz_user_role` joined with `public.authz_role` identity and origin fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedUserRoleRow {
    /// Assignment ID (`asn_...`).
    pub id: String,
    /// User ID (`usr_...`).
    pub user_id: String,
    /// Role definition primary key (`rol_...` or `builtin.*`).
    pub role_id: String,
    /// Role owner organization (`None` for global built-in roles, `Some(org_id)` for custom).
    pub role_org_id: Option<String>,
    /// Role origin kind from `public.authz_role.kind` (`builtin` or `custom`).
    pub role_kind: String,
    /// Role key (`builtin.*` or org-scoped custom key).
    pub role_key: String,
    /// `true` when multiple active `authz_role` definitions share `(org_id, key)`.
    pub role_ambiguous: bool,
    /// Assignment activation timestamp (epoch seconds).
    pub valid_from_secs: i64,
    /// Optional expiry timestamp (epoch seconds).
    pub valid_to_secs: Option<i64>,
    /// Principal that granted the role.
    pub granted_by: String,
    /// Grant reason metadata.
    pub grant_reason: String,
}

/// Reads active role assignments for `org_id` inside a fenced read-only `TenantTx`.
pub async fn query_active_user_role_assignments_in_tx(
    tx: &mut TenantTx<'_>,
    org_id: &str,
) -> Result<Vec<PersistedUserRoleRow>, PgStoreError> {
    let rows = sqlx::query(
        "SELECT ur.id, ur.user_id, r.id AS role_id, r.org_id AS role_org_id, \
                r.kind AS role_kind, r.key AS role_key, \
                (SELECT COUNT(DISTINCT d.id) > 1 \
                   FROM public.authz_role d \
                  WHERE d.key = r.key \
                    AND d.org_id IS NOT DISTINCT FROM r.org_id \
                    AND UPPER(d.status) = 'ACTIVE') AS role_ambiguous, \
                ur.valid_from, ur.valid_to, \
                ur.granted_by, ur.grant_reason \
         FROM public.authz_user_role ur \
         JOIN public.authz_role r \
           ON r.id = ur.role_id \
          AND (r.org_id IS NULL OR r.org_id = ur.org_id) \
         WHERE ur.org_id = $1 \
           AND UPPER(r.status) = 'ACTIVE' \
         ORDER BY ur.valid_from ASC, ur.id ASC",
    )
    .bind(org_id)
    .fetch_all(tx.conn())
    .await
    .map_err(|e| crate::tenant_tx::map_sqlx_error(e, org_id))?;

    Ok(rows
        .into_iter()
        .map(|r| PersistedUserRoleRow {
            id: r.get("id"),
            user_id: r.get("user_id"),
            role_id: r.get("role_id"),
            role_org_id: r.get("role_org_id"),
            role_kind: r.get("role_kind"),
            role_key: r.get("role_key"),
            role_ambiguous: r.get("role_ambiguous"),
            valid_from_secs: r.get("valid_from"),
            valid_to_secs: r.get("valid_to"),
            granted_by: r.get("granted_by"),
            grant_reason: r.get("grant_reason"),
        })
        .collect())
}
