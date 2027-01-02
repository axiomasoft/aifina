//! Synchronous `rusqlite::Connection` helpers for `sdk_*` `STRICT` tables, shared between
//! standalone port calls and atomic `DomainTxManagerPort::commit_atomic` transactions.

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
use erp_sdk_core::{
    BusinessDate, CurrencyCode, DocumentId, EventEnvelope, Money, PageInfo, PageResponse, PartyId,
    PrefixedUlid, ProblemDetails, QtyMicro,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::doc_cas;

pub(crate) fn db_err(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.sqlite_error", msg.into()).with_status(500)
}

pub(crate) fn bad_req(msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", msg.into()).with_status(422)
}

pub(crate) fn conflict(code: &str, msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into()).with_status(409)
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
        return Err(bad_req(format!(
            "currency mismatch: {} vs {}",
            a.currency.as_str(),
            b.currency.as_str()
        )));
    }
    let sum = a
        .minor
        .checked_add(b.minor)
        .ok_or_else(|| bad_req("money integer overflow"))?;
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
        .ok_or_else(|| bad_req("quantity integer overflow"))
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

// -----------------------------------------------------------------------------
// Custom Catalogs
// -----------------------------------------------------------------------------

pub(crate) fn catalog_get(
    conn: &Connection,
    org_id: &str,
    catalog_key: &str,
    entry_id: &str,
) -> Result<Option<CatalogEntry>, ProblemDetails> {
    type CatalogRow = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
        String,
        i64,
    );
    let row: Option<CatalogRow> = conn
        .query_row(
            "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
             FROM sdk_custom_catalogs
             WHERE org_id = ?1 AND catalog_key = ?2 AND entry_id = ?3",
            params![org_id, catalog_key, entry_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()
        .map_err(|e| db_err(e.to_string()))?;

    match row {
        None => Ok(None),
        Some((eid, code, title, pid, oid, is_folder, fields_json, active)) => {
            Ok(Some(decode_catalog_entry(
                catalog_key,
                eid,
                code,
                title,
                pid,
                oid,
                is_folder,
                fields_json,
                active,
            )?))
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn decode_catalog_entry(
    catalog_key: &str,
    eid: String,
    code: String,
    title: String,
    pid: Option<String>,
    oid: Option<String>,
    is_folder: i64,
    fields_json: String,
    active: i64,
) -> Result<CatalogEntry, ProblemDetails> {
    let parent_id = match pid {
        Some(p) => Some(parse_catalog_id(&p)?),
        None => None,
    };
    let owner_id = match oid {
        Some(o) => Some(parse_catalog_id(&o)?),
        None => None,
    };
    let fields: BTreeMap<String, Value> =
        serde_json::from_str(&fields_json).map_err(|e| db_err(e.to_string()))?;
    Ok(CatalogEntry {
        id: parse_catalog_id(&eid)?,
        catalog_key: catalog_key.to_owned(),
        code,
        title,
        parent_id,
        owner_id,
        is_folder: is_folder != 0,
        fields,
        active: active != 0,
    })
}

pub(crate) fn catalog_upsert(
    conn: &Connection,
    org_id: &str,
    entry: &CatalogEntry,
) -> Result<CatalogEntry, ProblemDetails> {
    let fields_json = serde_json::to_string(&entry.fields).map_err(|e| db_err(e.to_string()))?;
    conn.execute(
        "INSERT INTO sdk_custom_catalogs
            (org_id, catalog_key, entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(org_id, catalog_key, entry_id) DO UPDATE SET
            code = excluded.code,
            title = excluded.title,
            parent_id = excluded.parent_id,
            owner_id = excluded.owner_id,
            is_folder = excluded.is_folder,
            fields_json = excluded.fields_json,
            active = excluded.active",
        params![
            org_id,
            entry.catalog_key,
            entry.id.as_str(),
            entry.code,
            entry.title,
            entry.parent_id.as_ref().map(|p| p.as_str().to_owned()),
            entry.owner_id.as_ref().map(|o| o.as_str().to_owned()),
            i64::from(entry.is_folder),
            fields_json,
            i64::from(entry.active),
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(entry.clone())
}

// -----------------------------------------------------------------------------
// Documents & Links & Derivations
// -----------------------------------------------------------------------------

pub(crate) fn doc_get(
    conn: &Connection,
    org_id: &str,
    doc_id: &str,
) -> Result<Option<DocumentRecord>, ProblemDetails> {
    type DocRow = (
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        i64,
        Option<String>,
        i64,
        String,
        String,
    );
    let row: Option<DocRow> = conn
        .query_row(
            "SELECT document_id, doc_kind, status, economic_date, party_id, currency,
                    total_minor, required_capability, version, header_json, lines_json
             FROM sdk_documents
             WHERE org_id = ?1 AND document_id = ?2",
            params![org_id, doc_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                ))
            },
        )
        .optional()
        .map_err(|e| db_err(e.to_string()))?;
    let Some((id, doc_kind, status, date_s, party_s, ccy_s, total_minor, req_cap, ver, hdr, lines)) =
        row
    else {
        return Ok(None);
    };
    let party_id = match party_s {
        Some(p) => Some(parse_party_id(&p)?),
        None => None,
    };
    let ccy = parse_ccy(&ccy_s)?;
    let total = Money::new(total_minor, ccy).map_err(|e| db_err(e.to_string()))?;
    let header: Value = serde_json::from_str(&hdr).map_err(|e| db_err(e.to_string()))?;
    let lines_val: Vec<Value> = serde_json::from_str(&lines).map_err(|e| db_err(e.to_string()))?;
    Ok(Some(DocumentRecord {
        id: parse_doc_id(&id)?,
        doc_kind,
        number: id,
        economic_date: parse_date(&date_s)?,
        status: str_to_status(&status)?,
        party_id,
        currency: ccy,
        total,
        required_capability: req_cap,
        header,
        lines: lines_val,
        version: u32::try_from(ver).map_err(|_| db_err("invalid document version"))?,
    }))
}

pub(crate) fn doc_save_draft(
    conn: &Connection,
    org_id: &str,
    draft: &DocumentDraft,
) -> Result<DocumentRecord, ProblemDetails> {
    let (doc_id, next_version) = doc_cas::prepare_draft(draft)?;
    let header = serde_json::to_string(&draft.header).map_err(|e| db_err(e.to_string()))?;
    let lines = serde_json::to_string(&draft.lines).map_err(|e| db_err(e.to_string()))?;
    let date = draft.economic_date.to_string();
    let party = draft.party_id.as_ref().map(|p| p.as_str());
    let changed = if let Some(expected) = draft.expected_version {
        conn.execute(
            "UPDATE sdk_documents SET economic_date = ?4, party_id = ?5, currency = ?6,
            total_minor = ?7, required_capability = ?8, header_json = ?9, lines_json = ?10, version = ?11
         WHERE org_id = ?1 AND document_id = ?2 AND doc_kind = ?3 AND status = 'draft' AND version = ?12",
            params![org_id, doc_id.as_str(), draft.doc_kind, date, party, draft.currency.as_str(),
                draft.total.minor, draft.required_capability, header, lines, next_version, expected],
        )
    } else {
        conn.execute(
            "INSERT INTO sdk_documents
            (org_id, document_id, doc_kind, status, economic_date, party_id, currency,
             total_minor, required_capability, version, header_json, lines_json)
         VALUES (?1, ?2, ?3, 'draft', ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10)
         ON CONFLICT (org_id, document_id) DO NOTHING",
            params![org_id, doc_id.as_str(), draft.doc_kind, date, party, draft.currency.as_str(),
                draft.total.minor, draft.required_capability, header, lines],
        )
    }.map_err(|e| db_err(e.to_string()))?;
    if changed != 1 {
        let Some(expected) = draft.expected_version else {
            return Err(doc_cas::version_conflict("document already exists"));
        };
        let current =
            doc_get(conn, org_id, doc_id.as_str())?.ok_or_else(doc_cas::document_not_found)?;
        return Err(doc_cas::document_conflict(
            &current,
            format_args!("status Draft, version {expected}, kind {}", draft.doc_kind),
        ));
    }
    Ok(doc_cas::saved_draft(draft, doc_id, next_version))
}

pub(crate) fn doc_transition_status(
    conn: &Connection,
    org_id: &str,
    transition: &DocumentStatusTransition,
) -> Result<DocumentRecord, ProblemDetails> {
    let expected_doc_kind = transition.expected_doc_kind.as_deref();
    transition.validate()?;
    let next = doc_cas::next_version(transition.expected_version)?;
    let id = transition.document_id.as_str();
    let changed = if let Some(kind) = expected_doc_kind {
        conn.execute(
            "UPDATE sdk_documents SET status = ?1, version = ?2
             WHERE org_id = ?3 AND doc_kind = ?4 AND document_id = ?5 AND status = ?6 AND version = ?7",
            params![
                status_to_str(transition.next_status),
                next,
                org_id,
                kind,
                id,
                status_to_str(transition.expected_status),
                transition.expected_version
            ],
        )
        .map_err(|e| db_err(e.to_string()))?
    } else {
        conn.execute(
            "UPDATE sdk_documents SET status = ?1, version = ?2
             WHERE org_id = ?3 AND document_id = ?4 AND status = ?5 AND version = ?6",
            params![
                status_to_str(transition.next_status),
                next,
                org_id,
                id,
                status_to_str(transition.expected_status),
                transition.expected_version
            ],
        )
        .map_err(|e| db_err(e.to_string()))?
    };
    let doc = doc_cas::transition_result_for_kind(
        transition,
        expected_doc_kind,
        changed == 1,
        doc_get(conn, org_id, id)?,
    )?;
    if doc.status == DocumentStatus::Posted {
        check_period_open(conn, org_id, &doc_cas::period_key(doc.economic_date))?;
    }
    Ok(doc)
}

pub(crate) fn doc_query(
    conn: &Connection,
    org_id: &str,
    query: &DocumentQuery,
) -> Result<PageResponse<DocumentRecord>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT document_id FROM sdk_documents
             WHERE org_id = ?1
             ORDER BY economic_date DESC, document_id ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let ids: Vec<String> = stmt
        .query_map(params![org_id], |r| r.get(0))
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(doc) = doc_get(conn, org_id, &id)? {
            if let Some(kind) = query.doc_kind.as_deref()
                && doc.doc_kind != kind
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
            if let Some(from) = query.from_date
                && doc.economic_date < from
            {
                continue;
            }
            if let Some(to) = query.to_date
                && doc.economic_date > to
            {
                continue;
            }
            out.push(doc);
        }
    }
    Ok(paginate(out, query.page.limit))
}

pub(crate) fn doc_link(
    conn: &Connection,
    org_id: &str,
    link: &DocumentLinkRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_document_links (org_id, source_doc_id, target_module, target_entity_id, relation)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            org_id,
            link.source_id.as_str(),
            link.target_entity,
            link.target_id.as_str(),
            link.link_name,
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) fn deriv_record(
    conn: &Connection,
    org_id: &str,
    link: &DocumentDerivationLink,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_document_derivations (org_id, parent_doc_id, child_doc_id, relation, target_ref)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            org_id,
            link.parent_doc_id.as_str(),
            link.child_doc_id.as_str(),
            link.relation,
            link.target_ref,
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

// -----------------------------------------------------------------------------
// Ledger Posting (Double-Entry Validation + Reversal + Trial Balance)
// -----------------------------------------------------------------------------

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
                .ok_or_else(|| bad_req("money negation overflow"))?,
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
                format!("unbalanced journal entry for currency {ccy}: debit-credit delta = {net}"),
            )
            .with_status(422));
        }
    }
    Ok(())
}

pub(crate) fn ledger_post(
    conn: &Connection,
    org_id: &str,
    req: &JournalPostRequest,
    reverses_journal_id: Option<&str>,
) -> Result<JournalPostReceipt, ProblemDetails> {
    if let Some((eid, edate)) = conn
        .query_row(
            "SELECT journal_entry_id, economic_date FROM sdk_journal_entries
             WHERE org_id = ?1 AND idempotency_key = ?2",
            params![org_id, req.idempotency_key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|e| db_err(e.to_string()))?
    {
        let leg_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sdk_journal_legs WHERE org_id = ?1 AND journal_entry_id = ?2",
                params![org_id, eid],
                |r| r.get(0),
            )
            .map_err(|e| db_err(e.to_string()))?;
        return Ok(JournalPostReceipt {
            journal_entry_id: parse_jrn_id(&eid)?,
            economic_date: parse_date(&edate)?,
            leg_count: usize::try_from(leg_count).unwrap_or(0),
            debit_totals: BTreeMap::new(),
        });
    }

    validate_balanced_legs(&req.legs)?;
    let jrn_id = JournalEntryId::generate();
    conn.execute(
        "INSERT INTO sdk_journal_entries
            (org_id, journal_entry_id, idempotency_key, source_document_id, economic_date, reverses_journal_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            org_id,
            jrn_id.as_str(),
            req.idempotency_key,
            req.source_document_id.as_str(),
            req.economic_date.to_string(),
            reverses_journal_id,
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;

    for leg in &req.legs {
        let side_s = match leg.side {
            PostingSide::Debit => "debit",
            PostingSide::Credit => "credit",
        };
        let dims_json = dim_key(&leg.dimensions);
        conn.execute(
            "INSERT INTO sdk_journal_legs
                (org_id, journal_entry_id, line_id, account_code, side, amount_minor, currency,
                 economic_date, memo, dimensions_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                org_id,
                jrn_id.as_str(),
                leg.line_id.as_str(),
                leg.account_code,
                side_s,
                leg.amount.minor,
                leg.amount.currency.as_str(),
                req.economic_date.to_string(),
                leg.memo,
                dims_json,
            ],
        )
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

pub(crate) fn check_period_open(
    conn: &Connection,
    org_id: &str,
    period: &str,
) -> Result<(), ProblemDetails> {
    let closed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sdk_closed_periods
             WHERE org_id = ?1 AND period_key = ?2 AND status = 'closed')",
            params![org_id, period],
            |r| r.get(0),
        )
        .map_err(|e| db_err(e.to_string()))?;
    if closed {
        return Err(conflict(
            "aifina.ledger.period_closed",
            format!("period {period} is closed"),
        ));
    }
    Ok(())
}

pub(crate) fn ledger_reverse(
    conn: &Connection,
    org_id: &str,
    entry_id: &JournalEntryId,
    reversal_date: BusinessDate,
    idempotency_key: &str,
) -> Result<JournalPostReceipt, ProblemDetails> {
    let (source_doc, reverses): (String, Option<String>) = conn
        .query_row(
            "SELECT source_document_id, reverses_journal_id FROM sdk_journal_entries
             WHERE org_id = ?1 AND journal_entry_id = ?2",
            params![org_id, entry_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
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
    let reversed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sdk_journal_entries
             WHERE org_id = ?1 AND reverses_journal_id = ?2)",
            params![org_id, entry_id.as_str()],
            |r| r.get(0),
        )
        .map_err(|e| db_err(e.to_string()))?;
    if reversed {
        return Err(conflict(
            "aifina.ledger.already_reversed",
            "journal entry already reversed",
        ));
    }
    let mut stmt = conn
        .prepare(
            "SELECT account_code, side, amount_minor, currency, memo, dimensions_json
             FROM sdk_journal_legs
             WHERE org_id = ?1 AND journal_entry_id = ?2
             ORDER BY seq ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let raw_legs: Vec<(String, String, i64, String, String, String)> = stmt
        .query_map(params![org_id, entry_id.as_str()], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut legs = Vec::with_capacity(raw_legs.len());
    for (acct, side_s, minor, ccy_s, memo, dims_json) in raw_legs {
        let side = match side_s.as_str() {
            "debit" => PostingSide::Credit,
            "credit" => PostingSide::Debit,
            other => return Err(db_err(format!("invalid stored leg side `{other}`"))),
        };
        let amount = Money::new(minor, parse_ccy(&ccy_s)?).map_err(|e| db_err(e.to_string()))?;
        let dimensions: BTreeMap<String, String> =
            serde_json::from_str(&dims_json).map_err(|e| db_err(e.to_string()))?;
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
}

pub(crate) fn ledger_account_balance(
    conn: &Connection,
    org_id: &str,
    account_code: &str,
    currency: CurrencyCode,
    as_of: BusinessDate,
) -> Result<Money, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT side, amount_minor FROM sdk_journal_legs
             WHERE org_id = ?1 AND account_code = ?2 AND currency = ?3 AND economic_date <= ?4",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(String, i64)> = stmt
        .query_map(
            params![org_id, account_code, currency.as_str(), as_of.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut bal: i64 = 0;
    for (side, minor) in rows {
        let delta = match side.as_str() {
            "debit" => minor,
            "credit" => minor
                .checked_neg()
                .ok_or_else(|| bad_req("money overflow"))?,
            other => return Err(db_err(format!("invalid leg side `{other}`"))),
        };
        bal = bal
            .checked_add(delta)
            .ok_or_else(|| bad_req("account balance overflow"))?;
    }
    Money::new(bal, currency).map_err(|e| bad_req(e.to_string()))
}

pub(crate) fn ledger_trial_balance(
    conn: &Connection,
    org_id: &str,
    from_date: BusinessDate,
    to_date: BusinessDate,
) -> Result<Vec<TrialBalanceRow>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT account_code, currency, side, amount_minor FROM sdk_journal_legs
             WHERE org_id = ?1 AND economic_date >= ?2 AND economic_date <= ?3
             ORDER BY account_code ASC, currency ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(String, String, String, i64)> = stmt
        .query_map(
            params![org_id, from_date.to_string(), to_date.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut grouped: BTreeMap<(String, String), (i64, i64)> = BTreeMap::new();
    for (acct, ccy, side, minor) in rows {
        let entry = grouped.entry((acct, ccy)).or_insert((0, 0));
        match side.as_str() {
            "debit" => {
                entry.0 = entry
                    .0
                    .checked_add(minor)
                    .ok_or_else(|| bad_req("debit turnover overflow"))?;
            }
            "credit" => {
                entry.1 = entry
                    .1
                    .checked_add(minor)
                    .ok_or_else(|| bad_req("credit turnover overflow"))?;
            }
            other => return Err(db_err(format!("invalid leg side `{other}`"))),
        }
    }
    let mut out = Vec::with_capacity(grouped.len());
    for ((account_code, ccy_s), (dr, cr)) in grouped {
        let ccy = parse_ccy(&ccy_s)?;
        let net = dr
            .checked_sub(cr)
            .ok_or_else(|| bad_req("net balance overflow"))?;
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

// -----------------------------------------------------------------------------
// Accumulation Registers
// -----------------------------------------------------------------------------

fn accum_guard_mode(conn: &Connection, org_id: &str, reg: &str) -> BalanceGuardMode {
    let raw: Option<String> = conn
        .query_row(
            "SELECT guard_mode FROM sdk_accum_guard_modes WHERE org_id = ?1 AND register_key = ?2",
            params![org_id, reg],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    match raw.as_deref() {
        Some("allow_negative") => BalanceGuardMode::AllowNegative,
        _ => BalanceGuardMode::ForbidNegative,
    }
}

pub(crate) fn accum_fold_balances(
    conn: &Connection,
    org_id: &str,
    register_key: &str,
    as_of_inclusive: Option<BusinessDate>,
    strictly_before: Option<BusinessDate>,
) -> Result<BTreeMap<String, AccumulationBalanceRow>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT economic_date, sign, dimensions_json, money_deltas_json, qty_deltas_json
             FROM sdk_accum_movements
             WHERE org_id = ?1 AND register_key = ?2
             ORDER BY seq ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(params![org_id, register_key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;

    let mut out: BTreeMap<String, AccumulationBalanceRow> = BTreeMap::new();
    for (edate_s, sign_s, dims_j, money_j, qty_j) in rows {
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

pub(crate) fn accum_record_deltas(
    conn: &Connection,
    org_id: &str,
    source_doc_id: &DocumentId,
    economic_date: BusinessDate,
    deltas: &[AccumulationDelta],
) -> Result<(), ProblemDetails> {
    let sp = "sp_sdk_accum";
    conn.execute_batch(&format!("SAVEPOINT {sp};"))
        .map_err(|e| db_err(e.to_string()))?;
    let mut regs = Vec::new();
    for d in deltas {
        regs.push(d.register_key.clone());
        let sign_s = match d.sign {
            RegisterSign::Receipt => "receipt",
            RegisterSign::Expense => "expense",
        };
        let dims_j = dim_key(&d.dimensions);
        let money_j = serde_json::to_string(&d.money_deltas).map_err(|e| db_err(e.to_string()))?;
        let qty_j = serde_json::to_string(&d.qty_deltas).map_err(|e| db_err(e.to_string()))?;
        if let Err(e) = conn.execute(
            "INSERT INTO sdk_accum_movements
                (org_id, register_key, source_document_id, economic_date, sign,
                 dimensions_json, money_deltas_json, qty_deltas_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                org_id,
                d.register_key,
                source_doc_id.as_str(),
                economic_date.to_string(),
                sign_s,
                dims_j,
                money_j,
                qty_j,
            ],
        ) {
            let _ = conn.execute_batch(&format!(
                "ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp};"
            ));
            return Err(db_err(e.to_string()));
        }
    }
    regs.sort();
    regs.dedup();
    for reg in regs {
        if accum_guard_mode(conn, org_id, &reg) == BalanceGuardMode::ForbidNegative {
            let balances = match accum_fold_balances(conn, org_id, &reg, None, None) {
                Ok(b) => b,
                Err(e) => {
                    let _ = conn.execute_batch(&format!(
                        "ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp};"
                    ));
                    return Err(e);
                }
            };
            for row in balances.values() {
                if row.money_balances.values().any(|m| m.minor < 0)
                    || row.qty_balances.values().any(|q| q.raw() < 0)
                {
                    let _ = conn.execute_batch(&format!(
                        "ROLLBACK TO SAVEPOINT {sp}; RELEASE SAVEPOINT {sp};"
                    ));
                    return Err(conflict(
                        "aifina.register.negative_balance",
                        format!("negative balance forbidden in register `{reg}`"),
                    ));
                }
            }
        }
    }
    conn.execute_batch(&format!("RELEASE SAVEPOINT {sp};"))
        .map_err(|e| db_err(e.to_string()))?;
    Ok(())
}

pub(crate) fn accum_reverse_deltas(
    conn: &Connection,
    org_id: &str,
    source_doc_id: &DocumentId,
    reversal_date: BusinessDate,
) -> Result<(), ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT register_key, sign, dimensions_json, money_deltas_json, qty_deltas_json
             FROM sdk_accum_movements
             WHERE org_id = ?1 AND source_document_id = ?2
             ORDER BY seq ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(params![org_id, source_doc_id.as_str()], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut reversed = Vec::with_capacity(rows.len());
    for (reg, sign_s, dims_j, money_j, qty_j) in rows {
        let sign = if sign_s == "receipt" {
            RegisterSign::Expense
        } else {
            RegisterSign::Receipt
        };
        reversed.push(AccumulationDelta {
            register_key: reg,
            sign,
            dimensions: serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?,
            money_deltas: serde_json::from_str(&money_j).map_err(|e| db_err(e.to_string()))?,
            qty_deltas: serde_json::from_str(&qty_j).map_err(|e| db_err(e.to_string()))?,
        });
    }
    accum_record_deltas(conn, org_id, source_doc_id, reversal_date, &reversed)
}

pub(crate) fn accum_query_balances(
    conn: &Connection,
    org_id: &str,
    query: &AccumulationBalanceQuery,
) -> Result<Vec<AccumulationBalanceRow>, ProblemDetails> {
    Ok(
        accum_fold_balances(conn, org_id, &query.register_key, Some(query.as_of), None)?
            .into_values()
            .filter(|r| matches_filter(&r.dimensions, &query.dimension_filter))
            .collect(),
    )
}

pub(crate) fn accum_query_turnovers(
    conn: &Connection,
    org_id: &str,
    query: &AccumulationTurnoverQuery,
) -> Result<Vec<AccumulationTurnoverRow>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT economic_date, sign, dimensions_json, money_deltas_json, qty_deltas_json
             FROM sdk_accum_movements
             WHERE org_id = ?1 AND register_key = ?2
               AND economic_date >= ?3 AND economic_date <= ?4
             ORDER BY seq ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(String, String, String, String, String)> = stmt
        .query_map(
            params![
                org_id,
                query.register_key,
                query.from_date.to_string(),
                query.to_date.to_string(),
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut grouped: BTreeMap<String, AccumulationTurnoverRow> = BTreeMap::new();
    for (_d, sign_s, dims_j, money_j, qty_j) in rows {
        let dims: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        if !matches_filter(&dims, &query.dimension_filter) {
            continue;
        }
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

pub(crate) fn accum_query_balances_and_turnovers(
    conn: &Connection,
    org_id: &str,
    query: &AccumulationTurnoverQuery,
) -> Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails> {
    let opening = accum_fold_balances(
        conn,
        org_id,
        &query.register_key,
        None,
        Some(query.from_date),
    )?;
    let closing =
        accum_fold_balances(conn, org_id, &query.register_key, Some(query.to_date), None)?;
    let turnovers = accum_query_turnovers(conn, org_id, query)?;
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
        let k = dim_key(&t.dimensions);
        let e = rows
            .entry(k)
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

// -----------------------------------------------------------------------------
// Info Register, Calculation Register, Settings, Outbox
// -----------------------------------------------------------------------------

pub(crate) fn info_write(
    conn: &Connection,
    org_id: &str,
    write: &InfoRegisterWrite,
) -> Result<InfoRegisterEntry, ProblemDetails> {
    let dims_j = dim_key(&write.dimensions);
    let vals_j = serde_json::to_string(&write.values).map_err(|e| db_err(e.to_string()))?;
    conn.execute(
        "INSERT INTO sdk_info_register (org_id, register_key, valid_from, dimensions_json, values_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            org_id,
            write.register_key,
            write.valid_from.to_string(),
            dims_j,
            vals_j,
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;
    let seq = conn.last_insert_rowid();
    Ok(InfoRegisterEntry {
        register_key: write.register_key.clone(),
        valid_from: write.valid_from,
        known_at_ms: seq,
        dimensions: write.dimensions.clone(),
        values: write.values.clone(),
    })
}

pub(crate) fn info_load_all(
    conn: &Connection,
    org_id: &str,
    query: &InfoRegisterQuery,
    filter_as_of: Option<BusinessDate>,
) -> Result<Vec<InfoRegisterEntry>, ProblemDetails> {
    let mut stmt = conn
        .prepare(
            "SELECT seq, valid_from, dimensions_json, values_json
             FROM sdk_info_register
             WHERE org_id = ?1 AND register_key = ?2
             ORDER BY valid_from ASC, seq ASC",
        )
        .map_err(|e| db_err(e.to_string()))?;
    let rows: Vec<(i64, String, String, String)> = stmt
        .query_map(params![org_id, query.register_key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(|e| db_err(e.to_string()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| db_err(e.to_string()))?;
    let mut out = Vec::new();
    for (seq, vf_s, dims_j, vals_j) in rows {
        let vf = parse_date(&vf_s)?;
        if let Some(lim) = filter_as_of
            && vf > lim
        {
            continue;
        }
        let dims: BTreeMap<String, String> =
            serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?;
        if !matches_filter(&dims, &query.dimension_filter) {
            continue;
        }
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

pub(crate) fn calc_write(
    conn: &Connection,
    org_id: &str,
    rec: &CalculationRegisterRecord,
) -> Result<CalculationRegisterRecord, ProblemDetails> {
    let dims_j = dim_key(&rec.dimensions);
    conn.execute(
        "INSERT INTO sdk_calc_register
            (org_id, record_id, register_key, source_document_id, calc_kind,
             action_period_start, action_period_end, base_period_start, base_period_end,
             is_reversal, dimensions_json, amount_minor, currency)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            org_id,
            rec.record_id,
            rec.register_key,
            rec.source_document_id.as_str(),
            rec.calc_kind,
            rec.action_period_start.to_string(),
            rec.action_period_end.to_string(),
            rec.base_period_start.map(|d| d.to_string()),
            rec.base_period_end.map(|d| d.to_string()),
            i64::from(rec.is_reversal),
            dims_j,
            rec.amount.minor,
            rec.amount.currency.as_str(),
        ],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(rec.clone())
}

pub(crate) fn settings_get(
    conn: &Connection,
    org_id: &str,
    key: &str,
) -> Result<Option<SettingRecord>, ProblemDetails> {
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT value_json, version, updated_at_ms FROM sdk_settings
             WHERE org_id = ?1 AND setting_key = ?2",
            params![org_id, key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| db_err(e.to_string()))?;
    match row {
        None => Ok(None),
        Some((vj, ver, ts)) => Ok(Some(SettingRecord {
            key: key.to_owned(),
            value: serde_json::from_str(&vj).map_err(|e| db_err(e.to_string()))?,
            version: u64::try_from(ver).unwrap_or(0),
            write_ability: None,
            updated_at_ms: ts,
        })),
    }
}

pub(crate) fn settings_set(
    conn: &Connection,
    org_id: &str,
    key: &str,
    value: &Value,
    expected_version: Option<u64>,
    now_ms: i64,
) -> Result<SettingRecord, ProblemDetails> {
    let current_ver = settings_get(conn, org_id, key)?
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
    conn.execute(
        "INSERT INTO sdk_settings (org_id, setting_key, value_json, version, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(org_id, setting_key) DO UPDATE SET
            value_json = excluded.value_json,
            version = excluded.version,
            updated_at_ms = excluded.updated_at_ms",
        params![org_id, key, vj, ver_i64, now_ms],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(SettingRecord {
        key: key.to_owned(),
        value: value.clone(),
        version: next_ver,
        write_ability: None,
        updated_at_ms: now_ms,
    })
}

pub(crate) fn outbox_enqueue(
    conn: &Connection,
    org_id: &str,
    event: &EventEnvelope,
) -> Result<String, ProblemDetails> {
    let outbox_id = format!("obx_{}", event.meta.event_id.as_str());
    let event_json = serde_json::to_string(event).map_err(|e| db_err(e.to_string()))?;
    conn.execute(
        "INSERT OR IGNORE INTO sdk_outbox
            (outbox_id, org_id, event_json, status, attempt_count, fencing_token,
             lease_owner, lease_until_ms, next_attempt_at_ms, last_error)
         VALUES (?1, ?2, ?3, 'pending', 0, 0, NULL, 0, 0, NULL)",
        params![outbox_id, org_id, event_json],
    )
    .map_err(|e| db_err(e.to_string()))?;
    Ok(outbox_id)
}
