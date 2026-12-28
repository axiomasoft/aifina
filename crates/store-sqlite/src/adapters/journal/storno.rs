//! Read original book emissions and implement durable once-only full storno lookups on SQLite.
use super::{Repository, db};
use aifina_core::{ActorKind, BusinessDate, JournalEntryId, OrgId, ProblemDetails, TenantCtx};
use aifina_ledger::{
    application::red_storno_service::{
        FullStornoReceipt, FullStornoRepository, StockCompensationCheck, StornoAdmissionContext,
        sum_entry_sides,
    },
    domain::journal::sealed::SealedGroup,
};
use rusqlite::{Connection, OptionalExtension, params};

impl Repository<'_> {
    pub(super) async fn read_original(
        &mut self,
        id: &JournalEntryId,
    ) -> Result<SealedGroup, ProblemDetails> {
        let raw: String = self
            .conn
            .query_row(
                include_str!("../../../sql/universal_journal/queries/original_group.sql"),
                params![
                    self.ctx.org_id.as_str(),
                    id.as_str(),
                    self.ctx.read_sensitive,
                    &self.ctx.visible_direction_ids
                ],
                |r| r.get(0),
            )
            .map_err(db)?;
        serde_json::from_str(&raw).map_err(db)
    }

    fn receipt_from_stored_group(
        &self,
        org_id: &OrgId,
        raw_group: &str,
        request_hash: String,
        idempotency_key: String,
    ) -> Result<(FullStornoReceipt, SealedGroup), ProblemDetails> {
        let storno_group: SealedGroup = serde_json::from_str(raw_group).map_err(db)?;
        let target_idx = 0;
        let identity = storno_group
            .identities
            .get(target_idx)
            .ok_or_else(|| db("stored storno group missing entry identity"))?;
        let original_entry_id = identity
            .reversal
            .as_ref()
            .map(|r| r.entry_id.clone())
            .ok_or_else(|| db("stored storno entry missing reversal link"))?;
        let original_posting_group_id_raw: String = self
            .conn
            .query_row(
                "SELECT posting_group_id FROM fin_journal_entry WHERE org_id=?1 AND id=?2",
                params![org_id.as_str(), original_entry_id.as_str()],
                |r| r.get(0),
            )
            .map_err(db)?;
        let original_posting_group_id =
            JournalEntryId::parse(&original_posting_group_id_raw).map_err(db)?;
        let entry = storno_group
            .posting
            .entries
            .get(target_idx)
            .ok_or_else(|| db("stored storno group missing entry"))?;
        let (total_debit, total_credit) = sum_entry_sides(entry)?;
        let receipt = FullStornoReceipt {
            idempotency_key,
            request_hash,
            original_entry_id,
            original_posting_group_id,
            source_document_id: storno_group.posting.document_id.clone(),
            storno_entry_id: identity.id.clone(),
            storno_posting_group_id: storno_group.id.clone(),
            reason: storno_group.reason.clone().unwrap_or_default(),
            occurred_on: storno_group.posting.occurred_on,
            total_debit,
            total_credit,
            replayed: true,
        };
        Ok((receipt, storno_group))
    }
}

impl FullStornoRepository for Repository<'_> {
    async fn find_full_storno_by_key(
        &mut self,
        org_id: &OrgId,
        idempotency_key: &str,
    ) -> Result<Option<(FullStornoReceipt, SealedGroup)>, ProblemDetails> {
        let row: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT g.payload, e.request_hash, e.idempotency_key \
                 FROM fin_journal_entry e \
                 JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id \
                 JOIN fin_posting_group g ON g.org_id = e.org_id AND g.id = e.posting_group_id \
                 WHERE e.org_id = ?1 \
                   AND e.idempotency_key = ?2 \
                   AND e.storno_mode = 'red_negative' \
                   AND e.storno_scope = 'full' \
                   AND e.reversal_of_id IS NOT NULL \
                 ORDER BY e.book_code \
                 LIMIT 1",
                params![org_id.as_str(), idempotency_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        row.map(|(payload, request_hash, key)| {
            self.receipt_from_stored_group(org_id, &payload, request_hash, key)
        })
        .transpose()
    }

    async fn find_full_storno_for_original_group(
        &mut self,
        org_id: &OrgId,
        original_posting_group_id: &JournalEntryId,
    ) -> Result<Option<FullStornoReceipt>, ProblemDetails> {
        let row: Option<(String, String, String)> = self
            .conn
            .query_row(
                "SELECT g.payload, e.request_hash, e.idempotency_key \
                 FROM fin_journal_entry orig \
                 JOIN fin_journal_entry e \
                   ON e.org_id = orig.org_id AND e.reversal_of_id = orig.id \
                 JOIN fin_entry_seal s \
                   ON s.org_id = e.org_id AND s.entry_id = e.id \
                 JOIN fin_posting_group g \
                   ON g.org_id = e.org_id AND g.id = e.posting_group_id \
                 WHERE orig.org_id = ?1 \
                   AND orig.posting_group_id = ?2 \
                   AND e.storno_mode = 'red_negative' \
                   AND e.storno_scope = 'full' \
                 ORDER BY e.book_code \
                 LIMIT 1",
                params![org_id.as_str(), original_posting_group_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db)?;
        row.map(|(payload, request_hash, key)| {
            self.receipt_from_stored_group(org_id, &payload, request_hash, key)
                .map(|(receipt, _)| receipt)
        })
        .transpose()
    }

    async fn record_full_storno_receipt(
        &mut self,
        _receipt: &FullStornoReceipt,
    ) -> Result<(), ProblemDetails> {
        // `seal_group` already persisted `idempotency_key`, `request_hash`, `storno_mode`,
        // `storno_scope`, `reversal_of_id`, and `SealedGroup` payload atomically in SQLite.
        Ok(())
    }
}

pub(super) fn build_admission_context(
    conn: &Connection,
    ctx: &TenantCtx,
    source_org_id: OrgId,
    occurred_on: BusinessDate,
    current_source_version: u64,
    stock_compensation: StockCompensationCheck,
) -> Result<StornoAdmissionContext, ProblemDetails> {
    let role = ctx
        .active_role_id
        .strip_prefix("builtin.")
        .unwrap_or(&ctx.active_role_id);
    let can_reverse = ctx.actor_kind == ActorKind::Human
        && matches!(
            role,
            "standalone_owner"
                | "owner"
                | "cfo"
                | "chief_accountant"
                | "accountant"
                | "methodologist"
        );
    let d = occurred_on.inner();
    let period_id = format!("{:04}-{:02}", d.year(), d.month());
    let closed_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fin_period_lock \
             WHERE org_id = ?1 AND period_id = ?2 \
               AND lock_status IN ('SOFT_CLOSED', 'HARD_CLOSED', 'BFO_APPROVED_SEALED')",
            params![ctx.org_id.as_str(), &period_id],
            |r| r.get(0),
        )
        .map_err(db)?;
    let period_open = closed_count == 0;
    let allowed_fallback_period = (!period_open).then(|| {
        let (y, m) = if d.month() == 12 {
            (d.year() + 1, 1)
        } else {
            (d.year(), d.month() + 1)
        };
        format!("{y:04}-{m:02}")
    });
    Ok(StornoAdmissionContext {
        actor_id: ctx.actor_id.clone(),
        org_id: ctx.org_id.clone(),
        has_reverse_permission: can_reverse,
        has_source_permission: can_reverse,
        period_open,
        allowed_fallback_period,
        current_source_version,
        source_org_id,
        stock_compensation,
    })
}

pub(super) fn lookup_entry_org_id(
    conn: &Connection,
    entry_id: &JournalEntryId,
    fallback: &OrgId,
) -> Result<OrgId, ProblemDetails> {
    let found: Option<String> = conn
        .query_row(
            "SELECT org_id FROM fin_journal_entry WHERE id = ?1 LIMIT 1",
            params![entry_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    match found {
        Some(org) => OrgId::parse(&org).map_err(db),
        None => Ok(fallback.clone()),
    }
}

pub(super) fn lookup_storno_key_org_id(
    conn: &Connection,
    idempotency_key: &str,
    fallback: &OrgId,
) -> Result<OrgId, ProblemDetails> {
    let found: Option<String> = conn
        .query_row(
            "SELECT org_id FROM fin_journal_entry \
             WHERE idempotency_key = ?1 \
               AND storno_mode = 'red_negative' \
               AND storno_scope = 'full' \
               AND reversal_of_id IS NOT NULL \
             LIMIT 1",
            params![idempotency_key],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    match found {
        Some(org) => OrgId::parse(&org).map_err(db),
        None => Ok(fallback.clone()),
    }
}
