//! PostgreSQL 19 single-snapshot readers for deal settlement snapshot v2 (`C56a`)
//! and movement history with reversal back-links (`C56b`).

use std::collections::BTreeSet;

use aifina_bridges::sibling::{
    deal::{F1_MAX_PAGE_LIMIT, hidden, invalid, snapshot_stale},
    default_external_system,
    settlement_v2::{
        CursorScopeV2, DocumentStatusV2, InvoiceRowV2, KIND_BATCH_SNAPSHOT_V2, KIND_HISTORY_V2,
        KIND_SNAPSHOT_V2, MAX_BATCH_DEAL_LIMIT, MAX_SNAPSHOT_V2_PAGE_LIMIT, MovementKindV2,
        SETTLEMENT_CONTRACT_VERSION_V2, SETTLEMENT_SCHEMA_VERSION_V2, SettlementBatchSnapshotV2,
        SettlementHistoryV2, SettlementMovementV2, SettlementSnapshotV2, SettlementStateV2,
        compute_totals_by_currency, currency_mismatch, decode_cursor_v2, derive_settlement_state,
        encode_cursor_v2, format_utc_date, format_utc_rfc3339, row_key_v2,
    },
    unavailable, uuid_v7,
};
use aifina_core::{CurrencyCode, DocumentId, PrefixedUlid, ProblemDetails, TenantCtx, WireMoney};
use aifina_ports::QueryPage;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Row};

use super::pg_err;

const REQUIRE_DEAL_SQL: &str = "
SELECT internal_id
FROM public.ext_identity_link
WHERE org_id = $1
  AND external_system = $4
  AND entity_kind = 'deal'
  AND external_id = $2
  AND COALESCE(valid_from, created_at) <= $3
  AND (valid_to IS NULL OR valid_to > $3)
LIMIT 2";

const COUNT_HIDDEN_DIRECTION_DOCS_SQL: &str = "
SELECT COUNT(*)
FROM public.doc_header d
WHERE d.org_id = $1
  AND (
      $4 <> '*'
      AND (
          d.direction_id IS NULL
          OR replace(',' || $4 || ',', ',' || d.direction_id || ',', '') = ',' || $4 || ','
      )
  )
  AND EXISTS (
      SELECT 1 FROM public.ext_identity_link ext
      WHERE ext.org_id = d.org_id
        AND ext.internal_id = d.id
        AND ext.entity_kind = 'deal_document'
        AND ext.external_system = $5
        AND ext.external_id = $2 || '/' || d.id
        AND COALESCE(ext.valid_from, ext.created_at) <= $3
        AND (ext.valid_to IS NULL OR ext.valid_to > $3)
  )";

const DEAL_SETTLEMENT_ROWS_SQL: &str = "
SELECT
    d.id,
    COALESCE(d.number, '') AS number,
    d.economic_date,
    d.status AS doc_status,
    d.currency AS doc_currency,
    d.total_minor AS gross_minor,
    CAST(GREATEST(d.draft_revision, 1) AS TEXT) AS doc_revision,
    (
        SELECT COUNT(*)
        FROM public.fin_open_item oi
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
    ) AS open_item_count,
    (
        SELECT COUNT(*)
        FROM public.fin_open_item oi
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND oi.currency <> d.currency
    ) AS mismatched_currency_items,
    (
        SELECT COUNT(*)
        FROM public.fin_open_item oi
        JOIN public.fin_settlement_leg l ON l.org_id = oi.org_id AND l.open_item_id = oi.id
        JOIN public.fin_settlement_batch b ON b.org_id = l.org_id AND b.id = l.batch_id
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND b.book_code = 'RSBU'
    ) AS movement_count,
    (
        SELECT COUNT(DISTINCT b.id)
        FROM public.fin_open_item oi
        JOIN public.fin_settlement_leg l ON l.org_id = oi.org_id AND l.open_item_id = oi.id
        JOIN public.fin_settlement_batch b ON b.org_id = l.org_id AND b.id = l.batch_id
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND b.book_code = 'RSBU'
    ) AS batch_count,
    (
        SELECT COALESCE(SUM(-l.delta_amount_minor), 0)::NUMERIC::TEXT
        FROM public.fin_open_item oi
        JOIN public.fin_settlement_leg l ON l.org_id = oi.org_id AND l.open_item_id = oi.id
        JOIN public.fin_settlement_batch b ON b.org_id = l.org_id AND b.id = l.batch_id
        LEFT JOIN public.fin_settlement_batch orig
          ON orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND oi.currency = d.currency
          AND b.book_code = 'RSBU'
          AND (
              (b.batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'WRITE_OFF') AND l.delta_amount_minor < 0)
              OR (
                  b.batch_kind = 'UNALLOCATION'
                  AND l.delta_amount_minor > 0
                  AND orig.id IS NOT NULL
                  AND orig.book_code = b.book_code
                  AND orig.batch_kind <> 'UNALLOCATION'
              )
          )
    ) AS confirmed_paid_text,
    (
        SELECT COUNT(*)
        FROM public.fin_open_item oi
        JOIN public.fin_settlement_leg l ON l.org_id = oi.org_id AND l.open_item_id = oi.id
        JOIN public.fin_settlement_batch b ON b.org_id = l.org_id AND b.id = l.batch_id
        LEFT JOIN public.fin_settlement_batch orig
          ON orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND b.book_code = 'RSBU'
          AND NOT (
              (b.batch_kind IN ('CLEARING', 'TRIPARTITE_NETTING', 'UKD_ADJUSTMENT', 'WRITE_OFF') AND l.delta_amount_minor < 0)
              OR (
                  b.batch_kind = 'UNALLOCATION'
                  AND l.delta_amount_minor > 0
                  AND orig.id IS NOT NULL
                  AND orig.book_code = b.book_code
                  AND orig.batch_kind <> 'UNALLOCATION'
              )
          )
    ) AS invalid_movement_count,
    (
        SELECT COALESCE(SUM(oi.orig_amount_minor - oi.open_amount_minor), 0)::NUMERIC::TEXT
        FROM public.fin_open_item oi
        WHERE oi.org_id = d.org_id
          AND oi.source_document_id = d.id
          AND oi.book_code = 'RSBU'
          AND oi.item_kind = 'AR_INVOICE'
          AND oi.currency = d.currency
    ) AS open_item_settled_text,
    (
        SELECT EXISTS (
            SELECT 1
            FROM public.doc_archive_artifact a
            JOIN public.doc_archive_manifest m
              ON m.org_id = a.org_id AND m.id = a.manifest_id
            WHERE m.org_id = d.org_id
              AND m.document_id = d.id
              AND lower(a.filename) LIKE '%.pdf'
        )
    ) AS has_pdf
FROM public.doc_header d
WHERE d.org_id = $1
  AND (
      $4 = '*'
      OR (
          d.direction_id IS NOT NULL
          AND replace(',' || $4 || ',', ',' || d.direction_id || ',', '') <> ',' || $4 || ','
      )
  )
  AND EXISTS (
      SELECT 1 FROM public.ext_identity_link ext
      WHERE ext.org_id = d.org_id
        AND ext.internal_id = d.id
        AND ext.entity_kind = 'deal_document'
        AND ext.external_system = $5
        AND ext.external_id = $2 || '/' || d.id
        AND COALESCE(ext.valid_from, ext.created_at) <= $3
        AND (ext.valid_to IS NULL OR ext.valid_to > $3)
  )
ORDER BY d.id COLLATE \"C\" ASC";

const INVOICE_MOVEMENTS_SQL: &str = "
SELECT
    l.id AS movement_id,
    b.id AS batch_id,
    b.created_at AS batch_created_at_ms,
    b.batch_kind,
    b.book_code,
    b.clearing_entry_id AS basis_ref,
    b.reversal_of_batch_id,
    l.leg_no,
    l.delta_amount_minor,
    oi.currency AS item_currency,
    orig.id AS orig_batch_id,
    orig.batch_kind AS orig_batch_kind,
    orig.book_code AS orig_book_code,
    EXISTS (
        SELECT 1 FROM public.fin_settlement_leg orig_leg
        WHERE orig_leg.org_id = l.org_id
          AND orig_leg.batch_id = b.reversal_of_batch_id
          AND orig_leg.open_item_id = l.open_item_id
          AND orig_leg.leg_role = l.leg_role
          AND orig_leg.delta_amount_minor = -l.delta_amount_minor
    ) AS orig_leg_matched
FROM public.fin_open_item oi
JOIN public.fin_settlement_leg l
  ON l.org_id = oi.org_id AND l.open_item_id = oi.id
JOIN public.fin_settlement_batch b
  ON b.org_id = l.org_id AND b.id = l.batch_id
LEFT JOIN public.fin_settlement_batch orig
  ON orig.org_id = b.org_id AND orig.id = b.reversal_of_batch_id
WHERE oi.org_id = $1
  AND oi.source_document_id = $2
  AND oi.book_code = 'RSBU'
  AND oi.item_kind = 'AR_INVOICE'
  AND b.book_code = 'RSBU'
ORDER BY b.created_at ASC, l.batch_id COLLATE \"C\" ASC, l.leg_no ASC, l.id COLLATE \"C\" ASC";

/// Parsed filter options shared by PG snapshot and history readers.
#[derive(Debug, Clone)]
pub struct DealReadParams<'a> {
    /// External deal UUIDv7.
    pub deal_uuid: String,
    /// Optional target invoice ID (required for history).
    pub invoice_id: Option<DocumentId>,
    /// Confirmed company mapping version.
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Optional currency filter/binding.
    pub currency: Option<CurrencyCode>,
    /// Optional opaque cursor token.
    pub cursor: Option<&'a str>,
    /// Optional previous cursor token for repeated-cursor detection (`409`).
    pub previous_cursor: Option<&'a str>,
    /// Optional expected snapshot token (`409` on mismatch).
    pub expected_snapshot: Option<&'a str>,
    /// Optional expected settlement version (`409` on mismatch).
    pub expected_settlement_version: Option<&'a str>,
    /// Page size (`1..=50`).
    pub limit: u32,
    /// Trusted external system namespace.
    pub external_system: String,
    /// Server evaluation timestamp (Unix ms).
    pub now_ms: i64,
    /// Source snapshot timestamp (Unix ms, `<= now_ms`).
    pub source_ms: i64,
}

impl<'a> DealReadParams<'a> {
    /// Parses request parameters from `QueryRequest.filters`.
    pub fn from_filters(filters: &'a Value, default_now_ms: i64) -> Result<Self, ProblemDetails> {
        let deal_uuid = uuid_v7(filters["dealUuid"].as_str().unwrap_or_default())
            .map(|u| u.to_string())
            .map_err(|_| hidden())?;
        let invoice_id = filters
            .get("invoiceId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| DocumentId::parse(s).map_err(|_| hidden()))
            .transpose()?;
        let mapping_version = filters
            .get("mappingVersion")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .ok_or_else(|| invalid("missing mappingVersion"))?;
        let assignment_epoch = filters
            .get("assignmentEpoch")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .ok_or_else(|| invalid("missing assignmentEpoch"))?;
        let currency = filters
            .get("currency")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| CurrencyCode::parse(s).map_err(|_| invalid("invalid currency")))
            .transpose()?;
        let limit = match filters.get("limit") {
            None | Some(Value::Null) => F1_MAX_PAGE_LIMIT,
            Some(v) => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (1..=MAX_SNAPSHOT_V2_PAGE_LIMIT).contains(n))
                .ok_or_else(|| invalid("limit must be between 1 and 50"))?,
        };
        let external_system = filters
            .get("externalSystem")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map_or_else(default_external_system, str::to_owned);
        let now_ms = filters
            .get("nowMs")
            .and_then(Value::as_i64)
            .unwrap_or(default_now_ms);
        let source_ms = filters
            .get("sourceMs")
            .and_then(Value::as_i64)
            .unwrap_or(now_ms)
            .min(now_ms);
        Ok(Self {
            deal_uuid,
            invoice_id,
            mapping_version,
            assignment_epoch,
            currency,
            cursor: filters
                .get("cursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            previous_cursor: filters
                .get("previousCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            expected_snapshot: filters
                .get("snapshot")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            expected_settlement_version: filters
                .get("settlementVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            limit,
            external_system,
            now_ms,
            source_ms,
        })
    }
}

struct LoadedInvoiceRow {
    row: InvoiceRowV2,
    batch_count: u64,
}

async fn require_deal_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    deal_uuid: &str,
    now_ms: i64,
    external_system: &str,
) -> Result<(), ProblemDetails> {
    let rows = sqlx::query(REQUIRE_DEAL_SQL)
        .bind(ctx.org_id.as_str())
        .bind(deal_uuid)
        .bind(now_ms)
        .bind(external_system)
        .fetch_all(&mut *conn)
        .await
        .map_err(pg_err)?;
    if rows.len() != 1 {
        return Err(hidden());
    }
    Ok(())
}

fn snapshot_digest_v2(
    ctx: &TenantCtx,
    params: &DealReadParams<'_>,
    settlement_version: &str,
    rows: &[LoadedInvoiceRow],
) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:settlement:snapshot:v2:");
    for part in [
        ctx.org_id.as_str(),
        params.deal_uuid.as_str(),
        ctx.active_role_id.as_str(),
        ctx.visible_direction_ids.as_str(),
        params.external_system.as_str(),
        settlement_version,
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(ctx.policy_epoch.to_be_bytes());
    h.update(params.mapping_version.to_be_bytes());
    h.update(params.assignment_epoch.to_be_bytes());
    h.update((rows.len() as u64).to_be_bytes());
    for entry in rows {
        let r = &entry.row;
        for part in [
            r.invoice_id.as_str(),
            r.document_revision.as_str(),
            r.currency.as_str(),
            &format!("{:?}", r.document_status),
            &format!("{:?}", r.settlement_state),
            &r.total_gross.minor.to_string(),
            &r.paid.minor.to_string(),
            &r.due.minor.to_string(),
            if r.open_item_present { "1" } else { "0" },
            r.discrepancy_code.as_deref().unwrap_or(""),
        ] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
    }
    let hex = format!("{:x}", h.finalize());
    format!(
        "v2:{}:{settlement_version}:{}",
        ctx.policy_epoch,
        &hex[..24]
    )
}

async fn load_deal_rows(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    params: &DealReadParams<'_>,
) -> Result<(Vec<LoadedInvoiceRow>, String, String), ProblemDetails> {
    let raw_rows = sqlx::query(DEAL_SETTLEMENT_ROWS_SQL)
        .bind(ctx.org_id.as_str())
        .bind(&params.deal_uuid)
        .bind(params.now_ms)
        .bind(&ctx.visible_direction_ids)
        .bind(&params.external_system)
        .fetch_all(&mut *conn)
        .await
        .map_err(pg_err)?;

    let deal_uuid_parsed = uuid_v7(&params.deal_uuid).map_err(|_| hidden())?;
    let mut loaded = Vec::with_capacity(raw_rows.len());
    let mut total_batches: u64 = 0;

    for row in &raw_rows {
        let id_str: String = row.try_get("id").map_err(unavailable)?;
        let invoice_id = DocumentId::parse(&id_str).map_err(unavailable)?;
        let number: String = row.try_get("number").map_err(unavailable)?;
        let date: String = row.try_get("economic_date").map_err(unavailable)?;
        let doc_status = DocumentStatusV2::parse_header_status(
            &row.try_get::<String, _>("doc_status")
                .map_err(unavailable)?,
        )?;
        let currency = CurrencyCode::parse(
            &row.try_get::<String, _>("doc_currency")
                .map_err(unavailable)?,
        )
        .map_err(|_| unavailable("invalid document currency"))?;
        let gross_minor: i64 = row.try_get("gross_minor").map_err(unavailable)?;
        let doc_revision: String = row.try_get("doc_revision").map_err(unavailable)?;
        let open_item_count: i64 = row.try_get("open_item_count").map_err(unavailable)?;
        let mismatched_ccy: i64 = row
            .try_get("mismatched_currency_items")
            .map_err(unavailable)?;
        let movement_count: i64 = row.try_get("movement_count").map_err(unavailable)?;
        let batch_count: i64 = row.try_get("batch_count").map_err(unavailable)?;
        let invalid_movements: i64 = row.try_get("invalid_movement_count").map_err(unavailable)?;
        let paid_text: String = row.try_get("confirmed_paid_text").map_err(unavailable)?;
        let open_settled_text: String =
            row.try_get("open_item_settled_text").map_err(unavailable)?;
        let has_pdf: bool = row.try_get("has_pdf").map_err(unavailable)?;

        let batch_u64 = u64::try_from(batch_count.max(0)).unwrap_or(0);
        total_batches = total_batches.saturating_add(batch_u64);
        let open_item_present = open_item_count > 0;
        let history_available = movement_count > 0;

        let parsed_paid = paid_text.parse::<i64>().ok();
        let parsed_open_settled = open_settled_text.parse::<i64>().ok();
        let mut broken_movement = if invalid_movements > 0 {
            Some("invalid_movement_or_reversal_link")
        } else if doc_status != DocumentStatusV2::Posted && (open_item_present || history_available)
        {
            Some("non_posted_has_open_item")
        } else {
            None
        };
        let paid_minor = match (parsed_paid, parsed_open_settled) {
            (Some(p), Some(o)) => {
                if open_item_present && mismatched_ccy == 0 && invalid_movements == 0 && p != o {
                    broken_movement = Some("open_item_balance_mismatch");
                }
                p
            }
            _ => {
                broken_movement = Some("arithmetic_overflow");
                0
            }
        };

        let (state, due_opt, discrepancy) = derive_settlement_state(
            open_item_present,
            mismatched_ccy > 0,
            broken_movement,
            gross_minor,
            paid_minor,
        );
        let due_minor = due_opt.unwrap_or(0);
        let mut allowed_actions = vec!["view".to_owned(), "open".to_owned()];
        if has_pdf {
            allowed_actions.push("pdf".to_owned());
        }
        if history_available {
            allowed_actions.push("history".to_owned());
        }

        loaded.push(LoadedInvoiceRow {
            row: InvoiceRowV2 {
                row_key: row_key_v2(&ctx.org_id, &deal_uuid_parsed, &invoice_id, currency),
                invoice_id,
                number,
                date,
                currency,
                document_status: doc_status,
                settlement_state: state,
                document_revision: doc_revision,
                settlement_version: String::new(),
                snapshot: String::new(),
                total_gross: WireMoney::new(gross_minor, currency),
                paid: WireMoney::new(paid_minor, currency),
                due: WireMoney::new(due_minor, currency),
                open_item_present,
                history_available,
                discrepancy_code: discrepancy.map(str::to_owned),
                allowed_actions,
            },
            batch_count: batch_u64,
        });
    }

    let settlement_version = format!("r{total_batches}");
    let snapshot = snapshot_digest_v2(ctx, params, &settlement_version, &loaded);
    for entry in &mut loaded {
        entry.row.settlement_version.clone_from(&settlement_version);
        entry.row.snapshot.clone_from(&snapshot);
        let _ = entry.batch_count;
    }
    Ok((loaded, settlement_version, snapshot))
}

/// Reads a single-snapshot deal settlement snapshot (`C56a`) inside an open PG transaction.
pub async fn read_deal_snapshot_v2(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    params: &DealReadParams<'_>,
) -> Result<SettlementSnapshotV2, ProblemDetails> {
    require_deal_pg(
        conn,
        ctx,
        &params.deal_uuid,
        params.now_ms,
        &params.external_system,
    )
    .await?;
    let (all_loaded, settlement_version, snapshot) = load_deal_rows(conn, ctx, params).await?;
    if let Some(exp_ver) = params.expected_settlement_version
        && exp_ver != settlement_version
    {
        return Err(snapshot_stale(
            "deal settlementVersion changed; reload snapshot from page 1",
        ));
    }
    if let Some(exp_snap) = params.expected_snapshot
        && exp_snap != snapshot
    {
        return Err(snapshot_stale(
            "deal snapshot changed; reload snapshot from page 1",
        ));
    }

    let currency_str = params.currency.as_ref().map(CurrencyCode::as_str);
    let scope = CursorScopeV2 {
        org_id: ctx.org_id.as_str(),
        deal_uuid: &params.deal_uuid,
        invoice_id: None,
        currency: currency_str,
        role: &ctx.active_role_id,
        direction_scope: &ctx.visible_direction_ids,
        external_system: &params.external_system,
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        settlement_version: &settlement_version,
        snapshot: &snapshot,
        limit: params.limit,
    };

    let after_key = params
        .cursor
        .map(|tok| decode_cursor_v2(tok, params.previous_cursor, &scope))
        .transpose()?;

    let filtered: Vec<InvoiceRowV2> = all_loaded
        .into_iter()
        .map(|e| e.row)
        .filter(|r| params.currency.is_none_or(|c| r.currency == c))
        .collect();

    let after_slice: Vec<InvoiceRowV2> = match after_key.as_deref() {
        Some(key) => filtered
            .iter()
            .filter(|r| r.invoice_id.as_str() > key)
            .cloned()
            .collect(),
        None => filtered.clone(),
    };

    let limit_usize = usize::try_from(params.limit).unwrap_or(50);
    let has_more = after_slice.len() > limit_usize;
    let items: Vec<InvoiceRowV2> = after_slice.into_iter().take(limit_usize).collect();
    let next_cursor = if has_more {
        items
            .last()
            .map(|r| encode_cursor_v2(&scope, r.invoice_id.as_str()))
    } else {
        None
    };

    let has_discrepancy = filtered.iter().any(|r| {
        r.settlement_state == SettlementStateV2::ReconciliationRequired
            || (r.document_status == DocumentStatusV2::Posted
                && (r.settlement_state == SettlementStateV2::NoOpenItem || !r.open_item_present))
            || (r.document_status != DocumentStatusV2::Posted
                && (r.open_item_present || r.history_available))
    });
    let complete = after_key.is_none() && !has_more && !has_discrepancy;
    let totals_by_currency = if complete {
        compute_totals_by_currency(&filtered)
    } else {
        None
    };
    let staleness_seconds =
        u64::try_from(params.now_ms.saturating_sub(params.source_ms) / 1000).unwrap_or(0);

    Ok(SettlementSnapshotV2 {
        kind: KIND_SNAPSHOT_V2.to_owned(),
        schema_version: SETTLEMENT_SCHEMA_VERSION_V2.to_owned(),
        contract_version: SETTLEMENT_CONTRACT_VERSION_V2.to_owned(),
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        deal_uuid: uuid_v7(&params.deal_uuid).map_err(|_| hidden())?,
        snapshot,
        settlement_version,
        source_time_utc: format_utc_rfc3339(params.source_ms),
        staleness_seconds,
        complete,
        totals_by_currency,
        items,
        next_cursor,
    })
}

/// Reads ordered movement history with reversal back-links (`C56b`) inside an open PG transaction.
pub async fn read_invoice_history_v2(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    params: &DealReadParams<'_>,
) -> Result<SettlementHistoryV2, ProblemDetails> {
    let invoice_id = params.invoice_id.clone().ok_or_else(hidden)?;
    require_deal_pg(
        conn,
        ctx,
        &params.deal_uuid,
        params.now_ms,
        &params.external_system,
    )
    .await?;
    let (all_loaded, settlement_version, snapshot) = load_deal_rows(conn, ctx, params).await?;
    let Some(target) = all_loaded
        .into_iter()
        .map(|e| e.row)
        .find(|r| r.invoice_id == invoice_id)
    else {
        return Err(hidden());
    };
    if let Some(req_ccy) = params.currency
        && req_ccy != target.currency
    {
        return Err(currency_mismatch(
            "Requested currency does not match invoice settlement currency.",
        ));
    }
    if let Some(exp_ver) = params.expected_settlement_version
        && exp_ver != settlement_version
    {
        return Err(snapshot_stale(
            "deal settlementVersion changed; reload history from page 1",
        ));
    }
    if let Some(exp_snap) = params.expected_snapshot
        && exp_snap != snapshot
    {
        return Err(snapshot_stale(
            "deal snapshot changed; reload history from page 1",
        ));
    }

    let ccy_str = target.currency.as_str();
    let scope = CursorScopeV2 {
        org_id: ctx.org_id.as_str(),
        deal_uuid: &params.deal_uuid,
        invoice_id: Some(invoice_id.as_str()),
        currency: Some(ccy_str),
        role: &ctx.active_role_id,
        direction_scope: &ctx.visible_direction_ids,
        external_system: &params.external_system,
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        settlement_version: &settlement_version,
        snapshot: &snapshot,
        limit: params.limit,
    };
    let after_key = params
        .cursor
        .map(|tok| decode_cursor_v2(tok, params.previous_cursor, &scope))
        .transpose()?;

    let raw_moves = sqlx::query(INVOICE_MOVEMENTS_SQL)
        .bind(ctx.org_id.as_str())
        .bind(invoice_id.as_str())
        .fetch_all(&mut *conn)
        .await
        .map_err(pg_err)?;

    let mut seen_ids = BTreeSet::new();
    let mut all_movements = Vec::with_capacity(raw_moves.len());
    let mut incomplete_explanation = false;
    let mut sum_paid: i64 = 0;

    for row in &raw_moves {
        let move_id_str: String = row.try_get("movement_id").map_err(unavailable)?;
        if !seen_ids.insert(move_id_str.clone()) {
            incomplete_explanation = true;
            continue;
        }
        let movement_id = PrefixedUlid::parse(&move_id_str).map_err(unavailable)?;
        let batch_id_str: String = row.try_get("batch_id").map_err(unavailable)?;
        let batch_id = PrefixedUlid::parse(&batch_id_str).map_err(unavailable)?;
        let created_ms: i64 = row.try_get("batch_created_at_ms").map_err(unavailable)?;
        let kind = MovementKindV2::parse(
            &row.try_get::<String, _>("batch_kind")
                .map_err(unavailable)?,
        )?;
        let book_code: String = row.try_get("book_code").map_err(unavailable)?;
        let basis_ref: String = row.try_get("basis_ref").map_err(unavailable)?;
        if basis_ref.trim().is_empty() {
            incomplete_explanation = true;
        }
        let reversal_raw: Option<String> =
            row.try_get("reversal_of_batch_id").map_err(unavailable)?;
        let delta: i64 = row.try_get("delta_amount_minor").map_err(unavailable)?;
        let item_ccy = CurrencyCode::parse(
            &row.try_get::<String, _>("item_currency")
                .map_err(unavailable)?,
        )
        .map_err(|_| unavailable("invalid item currency"))?;
        let orig_batch_id: Option<String> = row.try_get("orig_batch_id").map_err(unavailable)?;
        let orig_batch_kind: Option<String> =
            row.try_get("orig_batch_kind").map_err(unavailable)?;
        let orig_book_code: Option<String> = row.try_get("orig_book_code").map_err(unavailable)?;
        let orig_leg_matched: bool = row.try_get("orig_leg_matched").map_err(unavailable)?;

        if item_ccy != target.currency {
            return Err(currency_mismatch(
                "Settlement movement currency differs from invoice currency.",
            ));
        }
        let Some(abs_amount) = delta.checked_abs() else {
            return Err(invalid("movement amount overflow"));
        };
        let Some(neg_delta) = delta.checked_neg() else {
            return Err(invalid("movement sign overflow"));
        };
        let reversal_of_batch_id = reversal_raw
            .as_deref()
            .map(|s| PrefixedUlid::parse(s).map_err(unavailable))
            .transpose()?;

        let sign = if kind == MovementKindV2::Unallocation {
            if reversal_of_batch_id.is_none() {
                return Err(invalid(
                    "UNALLOCATION movement is missing mandatory reversalOfBatchId",
                ));
            }
            if delta <= 0
                || orig_batch_id.is_none()
                || orig_batch_kind.as_deref() == Some("UNALLOCATION")
                || orig_book_code.as_deref() != Some(book_code.as_str())
                || !orig_leg_matched
            {
                incomplete_explanation = true;
            }
            "-"
        } else {
            if delta >= 0 {
                incomplete_explanation = true;
            }
            "+"
        };

        sum_paid = match sum_paid.checked_add(neg_delta) {
            Some(v) => v,
            None => {
                incomplete_explanation = true;
                sum_paid
            }
        };

        all_movements.push(SettlementMovementV2 {
            movement_id,
            batch_id,
            date: format_utc_date(created_ms),
            sign: sign.to_owned(),
            amount: WireMoney::new(abs_amount, target.currency),
            kind,
            basis_ref,
            reversal_of_batch_id,
        });
    }

    if sum_paid != target.paid.minor
        || target.settlement_state == SettlementStateV2::ReconciliationRequired
        || !target.open_item_present
    {
        incomplete_explanation = true;
    }

    let after_slice: Vec<SettlementMovementV2> = match after_key.as_deref() {
        Some(key) => {
            let pos = all_movements
                .iter()
                .position(|m| m.movement_id.as_str() == key)
                .ok_or_else(|| {
                    snapshot_stale(
                        "history cursor not found in current snapshot; reload from page 1",
                    )
                })?;
            all_movements.into_iter().skip(pos + 1).collect()
        }
        None => all_movements,
    };

    let limit_usize = usize::try_from(params.limit).unwrap_or(50);
    let has_more = after_slice.len() > limit_usize;
    let movements: Vec<SettlementMovementV2> = after_slice.into_iter().take(limit_usize).collect();
    let next_cursor = if has_more {
        movements
            .last()
            .map(|m| encode_cursor_v2(&scope, m.movement_id.as_str()))
    } else {
        None
    };

    let complete = after_key.is_none() && !has_more && !incomplete_explanation;
    let staleness_seconds =
        u64::try_from(params.now_ms.saturating_sub(params.source_ms) / 1000).unwrap_or(0);

    Ok(SettlementHistoryV2 {
        kind: KIND_HISTORY_V2.to_owned(),
        schema_version: SETTLEMENT_SCHEMA_VERSION_V2.to_owned(),
        contract_version: SETTLEMENT_CONTRACT_VERSION_V2.to_owned(),
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        deal_uuid: uuid_v7(&params.deal_uuid).map_err(|_| hidden())?,
        invoice_id,
        currency: target.currency,
        snapshot,
        settlement_version,
        source_time_utc: format_utc_rfc3339(params.source_ms),
        staleness_seconds,
        complete,
        net_paid: target.paid,
        due: target.due,
        movements,
        next_cursor,
    })
}

/// Parsed filter options for bounded multi-deal settlement batch snapshot v2 (`C59a`).
#[derive(Debug, Clone)]
pub struct DealBatchReadParams<'a> {
    /// Canonical sorted unique list of requested external deal UUIDv7s (`1..=50`).
    pub deal_uuids: Vec<String>,
    /// Confirmed company mapping version.
    pub mapping_version: u64,
    /// Confirmed placement assignment epoch.
    pub assignment_epoch: u64,
    /// Optional currency filter/binding.
    pub currency: Option<CurrencyCode>,
    /// Optional opaque cursor token.
    pub cursor: Option<&'a str>,
    /// Optional previous cursor token for repeated-cursor detection (`409`).
    pub previous_cursor: Option<&'a str>,
    /// Optional expected batch snapshot token (`409` on mismatch).
    pub expected_snapshot: Option<&'a str>,
    /// Page size (`1..=50`).
    pub limit: u32,
    /// Trusted external system namespace.
    pub external_system: String,
    /// Server evaluation timestamp (Unix ms).
    pub now_ms: i64,
    /// Source snapshot timestamp (Unix ms, `<= now_ms`).
    pub source_ms: i64,
}

impl<'a> DealBatchReadParams<'a> {
    /// Parses bounded batch parameters from `QueryRequest.filters`.
    pub fn from_filters(filters: &'a Value, default_now_ms: i64) -> Result<Self, ProblemDetails> {
        let raw_list = filters
            .get("dealUuids")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("dealUuids must be a non-empty array of UUIDv7 strings"))?;
        if raw_list.is_empty() || raw_list.len() > MAX_BATCH_DEAL_LIMIT as usize {
            return Err(invalid("dealUuids length must be between 1 and 50"));
        }
        let mut unique = BTreeSet::new();
        for item in raw_list {
            let s = item
                .as_str()
                .ok_or_else(|| invalid("each dealUuid must be a UUIDv7 string"))?;
            let parsed = uuid_v7(s).map_err(|_| invalid("each dealUuid must be a valid UUIDv7"))?;
            unique.insert(parsed.to_string());
        }
        let mapping_version = filters
            .get("mappingVersion")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .ok_or_else(|| invalid("missing mappingVersion"))?;
        let assignment_epoch = filters
            .get("assignmentEpoch")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .ok_or_else(|| invalid("missing assignmentEpoch"))?;
        let currency = filters
            .get("currency")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| CurrencyCode::parse(s).map_err(|_| invalid("invalid currency")))
            .transpose()?;
        let limit = match filters.get("limit") {
            None | Some(Value::Null) => MAX_BATCH_DEAL_LIMIT,
            Some(v) => v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (1..=MAX_BATCH_DEAL_LIMIT).contains(n))
                .ok_or_else(|| invalid("limit must be between 1 and 50"))?,
        };
        let external_system = filters
            .get("externalSystem")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map_or_else(default_external_system, str::to_owned);
        let now_ms = filters
            .get("nowMs")
            .and_then(Value::as_i64)
            .unwrap_or(default_now_ms);
        let source_ms = filters
            .get("sourceMs")
            .and_then(Value::as_i64)
            .unwrap_or(now_ms)
            .min(now_ms);
        Ok(Self {
            deal_uuids: unique.into_iter().collect(),
            mapping_version,
            assignment_epoch,
            currency,
            cursor: filters
                .get("cursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            previous_cursor: filters
                .get("previousCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            expected_snapshot: filters
                .get("snapshot")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            limit,
            external_system,
            now_ms,
            source_ms,
        })
    }
}

async fn has_hidden_direction_docs_pg(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    deal_uuid: &str,
    now_ms: i64,
    external_system: &str,
) -> Result<bool, ProblemDetails> {
    if ctx.visible_direction_ids == "*" {
        return Ok(false);
    }
    let count: i64 = sqlx::query_scalar(COUNT_HIDDEN_DIRECTION_DOCS_SQL)
        .bind(ctx.org_id.as_str())
        .bind(deal_uuid)
        .bind(now_ms)
        .bind(&ctx.visible_direction_ids)
        .bind(external_system)
        .fetch_one(&mut *conn)
        .await
        .map_err(pg_err)?;
    Ok(count > 0)
}

fn batch_set_digest_v2(deal_uuids: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:settlement:batch_set:v2:");
    h.update((deal_uuids.len() as u64).to_be_bytes());
    for id in deal_uuids {
        h.update((id.len() as u64).to_be_bytes());
        h.update(id.as_bytes());
    }
    format!("batch:{}", &format!("{:x}", h.finalize())[..24])
}

fn batch_snapshot_digest_v2(
    ctx: &TenantCtx,
    params: &DealBatchReadParams<'_>,
    entries: &[(SettlementSnapshotV2, bool)],
) -> String {
    let mut h = Sha256::new();
    h.update(b"aifina:settlement:batch_snapshot:v2:");
    for part in [
        ctx.org_id.as_str(),
        ctx.active_role_id.as_str(),
        ctx.visible_direction_ids.as_str(),
        params.external_system.as_str(),
        params.currency.as_ref().map_or("", CurrencyCode::as_str),
    ] {
        h.update((part.len() as u64).to_be_bytes());
        h.update(part.as_bytes());
    }
    h.update(ctx.policy_epoch.to_be_bytes());
    h.update(params.mapping_version.to_be_bytes());
    h.update(params.assignment_epoch.to_be_bytes());
    h.update((params.deal_uuids.len() as u64).to_be_bytes());
    for id in &params.deal_uuids {
        h.update((id.len() as u64).to_be_bytes());
        h.update(id.as_bytes());
    }
    h.update((entries.len() as u64).to_be_bytes());
    for (snap, has_hidden_dir) in entries {
        let d = snap.deal_uuid.to_string();
        for part in [
            d.as_str(),
            snap.settlement_version.as_str(),
            snap.snapshot.as_str(),
            if snap.complete { "1" } else { "0" },
            if *has_hidden_dir { "1" } else { "0" },
        ] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
    }
    format!(
        "b2:{}:{}",
        ctx.policy_epoch,
        &format!("{:x}", h.finalize())[..24]
    )
}

/// Reads a bounded batch of deal settlement snapshots (`C59a`) inside a single PG transaction.
///
/// Reuses `require_deal_pg`, `read_deal_snapshot_v2`, `compute_totals_by_currency`, and
/// `CursorScopeV2` so accessible deals match single-deal reads 1:1 on the same version while
/// foreign-org or inaccessible targets are omitted silently and force `complete = false`,
/// `totals_by_currency = None`.
pub async fn read_deal_batch_snapshot_v2(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    params: &DealBatchReadParams<'_>,
) -> Result<SettlementBatchSnapshotV2, ProblemDetails> {
    if params.deal_uuids.is_empty() || params.deal_uuids.len() > MAX_BATCH_DEAL_LIMIT as usize {
        return Err(invalid("dealUuids length must be between 1 and 50"));
    }

    let mut accessible: Vec<(SettlementSnapshotV2, bool)> = Vec::new();
    let mut all_accessible = true;
    let mut any_hidden_direction = false;

    for deal_uuid in &params.deal_uuids {
        match require_deal_pg(conn, ctx, deal_uuid, params.now_ms, &params.external_system).await {
            Ok(()) => {}
            Err(prob) if prob.status == 404 => {
                all_accessible = false;
                continue;
            }
            Err(prob) => return Err(prob),
        }
        let has_hidden_dir = has_hidden_direction_docs_pg(
            conn,
            ctx,
            deal_uuid,
            params.now_ms,
            &params.external_system,
        )
        .await?;
        if has_hidden_dir {
            any_hidden_direction = true;
        }
        let single_params = DealReadParams {
            deal_uuid: deal_uuid.clone(),
            invoice_id: None,
            mapping_version: params.mapping_version,
            assignment_epoch: params.assignment_epoch,
            currency: params.currency,
            cursor: None,
            previous_cursor: None,
            expected_snapshot: None,
            expected_settlement_version: None,
            limit: MAX_SNAPSHOT_V2_PAGE_LIMIT,
            external_system: params.external_system.clone(),
            now_ms: params.now_ms,
            source_ms: params.source_ms,
        };
        let snap = read_deal_snapshot_v2(conn, ctx, &single_params).await?;
        accessible.push((snap, has_hidden_dir));
    }

    let snapshot = batch_snapshot_digest_v2(ctx, params, &accessible);
    if let Some(exp_snap) = params.expected_snapshot
        && exp_snap != snapshot
    {
        return Err(snapshot_stale(
            "batch snapshot changed; reload batch from page 1",
        ));
    }

    let set_key = batch_set_digest_v2(&params.deal_uuids);
    let currency_str = params.currency.as_ref().map(CurrencyCode::as_str);
    let scope = CursorScopeV2 {
        org_id: ctx.org_id.as_str(),
        deal_uuid: &set_key,
        invoice_id: None,
        currency: currency_str,
        role: &ctx.active_role_id,
        direction_scope: &ctx.visible_direction_ids,
        external_system: &params.external_system,
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        settlement_version: "batch",
        snapshot: &snapshot,
        limit: params.limit,
    };
    let after_key = params
        .cursor
        .map(|tok| decode_cursor_v2(tok, params.previous_cursor, &scope))
        .transpose()?;

    let all_rows_complete = accessible
        .iter()
        .all(|(s, hidden_dir)| s.complete && !*hidden_dir);
    let all_rows: Vec<InvoiceRowV2> =
        if all_accessible && !any_hidden_direction && all_rows_complete {
            accessible
                .iter()
                .flat_map(|(s, _)| s.items.iter().cloned())
                .collect()
        } else {
            Vec::new()
        };

    let after_slice: Vec<SettlementSnapshotV2> = match after_key.as_deref() {
        Some(key) => accessible
            .into_iter()
            .map(|(s, _)| s)
            .filter(|s| s.deal_uuid.to_string().as_str() > key)
            .collect(),
        None => accessible.into_iter().map(|(s, _)| s).collect(),
    };

    let limit_usize = usize::try_from(params.limit).unwrap_or(50);
    let has_more = after_slice.len() > limit_usize;
    let snapshots: Vec<SettlementSnapshotV2> = after_slice.into_iter().take(limit_usize).collect();
    let returned_count = u64::try_from(snapshots.len()).unwrap_or(0);
    let next_cursor = if has_more {
        snapshots
            .last()
            .map(|s| encode_cursor_v2(&scope, &s.deal_uuid.to_string()))
    } else {
        None
    };

    let complete = after_key.is_none()
        && !has_more
        && all_accessible
        && !any_hidden_direction
        && all_rows_complete;
    let totals_by_currency = if complete {
        compute_totals_by_currency(&all_rows)
    } else {
        None
    };
    let staleness_seconds =
        u64::try_from(params.now_ms.saturating_sub(params.source_ms) / 1000).unwrap_or(0);

    Ok(SettlementBatchSnapshotV2 {
        kind: KIND_BATCH_SNAPSHOT_V2.to_owned(),
        schema_version: SETTLEMENT_SCHEMA_VERSION_V2.to_owned(),
        contract_version: SETTLEMENT_CONTRACT_VERSION_V2.to_owned(),
        org_id: ctx.org_id.clone(),
        role: ctx.active_role_id.clone(),
        policy_epoch: ctx.policy_epoch,
        mapping_version: params.mapping_version,
        assignment_epoch: params.assignment_epoch,
        snapshot,
        source_time_utc: format_utc_rfc3339(params.source_ms),
        staleness_seconds,
        requested_count: u64::try_from(params.deal_uuids.len()).unwrap_or(0),
        returned_count,
        complete,
        totals_by_currency,
        snapshots,
        next_cursor,
    })
}

/// Dispatches `SETTLEMENT_SNAPSHOT_V2_VIEW`, `SETTLEMENT_HISTORY_V2_VIEW`, or
/// `SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW` on an open PG transaction.
pub async fn execute_v2_query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    view_key: &str,
    filters: &Value,
    default_now_ms: i64,
) -> Result<QueryPage, ProblemDetails> {
    if view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_BATCH_SNAPSHOT_V2_VIEW {
        let params = DealBatchReadParams::from_filters(filters, default_now_ms)?;
        let batch = read_deal_batch_snapshot_v2(conn, ctx, &params).await?;
        let next_cursor = batch.next_cursor.clone();
        return Ok(QueryPage {
            data: serde_json::to_value(batch).map_err(unavailable)?,
            next_cursor,
        });
    }
    let params = DealReadParams::from_filters(filters, default_now_ms)?;
    if view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_SNAPSHOT_V2_VIEW {
        let snap = read_deal_snapshot_v2(conn, ctx, &params).await?;
        let next_cursor = snap.next_cursor.clone();
        Ok(QueryPage {
            data: serde_json::to_value(snap).map_err(unavailable)?,
            next_cursor,
        })
    } else if view_key == aifina_bridges::sibling::settlement_v2::SETTLEMENT_HISTORY_V2_VIEW {
        let hist = read_invoice_history_v2(conn, ctx, &params).await?;
        let next_cursor = hist.next_cursor.clone();
        Ok(QueryPage {
            data: serde_json::to_value(hist).map_err(unavailable)?,
            next_cursor,
        })
    } else {
        Err(hidden())
    }
}
