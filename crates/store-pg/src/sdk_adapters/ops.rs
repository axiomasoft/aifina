//! `sqlx::PgConnection` helpers for PG19 `FORCE RLS` `sdk_*` tables, shared between standalone
//! port calls and atomic `DomainTxManagerPort::commit_atomic` transactions.

use std::collections::BTreeMap;

use aifina_sdk_domain::ids::{CatalogEntryId, JournalEntryId};
use aifina_sdk_domain::{
    AccumulationBalanceQuery, AccumulationBalanceRow, AccumulationBalanceTurnoverRow,
    AccumulationTurnoverQuery, AccumulationTurnoverRow, CalculationRegisterRecord, CatalogEntry,
    DocumentDerivationLink, DocumentDraft, DocumentLinkRecord, DocumentQuery, DocumentRecord,
    DocumentStatusTransition, InfoRegisterEntry, InfoRegisterQuery, JournalPostReceipt,
    JournalPostRequest, SettingRecord, TrialBalanceRow,
};
use aifina_sdk_metadata::BalanceGuardMode;
use aifina_sdk_workflow::{
    AccumulationDelta, DocumentStatus, InfoRegisterWrite, LedgerLeg, PostingSide, RegisterSign,
};
use aifina_store_sqlite::sdk_adapters::doc_cas;
use erp_sdk_core::{
    ActorKind, BusinessDate, CurrencyCode, DocumentId, EventEnvelope, Money, PageInfo,
    PageResponse, PartyId, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx,
};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction};

pub(crate) fn db_err(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.pg_error", msg.into()).with_status(500)
}

pub(crate) fn bad_req(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", msg.into()).with_status(422)
}

pub(crate) fn conflict(code: &str, msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into()).with_status(409)
}

/// Begins a PG19 transaction and applies the mandatory 8-GUC tenant prologue (`set_config(..., true)`).
pub(crate) async fn begin_tenant_tx<'a>(
    pool: &'a PgPool,
    ctx: &TenantCtx,
) -> Result<Transaction<'a, Postgres>, ProblemDetails> {
    let mut tx = pool.begin().await.map_err(|e| db_err(e.to_string()))?;
    let actor_kind = match ctx.actor_kind {
        ActorKind::Human => "human",
        ActorKind::Ai => "ai",
        ActorKind::Service => "service",
    };
    sqlx::query(
        "SELECT
            set_config('app.tenant_id', $1, true),
            set_config('app.org_id', $2, true),
            set_config('app.actor_id', $3, true),
            set_config('app.actor_kind', $4, true),
            set_config('app.active_role_id', $5, true),
            set_config('app.policy_epoch', $6, true),
            set_config('app.staff_epoch', $7, true),
            set_config('app.read_sensitive', $8, true)",
    )
    .bind(ctx.tenant_id.as_str())
    .bind(ctx.org_id.as_str())
    .bind(ctx.actor_id.as_str())
    .bind(actor_kind)
    .bind(&ctx.active_role_id)
    .bind(ctx.policy_epoch.to_string())
    .bind(ctx.staff_epoch.to_string())
    .bind(if ctx.read_sensitive { "true" } else { "false" })
    .execute(&mut *tx)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(tx)
}

pub(crate) fn parse_date(s: &str) -> Result<BusinessDate, ProblemDetails> {
    BusinessDate::parse(s).map_err(|e| db_err(format!("invalid stored date `{s}`: {e}")))
}

pub(crate) fn parse_ccy(s: &str) -> Result<CurrencyCode, ProblemDetails> {
    CurrencyCode::parse(s).map_err(|e| db_err(format!("invalid stored currency `{s}`: {e}")))
}

pub(crate) fn parse_doc_id(s: &str) -> Result<DocumentId, ProblemDetails> {
    s.parse::<DocumentId>()
        .map_err(|e| db_err(format!("invalid stored document_id `{s}`: {e}")))
}

pub(crate) fn parse_party_id(s: &str) -> Result<PartyId, ProblemDetails> {
    s.parse::<PartyId>()
        .map_err(|e| db_err(format!("invalid stored party_id `{s}`: {e}")))
}

pub(crate) fn parse_catalog_id(s: &str) -> Result<CatalogEntryId, ProblemDetails> {
    s.parse::<CatalogEntryId>()
        .map_err(|e| db_err(format!("invalid stored catalog_id `{s}`: {e}")))
}

pub(crate) fn parse_jrn_id(s: &str) -> Result<JournalEntryId, ProblemDetails> {
    s.parse::<JournalEntryId>()
        .map_err(|e| db_err(format!("invalid stored journal_entry_id `{s}`: {e}")))
}

pub(crate) fn status_to_str(status: DocumentStatus) -> &'static str {
    match status {
        DocumentStatus::Draft => "draft",
        DocumentStatus::InApproval => "in_approval",
        DocumentStatus::Approved => "approved",
        DocumentStatus::Posted => "posted",
        DocumentStatus::Validated => "validated",
        DocumentStatus::Reversed => "reversed",
        DocumentStatus::Archived => "archived",
    }
}

pub(crate) fn str_to_status(s: &str) -> Result<DocumentStatus, ProblemDetails> {
    match s {
        "draft" => Ok(DocumentStatus::Draft),
        "in_approval" => Ok(DocumentStatus::InApproval),
        "approved" => Ok(DocumentStatus::Approved),
        "posted" => Ok(DocumentStatus::Posted),
        "validated" => Ok(DocumentStatus::Validated),
        "reversed" => Ok(DocumentStatus::Reversed),
        "archived" => Ok(DocumentStatus::Archived),
        other => Err(db_err(format!("unknown stored document status `{other}`"))),
    }
}

pub(crate) fn dim_key(dims: &BTreeMap<String, String>) -> String {
    serde_json::to_string(dims).unwrap_or_else(|_| "{}".to_owned())
}

pub(crate) fn matches_filter(
    dims: &BTreeMap<String, String>,
    filter: &BTreeMap<String, String>,
) -> bool {
    filter.iter().all(|(k, v)| dims.get(k) == Some(v))
}

pub(crate) fn checked_money_add(a: Money, b: Money) -> Result<Money, ProblemDetails> {
    if a.currency != b.currency {
        return Err(bad_req("currency mismatch"));
    }
    let sum = a
        .minor
        .checked_add(b.minor)
        .ok_or_else(|| bad_req("money overflow"))?;
    Money::new(sum, a.currency).map_err(|e| bad_req(e.to_string()))
}

pub(crate) fn checked_money_neg(a: Money) -> Result<Money, ProblemDetails> {
    let neg = a
        .minor
        .checked_neg()
        .ok_or_else(|| bad_req("money negation overflow"))?;
    Money::new(neg, a.currency).map_err(|e| bad_req(e.to_string()))
}

pub(crate) fn checked_qty_add(a: QtyMicro, b: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw()
        .checked_add(b.raw())
        .map(QtyMicro)
        .ok_or_else(|| bad_req("quantity overflow"))
}

pub(crate) fn checked_qty_neg(a: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw()
        .checked_neg()
        .map(QtyMicro)
        .ok_or_else(|| bad_req("quantity negation overflow"))
}

pub(crate) fn paginate<T>(mut items: Vec<T>, limit: u32) -> PageResponse<T> {
    let cap = usize::try_from(limit.max(1)).unwrap_or(50);
    let has_more = items.len() > cap;
    items.truncate(cap);
    PageResponse {
        items,
        page: PageInfo {
            next_cursor: None,
            prev_cursor: None,
            has_more,
            total_estimate: None,
        },
    }
}

pub(crate) async fn catalog_get(
    conn: &mut PgConnection,
    org_id: &str,
    catalog_key: &str,
    entry_id: &str,
) -> Result<Option<CatalogEntry>, ProblemDetails> {
    let row = sqlx::query(
        "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
         FROM sdk_custom_catalogs
         WHERE org_id = $1 AND catalog_key = $2 AND entry_id = $3",
    )
    .bind(org_id)
    .bind(catalog_key)
    .bind(entry_id)
    .fetch_optional(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    row.map(|r| decode_catalog_row(catalog_key, &r)).transpose()
}

pub(crate) fn decode_catalog_row(
    catalog_key: &str,
    r: &sqlx::postgres::PgRow,
) -> Result<CatalogEntry, ProblemDetails> {
    let eid: String = r.try_get("entry_id").map_err(|e| db_err(e.to_string()))?;
    let code: String = r.try_get("code").map_err(|e| db_err(e.to_string()))?;
    let title: String = r.try_get("title").map_err(|e| db_err(e.to_string()))?;
    let pid: Option<String> = r.try_get("parent_id").map_err(|e| db_err(e.to_string()))?;
    let oid: Option<String> = r.try_get("owner_id").map_err(|e| db_err(e.to_string()))?;
    let is_folder: bool = r.try_get("is_folder").map_err(|e| db_err(e.to_string()))?;
    let fj: String = r
        .try_get("fields_json")
        .map_err(|e| db_err(e.to_string()))?;
    let active: bool = r.try_get("active").map_err(|e| db_err(e.to_string()))?;
    Ok(CatalogEntry {
        id: parse_catalog_id(&eid)?,
        catalog_key: catalog_key.to_owned(),
        code,
        title,
        parent_id: pid.as_deref().map(parse_catalog_id).transpose()?,
        owner_id: oid.as_deref().map(parse_catalog_id).transpose()?,
        is_folder,
        fields: serde_json::from_str(&fj).map_err(|e| db_err(e.to_string()))?,
        active,
    })
}

pub(crate) async fn catalog_upsert(
    conn: &mut PgConnection,
    org_id: &str,
    entry: &CatalogEntry,
) -> Result<CatalogEntry, ProblemDetails> {
    let fj = serde_json::to_string(&entry.fields).map_err(|e| db_err(e.to_string()))?;
    sqlx::query(
        "INSERT INTO sdk_custom_catalogs
            (org_id, catalog_key, entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (org_id, catalog_key, entry_id) DO UPDATE SET
            code = EXCLUDED.code,
            title = EXCLUDED.title,
            parent_id = EXCLUDED.parent_id,
            owner_id = EXCLUDED.owner_id,
            is_folder = EXCLUDED.is_folder,
            fields_json = EXCLUDED.fields_json,
            active = EXCLUDED.active",
    )
    .bind(org_id)
    .bind(&entry.catalog_key)
    .bind(entry.id.as_str())
    .bind(&entry.code)
    .bind(&entry.title)
    .bind(entry.parent_id.as_ref().map(|p| p.as_str()))
    .bind(entry.owner_id.as_ref().map(|o| o.as_str()))
    .bind(entry.is_folder)
    .bind(fj)
    .bind(entry.active)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(entry.clone())
}

pub(crate) async fn doc_get(
    conn: &mut PgConnection,
    org_id: &str,
    doc_id: &str,
) -> Result<Option<DocumentRecord>, ProblemDetails> {
    let row = sqlx::query(
        "SELECT document_id, doc_kind, status, economic_date, party_id, currency,
                total_minor, required_capability, version, header_json, lines_json
         FROM sdk_documents WHERE org_id = $1 AND document_id = $2",
    )
    .bind(org_id)
    .bind(doc_id)
    .fetch_optional(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let Some(r) = row else {
        return Ok(None);
    };
    let id: String = r
        .try_get("document_id")
        .map_err(|e| db_err(e.to_string()))?;
    let doc_kind: String = r.try_get("doc_kind").map_err(|e| db_err(e.to_string()))?;
    let status_s: String = r.try_get("status").map_err(|e| db_err(e.to_string()))?;
    let ed_s: String = r
        .try_get("economic_date")
        .map_err(|e| db_err(e.to_string()))?;
    let party_s: Option<String> = r.try_get("party_id").map_err(|e| db_err(e.to_string()))?;
    let ccy_s: String = r.try_get("currency").map_err(|e| db_err(e.to_string()))?;
    let total_minor: i64 = r
        .try_get("total_minor")
        .map_err(|e| db_err(e.to_string()))?;
    let req_cap: Option<String> = r
        .try_get("required_capability")
        .map_err(|e| db_err(e.to_string()))?;
    let version: i64 = r.try_get("version").map_err(|e| db_err(e.to_string()))?;
    let hdr_s: String = r
        .try_get("header_json")
        .map_err(|e| db_err(e.to_string()))?;
    let lines_s: String = r.try_get("lines_json").map_err(|e| db_err(e.to_string()))?;
    let ccy = parse_ccy(&ccy_s)?;
    Ok(Some(DocumentRecord {
        id: parse_doc_id(&id)?,
        doc_kind,
        number: id,
        economic_date: parse_date(&ed_s)?,
        status: str_to_status(&status_s)?,
        party_id: party_s.as_deref().map(parse_party_id).transpose()?,
        currency: ccy,
        total: Money::new(total_minor, ccy).map_err(|e| db_err(e.to_string()))?,
        required_capability: req_cap,
        header: serde_json::from_str(&hdr_s).map_err(|e| db_err(e.to_string()))?,
        lines: serde_json::from_str(&lines_s).map_err(|e| db_err(e.to_string()))?,
        version: u32::try_from(version).map_err(|_| db_err("invalid version"))?,
    }))
}

pub(crate) async fn doc_save_draft(
    conn: &mut PgConnection,
    org_id: &str,
    draft: &DocumentDraft,
) -> Result<DocumentRecord, ProblemDetails> {
    let (doc_id, next_version) = doc_cas::prepare_draft(draft)?;
    let header = serde_json::to_string(&draft.header).map_err(|e| db_err(e.to_string()))?;
    let lines = serde_json::to_string(&draft.lines).map_err(|e| db_err(e.to_string()))?;
    let date = draft.economic_date.to_string();
    let party = draft.party_id.as_ref().map(|p| p.as_str());
    let sql = if draft.expected_version.is_some() {
        "UPDATE sdk_documents SET economic_date = $4, party_id = $5, currency = $6,
            total_minor = $7, required_capability = $8, header_json = $9, lines_json = $10, version = $11
         WHERE org_id = $1 AND document_id = $2 AND doc_kind = $3 AND status = 'draft' AND version = $12"
    } else {
        "INSERT INTO sdk_documents
            (org_id, document_id, doc_kind, status, economic_date, party_id, currency,
             total_minor, required_capability, version, header_json, lines_json)
         VALUES ($1, $2, $3, 'draft', $4, $5, $6, $7, $8, 1, $9, $10)
         ON CONFLICT (org_id, document_id) DO NOTHING"
    };
    let mut query = sqlx::query(sql)
        .bind(org_id)
        .bind(doc_id.as_str())
        .bind(&draft.doc_kind)
        .bind(date)
        .bind(party)
        .bind(draft.currency.as_str())
        .bind(draft.total.minor)
        .bind(&draft.required_capability)
        .bind(header)
        .bind(lines);
    if let Some(expected) = draft.expected_version {
        query = query
            .bind(i64::from(next_version))
            .bind(i64::from(expected));
    }
    let changed = query
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?
        .rows_affected();
    if changed != 1 {
        let Some(expected) = draft.expected_version else {
            return Err(doc_cas::version_conflict("document already exists"));
        };
        let current = doc_get(conn, org_id, doc_id.as_str())
            .await?
            .ok_or_else(doc_cas::document_not_found)?;
        return Err(doc_cas::document_conflict(
            &current,
            format_args!("status Draft, version {expected}, kind {}", draft.doc_kind),
        ));
    }
    Ok(doc_cas::saved_draft(draft, doc_id, next_version))
}

pub(crate) async fn doc_transition_status(
    conn: &mut PgConnection,
    org_id: &str,
    transition: &DocumentStatusTransition,
) -> Result<DocumentRecord, ProblemDetails> {
    let expected_doc_kind = transition.expected_doc_kind.as_deref();
    transition.validate()?;
    let next = doc_cas::next_version(transition.expected_version)?;
    let id = transition.document_id.as_str();
    let changed = if let Some(kind) = expected_doc_kind {
        sqlx::query(
            "UPDATE sdk_documents SET status = $1, version = $2
             WHERE org_id = $3 AND doc_kind = $4 AND document_id = $5 AND status = $6 AND version = $7",
        )
        .bind(status_to_str(transition.next_status))
        .bind(i64::from(next))
        .bind(org_id)
        .bind(kind)
        .bind(id)
        .bind(status_to_str(transition.expected_status))
        .bind(i64::from(transition.expected_version))
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?
        .rows_affected()
    } else {
        sqlx::query(
            "UPDATE sdk_documents SET status = $1, version = $2
             WHERE org_id = $3 AND document_id = $4 AND status = $5 AND version = $6",
        )
        .bind(status_to_str(transition.next_status))
        .bind(i64::from(next))
        .bind(org_id)
        .bind(id)
        .bind(status_to_str(transition.expected_status))
        .bind(i64::from(transition.expected_version))
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?
        .rows_affected()
    };
    let doc = doc_cas::transition_result_for_kind(
        transition,
        expected_doc_kind,
        changed == 1,
        doc_get(&mut *conn, org_id, id).await?,
    )?;
    if doc.status == DocumentStatus::Posted {
        check_period_open(&mut *conn, org_id, &doc_cas::period_key(doc.economic_date)).await?;
    }
    Ok(doc)
}

pub(crate) async fn doc_query(
    conn: &mut PgConnection,
    org_id: &str,
    query: &DocumentQuery,
) -> Result<PageResponse<DocumentRecord>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT document_id FROM sdk_documents
         WHERE org_id = $1 ORDER BY economic_date DESC, document_id ASC",
    )
    .bind(org_id)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut out = Vec::new();
    for r in rows {
        let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        if let Some(doc) = doc_get(&mut *conn, org_id, &id).await? {
            if let Some(k) = query.doc_kind.as_deref()
                && doc.doc_kind != k
            {
                continue;
            }
            if let Some(st) = query.status
                && doc.status != st
            {
                continue;
            }
            if let Some(pid) = query.party_id.as_ref()
                && doc.party_id.as_ref() != Some(pid)
            {
                continue;
            }
            if let Some(f) = query.from_date
                && doc.economic_date < f
            {
                continue;
            }
            if let Some(t) = query.to_date
                && doc.economic_date > t
            {
                continue;
            }
            out.push(doc);
        }
    }
    Ok(paginate(out, query.page.limit))
}

pub(crate) async fn doc_link(
    conn: &mut PgConnection,
    org_id: &str,
    link: &DocumentLinkRecord,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "INSERT INTO sdk_document_links (org_id, source_doc_id, target_module, target_entity_id, relation)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(org_id)
    .bind(link.source_id.as_str())
    .bind(&link.target_entity)
    .bind(link.target_id.as_str())
    .bind(&link.link_name)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) async fn deriv_record(
    conn: &mut PgConnection,
    org_id: &str,
    link: &DocumentDerivationLink,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "INSERT INTO sdk_document_derivations (org_id, parent_doc_id, child_doc_id, relation, target_ref)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(org_id)
    .bind(link.parent_doc_id.as_str())
    .bind(link.child_doc_id.as_str())
    .bind(&link.relation)
    .bind(&link.target_ref)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) fn validate_balanced_legs(legs: &[LedgerLeg]) -> Result<(), ProblemDetails> {
    if legs.is_empty() {
        return Err(bad_req(
            "journal posting requires at least two balanced legs",
        ));
    }
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for leg in legs {
        if leg.amount.minor <= 0 {
            return Err(bad_req("journal leg amount must be strictly positive"));
        }
        let delta = match leg.side {
            PostingSide::Debit => leg.amount.minor,
            PostingSide::Credit => leg
                .amount
                .minor
                .checked_neg()
                .ok_or_else(|| bad_req("money overflow"))?,
        };
        let cur = totals
            .get(leg.amount.currency.as_str())
            .copied()
            .unwrap_or(0);
        let next = cur
            .checked_add(delta)
            .ok_or_else(|| bad_req("journal balance overflow"))?;
        totals.insert(leg.amount.currency.as_str().to_owned(), next);
    }
    for (ccy, net) in totals {
        if net != 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.unbalanced",
                format!("unbalanced journal entry for currency {ccy}: delta = {net}"),
            )
            .with_status(422));
        }
    }
    Ok(())
}

pub(crate) async fn ledger_post(
    conn: &mut PgConnection,
    org_id: &str,
    req: &JournalPostRequest,
    reverses_journal_id: Option<&str>,
) -> Result<JournalPostReceipt, ProblemDetails> {
    if let Some(r) = sqlx::query(
        "SELECT journal_entry_id, economic_date FROM sdk_journal_entries
         WHERE org_id = $1 AND idempotency_key = $2",
    )
    .bind(org_id)
    .bind(&req.idempotency_key)
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?
    {
        let eid: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let edate: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sdk_journal_legs WHERE org_id = $1 AND journal_entry_id = $2",
        )
        .bind(org_id)
        .bind(&eid)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        return Ok(JournalPostReceipt {
            journal_entry_id: parse_jrn_id(&eid)?,
            economic_date: parse_date(&edate)?,
            leg_count: usize::try_from(cnt).unwrap_or(0),
            debit_totals: BTreeMap::new(),
        });
    }

    validate_balanced_legs(&req.legs)?;
    let jrn_id = JournalEntryId::generate();
    sqlx::query(
        "INSERT INTO sdk_journal_entries
            (org_id, journal_entry_id, idempotency_key, source_document_id, economic_date, reverses_journal_id)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(org_id)
    .bind(jrn_id.as_str())
    .bind(&req.idempotency_key)
    .bind(req.source_document_id.as_str())
    .bind(req.economic_date.to_string())
    .bind(reverses_journal_id)
    .execute(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;

    for leg in &req.legs {
        let side_s = match leg.side {
            PostingSide::Debit => "debit",
            PostingSide::Credit => "credit",
        };
        sqlx::query(
            "INSERT INTO sdk_journal_legs
                (org_id, journal_entry_id, line_id, account_code, side, amount_minor, currency,
                 economic_date, memo, dimensions_json)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(org_id)
        .bind(jrn_id.as_str())
        .bind(leg.line_id.as_str())
        .bind(&leg.account_code)
        .bind(side_s)
        .bind(leg.amount.minor)
        .bind(leg.amount.currency.as_str())
        .bind(req.economic_date.to_string())
        .bind(&leg.memo)
        .bind(dim_key(&leg.dimensions))
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?;
    }
    let mut debit_totals: BTreeMap<CurrencyCode, Money> = BTreeMap::new();
    for leg in &req.legs {
        if matches!(leg.side, PostingSide::Debit) {
            let cur = debit_totals
                .get(&leg.amount.currency)
                .copied()
                .unwrap_or_else(|| Money::zero(leg.amount.currency));
            debit_totals.insert(leg.amount.currency, checked_money_add(cur, leg.amount)?);
        }
    }
    Ok(JournalPostReceipt {
        journal_entry_id: jrn_id,
        economic_date: req.economic_date,
        leg_count: req.legs.len(),
        debit_totals,
    })
}

pub(crate) async fn lock_period_exclusive(
    conn: &mut PgConnection,
    org_id: &str,
    period: &str,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('sdk_period:' || $1 || ':' || $2, 0))",
    )
    .bind(org_id)
    .bind(period)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) async fn check_period_open(
    conn: &mut PgConnection,
    org_id: &str,
    period: &str,
) -> Result<(), ProblemDetails> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock_shared(hashtextextended('sdk_period:' || $1 || ':' || $2, 0))",
    )
    .bind(org_id)
    .bind(period)
    .execute(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let closed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sdk_closed_periods
         WHERE org_id = $1 AND period_key = $2 AND status = 'closed')",
    )
    .bind(org_id)
    .bind(period)
    .fetch_one(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    if closed {
        return Err(conflict(
            "aifina.ledger.period_closed",
            format!("period {period} is closed"),
        ));
    }
    Ok(())
}

pub(crate) async fn ledger_reverse(
    conn: &mut PgConnection,
    org_id: &str,
    entry_id: &JournalEntryId,
    reversal_date: BusinessDate,
    idempotency_key: &str,
) -> Result<JournalPostReceipt, ProblemDetails> {
    let (source_doc, reverses): (String, Option<String>) = sqlx::query_as(
        "SELECT source_document_id, reverses_journal_id FROM sdk_journal_entries
         WHERE org_id = $1 AND journal_entry_id = $2 FOR UPDATE",
    )
    .bind(org_id)
    .bind(entry_id.as_str())
    .fetch_optional(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?
    .ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.resource.not_found",
            format!("journal entry `{entry_id}` not found"),
        )
        .with_status(404)
    })?;
    if reverses.is_some() {
        return Err(conflict(
            "aifina.ledger.already_reversed",
            "cannot reverse a reversal entry",
        ));
    }
    let reversed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sdk_journal_entries
         WHERE org_id = $1 AND reverses_journal_id = $2)",
    )
    .bind(org_id)
    .bind(entry_id.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    if reversed {
        return Err(conflict(
            "aifina.ledger.already_reversed",
            "journal entry already reversed",
        ));
    }
    let rows = sqlx::query(
        "SELECT account_code, side, amount_minor, currency, memo, dimensions_json
         FROM sdk_journal_legs WHERE org_id = $1 AND journal_entry_id = $2 ORDER BY seq ASC",
    )
    .bind(org_id)
    .bind(entry_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut legs = Vec::with_capacity(rows.len());
    for r in rows {
        let acct: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let side_s: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let minor: i64 = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let ccy_s: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let memo: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
        let dims_j: String = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
        let side = match side_s.as_str() {
            "debit" => PostingSide::Credit,
            "credit" => PostingSide::Debit,
            other => return Err(db_err(format!("invalid leg side `{other}`"))),
        };
        let amount = Money::new(minor, parse_ccy(&ccy_s)?).map_err(|e| db_err(e.to_string()))?;
        let dimensions: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        legs.push(LedgerLeg {
            line_id: PrefixedUlid::generate("jln").map_err(|e| db_err(e.to_string()))?,
            account_code: acct,
            side,
            amount,
            memo: format!("Reversal: {memo}"),
            dimensions,
        });
    }
    ledger_post(
        conn,
        org_id,
        &JournalPostRequest {
            idempotency_key: idempotency_key.to_owned(),
            source_document_id: parse_doc_id(&source_doc)?,
            economic_date: reversal_date,
            legs,
        },
        Some(entry_id.as_str()),
    )
    .await
}

pub(crate) async fn ledger_account_balance(
    conn: &mut PgConnection,
    org_id: &str,
    account_code: &str,
    currency: CurrencyCode,
    as_of: BusinessDate,
) -> Result<Money, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT side, amount_minor FROM sdk_journal_legs
         WHERE org_id = $1 AND account_code = $2 AND currency = $3 AND economic_date <= $4",
    )
    .bind(org_id)
    .bind(account_code)
    .bind(currency.as_str())
    .bind(as_of.to_string())
    .fetch_all(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut bal: i64 = 0;
    for r in rows {
        let side: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let minor: i64 = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let delta = match side.as_str() {
            "debit" => minor,
            "credit" => minor
                .checked_neg()
                .ok_or_else(|| bad_req("money overflow"))?,
            other => return Err(db_err(format!("invalid leg side `{other}`"))),
        };
        bal = bal
            .checked_add(delta)
            .ok_or_else(|| bad_req("balance overflow"))?;
    }
    Money::new(bal, currency).map_err(|e| bad_req(e.to_string()))
}

pub(crate) async fn ledger_trial_balance(
    conn: &mut PgConnection,
    org_id: &str,
    from_date: BusinessDate,
    to_date: BusinessDate,
) -> Result<Vec<TrialBalanceRow>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT account_code, currency, side, amount_minor FROM sdk_journal_legs
         WHERE org_id = $1 AND economic_date >= $2 AND economic_date <= $3
         ORDER BY account_code ASC, currency ASC",
    )
    .bind(org_id)
    .bind(from_date.to_string())
    .bind(to_date.to_string())
    .fetch_all(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut grouped: BTreeMap<(String, String), (i64, i64)> = BTreeMap::new();
    for r in rows {
        let acct: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let ccy: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let side: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let minor: i64 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let entry = grouped.entry((acct, ccy)).or_insert((0, 0));
        match side.as_str() {
            "debit" => {
                entry.0 = entry
                    .0
                    .checked_add(minor)
                    .ok_or_else(|| bad_req("debit overflow"))?;
            }
            "credit" => {
                entry.1 = entry
                    .1
                    .checked_add(minor)
                    .ok_or_else(|| bad_req("credit overflow"))?;
            }
            other => return Err(db_err(format!("invalid leg side `{other}`"))),
        }
    }
    let mut out = Vec::with_capacity(grouped.len());
    for ((account_code, ccy_s), (dr, cr)) in grouped {
        let ccy = parse_ccy(&ccy_s)?;
        let net = dr.checked_sub(cr).ok_or_else(|| bad_req("net overflow"))?;
        out.push(TrialBalanceRow {
            account_code,
            currency: ccy,
            debit_turnover: Money::new(dr, ccy).map_err(|e| bad_req(e.to_string()))?,
            credit_turnover: Money::new(cr, ccy).map_err(|e| bad_req(e.to_string()))?,
            net_balance: Money::new(net, ccy).map_err(|e| bad_req(e.to_string()))?,
        });
    }
    Ok(out)
}

async fn accum_guard_mode(conn: &mut PgConnection, org_id: &str, reg: &str) -> BalanceGuardMode {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT guard_mode FROM sdk_accum_guard_modes WHERE org_id = $1 AND register_key = $2",
    )
    .bind(org_id)
    .bind(reg)
    .fetch_optional(conn)
    .await
    .ok()
    .flatten();
    match raw.as_deref() {
        Some("allow_negative") => BalanceGuardMode::AllowNegative,
        _ => BalanceGuardMode::ForbidNegative,
    }
}

pub(crate) async fn accum_fold_balances(
    conn: &mut PgConnection,
    org_id: &str,
    register_key: &str,
    as_of_inclusive: Option<BusinessDate>,
    strictly_before: Option<BusinessDate>,
) -> Result<BTreeMap<String, AccumulationBalanceRow>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT economic_date, sign, dimensions_json, money_deltas_json, qty_deltas_json
         FROM sdk_accum_movements
         WHERE org_id = $1 AND register_key = $2 ORDER BY seq ASC",
    )
    .bind(org_id)
    .bind(register_key)
    .fetch_all(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut out: BTreeMap<String, AccumulationBalanceRow> = BTreeMap::new();
    for r in rows {
        let edate_s: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let edate = parse_date(&edate_s)?;
        if let Some(lim) = as_of_inclusive
            && edate > lim
        {
            continue;
        }
        if let Some(lim) = strictly_before
            && edate >= lim
        {
            continue;
        }
        let sign_s: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let dims_j: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let money_j: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let qty_j: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
        let dims: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        let money_map: BTreeMap<String, Money> =
            serde_json::from_str(&money_j).map_err(|e| db_err(e.to_string()))?;
        let qty_map: BTreeMap<String, QtyMicro> =
            serde_json::from_str(&qty_j).map_err(|e| db_err(e.to_string()))?;
        let key = dim_key(&dims);
        let row = out.entry(key).or_insert_with(|| AccumulationBalanceRow {
            dimensions: dims,
            money_balances: BTreeMap::new(),
            qty_balances: BTreeMap::new(),
        });
        let is_receipt = sign_s == "receipt";
        for (res, amt) in money_map {
            let signed = if is_receipt {
                amt
            } else {
                checked_money_neg(amt)?
            };
            let cur = row
                .money_balances
                .get(&res)
                .copied()
                .unwrap_or_else(|| Money::zero(amt.currency));
            row.money_balances
                .insert(res, checked_money_add(cur, signed)?);
        }
        for (res, qty) in qty_map {
            let signed = if is_receipt {
                qty
            } else {
                checked_qty_neg(qty)?
            };
            let cur = row.qty_balances.get(&res).copied().unwrap_or(QtyMicro(0));
            row.qty_balances.insert(res, checked_qty_add(cur, signed)?);
        }
    }
    Ok(out)
}

pub(crate) async fn accum_record_deltas(
    conn: &mut PgConnection,
    org_id: &str,
    source_doc_id: &DocumentId,
    economic_date: BusinessDate,
    deltas: &[AccumulationDelta],
) -> Result<(), ProblemDetails> {
    sqlx::query("SAVEPOINT sp_sdk_accum")
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?;
    let mut regs = Vec::new();
    for d in deltas {
        regs.push(d.register_key.clone());
        let sign_s = match d.sign {
            RegisterSign::Receipt => "receipt",
            RegisterSign::Expense => "expense",
        };
        let money_j = serde_json::to_string(&d.money_deltas).map_err(|e| db_err(e.to_string()))?;
        let qty_j = serde_json::to_string(&d.qty_deltas).map_err(|e| db_err(e.to_string()))?;
        if let Err(e) = sqlx::query(
            "INSERT INTO sdk_accum_movements
                (org_id, register_key, source_document_id, economic_date, sign,
                 dimensions_json, money_deltas_json, qty_deltas_json)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(org_id)
        .bind(&d.register_key)
        .bind(source_doc_id.as_str())
        .bind(economic_date.to_string())
        .bind(sign_s)
        .bind(dim_key(&d.dimensions))
        .bind(money_j)
        .bind(qty_j)
        .execute(&mut *conn)
        .await
        {
            let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_sdk_accum")
                .execute(&mut *conn)
                .await;
            let _ = sqlx::query("RELEASE SAVEPOINT sp_sdk_accum")
                .execute(&mut *conn)
                .await;
            return Err(db_err(e.to_string()));
        }
    }
    regs.sort();
    regs.dedup();
    for reg in regs {
        if accum_guard_mode(&mut *conn, org_id, &reg).await == BalanceGuardMode::ForbidNegative {
            let balances = accum_fold_balances(&mut *conn, org_id, &reg, None, None).await?;
            for row in balances.values() {
                if row.money_balances.values().any(|m| m.minor < 0)
                    || row.qty_balances.values().any(|q| q.raw() < 0)
                {
                    let _ = sqlx::query("ROLLBACK TO SAVEPOINT sp_sdk_accum")
                        .execute(&mut *conn)
                        .await;
                    let _ = sqlx::query("RELEASE SAVEPOINT sp_sdk_accum")
                        .execute(&mut *conn)
                        .await;
                    return Err(conflict(
                        "aifina.register.negative_balance",
                        format!("negative balance forbidden in register `{reg}`"),
                    ));
                }
            }
        }
    }
    sqlx::query("RELEASE SAVEPOINT sp_sdk_accum")
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) async fn accum_reverse_deltas(
    conn: &mut PgConnection,
    org_id: &str,
    source_doc_id: &DocumentId,
    reversal_date: BusinessDate,
) -> Result<(), ProblemDetails> {
    let rows = sqlx::query(
        "SELECT register_key, sign, dimensions_json, money_deltas_json, qty_deltas_json
         FROM sdk_accum_movements WHERE org_id = $1 AND source_document_id = $2 ORDER BY seq ASC",
    )
    .bind(org_id)
    .bind(source_doc_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut reversed = Vec::with_capacity(rows.len());
    for r in rows {
        let reg: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let sign_s: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let dims_j: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let money_j: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let qty_j: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
        reversed.push(AccumulationDelta {
            register_key: reg,
            sign: if sign_s == "receipt" {
                RegisterSign::Expense
            } else {
                RegisterSign::Receipt
            },
            dimensions: serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?,
            money_deltas: serde_json::from_str(&money_j).map_err(|e| db_err(e.to_string()))?,
            qty_deltas: serde_json::from_str(&qty_j).map_err(|e| db_err(e.to_string()))?,
        });
    }
    accum_record_deltas(conn, org_id, source_doc_id, reversal_date, &reversed).await
}

pub(crate) async fn accum_query_balances(
    conn: &mut PgConnection,
    org_id: &str,
    query: &AccumulationBalanceQuery,
) -> Result<Vec<AccumulationBalanceRow>, ProblemDetails> {
    Ok(
        accum_fold_balances(conn, org_id, &query.register_key, Some(query.as_of), None)
            .await?
            .into_values()
            .filter(|r| matches_filter(&r.dimensions, &query.dimension_filter))
            .collect(),
    )
}

pub(crate) async fn accum_query_turnovers(
    conn: &mut PgConnection,
    org_id: &str,
    query: &AccumulationTurnoverQuery,
) -> Result<Vec<AccumulationTurnoverRow>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT sign, dimensions_json, money_deltas_json, qty_deltas_json
         FROM sdk_accum_movements
         WHERE org_id = $1 AND register_key = $2
           AND economic_date >= $3 AND economic_date <= $4 ORDER BY seq ASC",
    )
    .bind(org_id)
    .bind(&query.register_key)
    .bind(query.from_date.to_string())
    .bind(query.to_date.to_string())
    .fetch_all(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut grouped: BTreeMap<String, AccumulationTurnoverRow> = BTreeMap::new();
    for r in rows {
        let sign_s: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let dims_j: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let dims: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        if !matches_filter(&dims, &query.dimension_filter) {
            continue;
        }
        let money_j: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let qty_j: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let money_map: BTreeMap<String, Money> =
            serde_json::from_str(&money_j).map_err(|e| db_err(e.to_string()))?;
        let qty_map: BTreeMap<String, QtyMicro> =
            serde_json::from_str(&qty_j).map_err(|e| db_err(e.to_string()))?;
        let row = grouped
            .entry(dim_key(&dims))
            .or_insert_with(|| AccumulationTurnoverRow {
                dimensions: dims,
                money_receipts: BTreeMap::new(),
                money_expenses: BTreeMap::new(),
                qty_receipts: BTreeMap::new(),
                qty_expenses: BTreeMap::new(),
            });
        let is_receipt = sign_s == "receipt";
        for (res, amt) in money_map {
            let target = if is_receipt {
                &mut row.money_receipts
            } else {
                &mut row.money_expenses
            };
            let cur = target
                .get(&res)
                .copied()
                .unwrap_or_else(|| Money::zero(amt.currency));
            target.insert(res, checked_money_add(cur, amt)?);
        }
        for (res, qty) in qty_map {
            let target = if is_receipt {
                &mut row.qty_receipts
            } else {
                &mut row.qty_expenses
            };
            let cur = target.get(&res).copied().unwrap_or(QtyMicro(0));
            target.insert(res, checked_qty_add(cur, qty)?);
        }
    }
    Ok(grouped.into_values().collect())
}

pub(crate) async fn accum_query_balances_and_turnovers(
    conn: &mut PgConnection,
    org_id: &str,
    query: &AccumulationTurnoverQuery,
) -> Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails> {
    let opening = accum_fold_balances(
        &mut *conn,
        org_id,
        &query.register_key,
        None,
        Some(query.from_date),
    )
    .await?;
    let closing = accum_fold_balances(
        &mut *conn,
        org_id,
        &query.register_key,
        Some(query.to_date),
        None,
    )
    .await?;
    let turnovers = accum_query_turnovers(&mut *conn, org_id, query).await?;
    let mut rows: BTreeMap<String, AccumulationBalanceTurnoverRow> = BTreeMap::new();
    for (k, op) in opening {
        if !matches_filter(&op.dimensions, &query.dimension_filter) {
            continue;
        }
        rows.insert(
            k,
            AccumulationBalanceTurnoverRow {
                dimensions: op.dimensions,
                opening_money: op.money_balances,
                receipt_money: BTreeMap::new(),
                expense_money: BTreeMap::new(),
                closing_money: BTreeMap::new(),
                opening_qty: op.qty_balances,
                receipt_qty: BTreeMap::new(),
                expense_qty: BTreeMap::new(),
                closing_qty: BTreeMap::new(),
            },
        );
    }
    for (k, cl) in closing {
        if !matches_filter(&cl.dimensions, &query.dimension_filter) {
            continue;
        }
        let e = rows
            .entry(k)
            .or_insert_with(|| AccumulationBalanceTurnoverRow {
                dimensions: cl.dimensions,
                opening_money: BTreeMap::new(),
                receipt_money: BTreeMap::new(),
                expense_money: BTreeMap::new(),
                closing_money: BTreeMap::new(),
                opening_qty: BTreeMap::new(),
                receipt_qty: BTreeMap::new(),
                expense_qty: BTreeMap::new(),
                closing_qty: BTreeMap::new(),
            });
        e.closing_money = cl.money_balances;
        e.closing_qty = cl.qty_balances;
    }
    for t in turnovers {
        let e =
            rows.entry(dim_key(&t.dimensions))
                .or_insert_with(|| AccumulationBalanceTurnoverRow {
                    dimensions: t.dimensions,
                    opening_money: BTreeMap::new(),
                    receipt_money: BTreeMap::new(),
                    expense_money: BTreeMap::new(),
                    closing_money: BTreeMap::new(),
                    opening_qty: BTreeMap::new(),
                    receipt_qty: BTreeMap::new(),
                    expense_qty: BTreeMap::new(),
                    closing_qty: BTreeMap::new(),
                });
        e.receipt_money = t.money_receipts;
        e.expense_money = t.money_expenses;
        e.receipt_qty = t.qty_receipts;
        e.expense_qty = t.qty_expenses;
    }
    Ok(rows.into_values().collect())
}

pub(crate) async fn info_write(
    conn: &mut PgConnection,
    org_id: &str,
    write: &InfoRegisterWrite,
) -> Result<InfoRegisterEntry, ProblemDetails> {
    let vals_j = serde_json::to_string(&write.values).map_err(|e| db_err(e.to_string()))?;
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO sdk_info_register (org_id, register_key, valid_from, dimensions_json, values_json)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING seq",
    )
    .bind(org_id)
    .bind(&write.register_key)
    .bind(write.valid_from.to_string())
    .bind(dim_key(&write.dimensions))
    .bind(vals_j)
    .fetch_one(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(InfoRegisterEntry {
        register_key: write.register_key.clone(),
        valid_from: write.valid_from,
        known_at_ms: seq,
        dimensions: write.dimensions.clone(),
        values: write.values.clone(),
    })
}

pub(crate) async fn info_load_all(
    conn: &mut PgConnection,
    org_id: &str,
    query: &InfoRegisterQuery,
    filter_as_of: Option<BusinessDate>,
) -> Result<Vec<InfoRegisterEntry>, ProblemDetails> {
    let rows = sqlx::query(
        "SELECT seq, valid_from, dimensions_json, values_json
         FROM sdk_info_register WHERE org_id = $1 AND register_key = $2
         ORDER BY valid_from ASC, seq ASC",
    )
    .bind(org_id)
    .bind(&query.register_key)
    .fetch_all(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let mut out = Vec::new();
    for r in rows {
        let seq: i64 = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
        let vf_s: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
        let vf = parse_date(&vf_s)?;
        if let Some(lim) = filter_as_of
            && vf > lim
        {
            continue;
        }
        let dims_j: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
        let dims: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        if !matches_filter(&dims, &query.dimension_filter) {
            continue;
        }
        let vals_j: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
        let values: BTreeMap<String, Value> =
            serde_json::from_str(&vals_j).map_err(|e| db_err(e.to_string()))?;
        out.push(InfoRegisterEntry {
            register_key: query.register_key.clone(),
            valid_from: vf,
            known_at_ms: seq,
            dimensions: dims,
            values,
        });
    }
    Ok(out)
}

pub(crate) async fn calc_write(
    conn: &mut PgConnection,
    org_id: &str,
    rec: &CalculationRegisterRecord,
) -> Result<CalculationRegisterRecord, ProblemDetails> {
    sqlx::query(
        "INSERT INTO sdk_calc_register
            (org_id, record_id, register_key, source_document_id, calc_kind,
             action_period_start, action_period_end, base_period_start, base_period_end,
             is_reversal, dimensions_json, amount_minor, currency)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(org_id)
    .bind(&rec.record_id)
    .bind(&rec.register_key)
    .bind(rec.source_document_id.as_str())
    .bind(&rec.calc_kind)
    .bind(rec.action_period_start.to_string())
    .bind(rec.action_period_end.to_string())
    .bind(rec.base_period_start.map(|d| d.to_string()))
    .bind(rec.base_period_end.map(|d| d.to_string()))
    .bind(rec.is_reversal)
    .bind(dim_key(&rec.dimensions))
    .bind(rec.amount.minor)
    .bind(rec.amount.currency.as_str())
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(rec.clone())
}

pub(crate) async fn settings_get(
    conn: &mut PgConnection,
    org_id: &str,
    key: &str,
) -> Result<Option<SettingRecord>, ProblemDetails> {
    let row = sqlx::query(
        "SELECT value_json, version, updated_at_ms FROM sdk_settings
         WHERE org_id = $1 AND setting_key = $2",
    )
    .bind(org_id)
    .bind(key)
    .fetch_optional(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    let Some(r) = row else {
        return Ok(None);
    };
    let vj: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let ver: i64 = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
    let ts: i64 = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
    Ok(Some(SettingRecord {
        key: key.to_owned(),
        value: serde_json::from_str(&vj).map_err(|e| db_err(e.to_string()))?,
        version: u64::try_from(ver).unwrap_or(0),
        write_ability: None,
        updated_at_ms: ts,
    }))
}

pub(crate) async fn settings_set(
    conn: &mut PgConnection,
    org_id: &str,
    key: &str,
    value: &Value,
    expected_version: Option<u64>,
    now_ms: i64,
) -> Result<SettingRecord, ProblemDetails> {
    let current_ver = settings_get(&mut *conn, org_id, key)
        .await?
        .map(|s| s.version)
        .unwrap_or(0);
    if let Some(exp) = expected_version
        && exp != current_ver
    {
        return Err(conflict(
            "aifina.settings.version_conflict",
            format!("setting `{key}` version conflict: expected {exp}, actual {current_ver}"),
        ));
    }
    let next_ver = current_ver
        .checked_add(1)
        .ok_or_else(|| bad_req("setting version overflow"))?;
    let vj = serde_json::to_string(value).map_err(|e| db_err(e.to_string()))?;
    let ver_i64 = i64::try_from(next_ver).map_err(|_| bad_req("version exceeds i64"))?;
    sqlx::query(
        "INSERT INTO sdk_settings (org_id, setting_key, value_json, version, updated_at_ms)
         VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (org_id, setting_key) DO UPDATE SET
            value_json = EXCLUDED.value_json,
            version = EXCLUDED.version,
            updated_at_ms = EXCLUDED.updated_at_ms",
    )
    .bind(org_id)
    .bind(key)
    .bind(vj)
    .bind(ver_i64)
    .bind(now_ms)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(SettingRecord {
        key: key.to_owned(),
        value: value.clone(),
        version: next_ver,
        write_ability: None,
        updated_at_ms: now_ms,
    })
}

pub(crate) async fn outbox_enqueue(
    conn: &mut PgConnection,
    org_id: &str,
    event: &EventEnvelope,
) -> Result<String, ProblemDetails> {
    let outbox_id = format!("obx_{}", event.meta.event_id.as_str());
    let event_json = serde_json::to_string(event).map_err(|e| db_err(e.to_string()))?;
    sqlx::query(
        "INSERT INTO sdk_outbox
            (outbox_id, org_id, event_json, status, attempt_count, fencing_token,
             lease_owner, lease_until_ms, next_attempt_at_ms, last_error)
         VALUES ($1, $2, $3, 'pending', 0, 0, NULL, 0, 0, NULL)
         ON CONFLICT (outbox_id) DO NOTHING",
    )
    .bind(&outbox_id)
    .bind(org_id)
    .bind(event_json)
    .execute(conn)
    .await
    .map_err(|e| db_err(e.to_string()))?;
    Ok(outbox_id)
}
