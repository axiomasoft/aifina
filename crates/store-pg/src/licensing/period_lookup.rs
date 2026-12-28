//! Authoritative DB-backed accounting period resolution for `LEGACY_STATUTORY_COMPLETION`.
//!
//! NEVER trusts period strings (`periodYm`, `period`, `docPeriod`, etc.) from client payloads.
//! Resolves the affected `YYYY-MM` strictly from authoritative RLS-protected rows
//! (`fin_journal_entry`, `doc_document`, `fin_period_close`, `lic_close_run_admission`,
//! `tax_obligation`, `tax_calculation`, `fin_period_lock`).

use aifina_core::ProblemDetails;
use aifina_licensing::parse_period_ym;
use serde_json::Value;

use crate::tenant_tx::{TenantTx, map_sqlx_error};

/// Authoritative entity identifier references extracted from HTTP route params or command payloads.
/// Contains ONLY record/resource identifiers — never client-claimed accounting period strings.
#[derive(Debug, Clone, Default)]
pub(crate) struct AuthoritativePeriodTarget {
    pub entry_id: Option<String>,
    pub document_id: Option<String>,
    pub period_close_id: Option<String>,
    pub close_run_id: Option<String>,
    pub obligation_id: Option<String>,
    pub calculation_id: Option<String>,
    pub period_lock_id: Option<String>,
}

fn non_empty_str_field(payload: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(s) = payload.get(*key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn normalize_ym_candidate(raw: &str) -> Option<String> {
    // `get` instead of slicing: a stored value with a multi-byte character inside its first
    // seven bytes must yield None, not panic the request.
    let prefix = raw.trim().get(..7)?;
    parse_period_ym(prefix).is_ok().then(|| prefix.to_owned())
}

impl AuthoritativePeriodTarget {
    /// Extracts entity identifiers from an HTTP `(path, parsed_body)` pair.
    /// Path parameters ALWAYS take precedence over body fields; period strings are NEVER read.
    #[must_use]
    pub(crate) fn from_http(path: &str, body: &Value) -> Self {
        let mut target = Self::from_command_payload(body);
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        // `/api/v1/ledger/entries/{entryId}/red-storno`
        if segs.len() == 6
            && segs[0] == "api"
            && segs[1] == "v1"
            && segs[2] == "ledger"
            && segs[3] == "entries"
            && segs[5] == "red-storno"
        {
            target.entry_id = Some(segs[4].to_owned());
        }
        // `/api/v1/ledger/periods/{periodId}/...`
        if segs.len() >= 5
            && segs[0] == "api"
            && segs[1] == "v1"
            && segs[2] == "ledger"
            && segs[3] == "periods"
        {
            target.period_lock_id = Some(segs[4].to_owned());
        }
        // `/api/v1/docs/primary/{docId}/...`
        if segs.len() >= 5
            && segs[0] == "api"
            && segs[1] == "v1"
            && segs[2] == "docs"
            && segs[3] == "primary"
        {
            target.document_id = Some(segs[4].to_owned());
        }
        // `/api/v1/tax/demands/{demandId}/build-package`
        if segs.len() == 6
            && segs[0] == "api"
            && segs[1] == "v1"
            && segs[2] == "tax"
            && segs[3] == "demands"
            && segs[5] == "build-package"
        {
            target.obligation_id = Some(segs[4].to_owned());
            if target.document_id.is_none() {
                target.document_id = Some(segs[4].to_owned());
            }
        }
        target
    }

    /// Extracts ONLY authoritative entity ID references from a `CommandBus` payload.
    /// Deliberately ignores client-supplied period strings (`periodYm`, `targetPeriodYm`, `docPeriod`, `period`).
    #[must_use]
    pub(crate) fn from_command_payload(payload: &Value) -> Self {
        Self {
            entry_id: non_empty_str_field(
                payload,
                &[
                    "entryId",
                    "reversedEntryId",
                    "journalEntryId",
                    "originalEntryId",
                ],
            ),
            document_id: non_empty_str_field(
                payload,
                &["originalDocumentId", "documentId", "docId"],
            ),
            period_close_id: non_empty_str_field(payload, &["periodCloseId"]),
            close_run_id: non_empty_str_field(payload, &["closeRunId"]),
            obligation_id: non_empty_str_field(payload, &["taxObligationId", "obligationId"]),
            calculation_id: non_empty_str_field(payload, &["calculationId", "taxCalculationId"]),
            period_lock_id: non_empty_str_field(payload, &["periodLockId", "periodId"]),
        }
    }
}

/// Resolves the authoritative `YYYY-MM` accounting period for `target` inside an open RLS `TenantTx`.
/// Returns `Ok(None)` when no authoritative DB record exists (fail-closed in legacy statutory mode).
pub(crate) async fn resolve_authoritative_period_in_tx(
    tx: &mut TenantTx<'_>,
    org_id: &str,
    target: &AuthoritativePeriodTarget,
) -> Result<Option<String>, ProblemDetails> {
    if let Some(ref entry_id) = target.entry_id {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT posting_period, occurred_on FROM public.fin_journal_entry WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(entry_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        return Ok(row.and_then(|(pp, occ)| {
            normalize_ym_candidate(&pp).or_else(|| normalize_ym_candidate(&occ))
        }));
    }

    if let Some(ref close_run_id) = target.close_run_id {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT period_ym FROM public.lic_close_run_admission WHERE org_id = $1 AND close_run_id = $2",
        )
        .bind(org_id)
        .bind(close_run_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        return Ok(row.and_then(|(ym,)| normalize_ym_candidate(&ym)));
    }

    if let Some(ref period_close_id) = target.period_close_id {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT period_end FROM public.fin_period_close WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(period_close_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        return Ok(row.and_then(|(pe,)| normalize_ym_candidate(&pe)));
    }

    if let Some(ref obligation_id) = target.obligation_id {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT period_key, due_on FROM public.tax_obligation WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(obligation_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        if let Some((pk, due)) = row {
            return Ok(normalize_ym_candidate(&pk).or_else(|| normalize_ym_candidate(&due)));
        }
    }

    if let Some(ref doc_id) = target.document_id {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT economic_date FROM public.doc_document WHERE org_id = $1 AND id = $2",
        )
        .bind(org_id)
        .bind(doc_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        return Ok(row.and_then(|(ed,)| normalize_ym_candidate(&ed)));
    }

    if let Some(ref calc_id) = target.calculation_id {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT d.economic_date
             FROM public.tax_calculation c
             JOIN public.doc_document d ON d.org_id = c.org_id AND d.id = c.document_id
             WHERE c.org_id = $1 AND c.id = $2",
        )
        .bind(org_id)
        .bind(calc_id)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        return Ok(row.and_then(|(ed,)| normalize_ym_candidate(&ed)));
    }

    if let Some(ref pid) = target.period_lock_id {
        let lock_row: Option<(String,)> = sqlx::query_as(
            "SELECT period_id FROM public.fin_period_lock WHERE org_id = $1 AND period_id = $2 LIMIT 1",
        )
        .bind(org_id)
        .bind(pid)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        if let Some((stored_pid,)) = lock_row {
            return Ok(normalize_ym_candidate(&stored_pid));
        }
        let cr_row: Option<(String,)> = sqlx::query_as(
            "SELECT period_ym FROM public.lic_close_run_admission WHERE org_id = $1 AND (period_ym = $2 OR close_run_id = $2) LIMIT 1",
        )
        .bind(org_id)
        .bind(pid)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        if let Some((ym,)) = cr_row {
            return Ok(normalize_ym_candidate(&ym));
        }
        let je_row: Option<(String,)> = sqlx::query_as(
            "SELECT posting_period FROM public.fin_journal_entry WHERE org_id = $1 AND posting_period = $2 LIMIT 1",
        )
        .bind(org_id)
        .bind(pid)
        .fetch_optional(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details())?;
        if let Some((pp,)) = je_row {
            return Ok(normalize_ym_candidate(&pp));
        }
    }

    Ok(None)
}

/// Checks whether an `OPEN` `lic_close_run_admission` pins statutory completion specifically for
/// `target` / `resolved_period` (preventing an open close run for one period from admitting
/// operations against a different unpaid period).
pub(crate) async fn has_open_close_run_for_target(
    tx: &mut TenantTx<'_>,
    org_id: &str,
    target: &AuthoritativePeriodTarget,
    resolved_period: Option<&str>,
) -> Result<bool, ProblemDetails> {
    if let Some(ref close_run_id) = target.close_run_id {
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.lic_close_run_admission WHERE org_id = $1 AND close_run_id = $2 AND status = 'OPEN')",
        )
        .bind(org_id)
        .bind(close_run_id)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details());
    }
    if let Some(period_ym) = resolved_period {
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM public.lic_close_run_admission WHERE org_id = $1 AND period_ym = $2 AND status = 'OPEN')",
        )
        .bind(org_id)
        .bind(period_ym)
        .fetch_one(tx.conn())
        .await
        .map_err(|e| map_sqlx_error(e, org_id).to_problem_details());
    }
    Ok(false)
}

#[cfg(test)]
mod period_prefix_tests {
    use super::normalize_ym_candidate;

    #[test]
    fn non_ascii_within_prefix_is_rejected_without_panicking() {
        assert_eq!(
            normalize_ym_candidate("2026-03-15").as_deref(),
            Some("2026-03")
        );
        assert_eq!(normalize_ym_candidate("2026-0й-01"), None);
        assert_eq!(normalize_ym_candidate("202"), None);
    }
}
