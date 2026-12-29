//! Persistent SQLite implementations of `DocumentStorePort` and `DocumentDerivationPort`.

use aifina_sdk_domain::ids::JournalEntryId;
use aifina_sdk_domain::{
    DocumentDerivationLink, DocumentDerivationPort, DocumentDraft, DocumentLinkRecord,
    DocumentQuery, DocumentRecord, DocumentStorePort,
};
use aifina_sdk_workflow::DocumentStatus;
use erp_sdk_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PageResponse, PartyId, PrefixedUlid,
    ProblemDetails, TenantCtx,
};
use erp_sdk_ports::BoxFuture;
use rusqlite::{Connection, OptionalExtension, params};

use super::{SqliteSdkStore, json_err, next_seq, paginate, sql_err};

fn to_sql_conv(e: impl ToString) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::other(e.to_string())),
    )
}

fn parse_doc_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DocumentRecord> {
    let id_s: String = r.get(0)?;
    let date_s: String = r.get(3)?;
    let status_s: String = r.get(4)?;
    let party_s: Option<String> = r.get(5)?;
    let cur_s: String = r.get(6)?;
    let total_minor: i64 = r.get(7)?;
    let header_s: String = r.get(9)?;
    let lines_s: String = r.get(10)?;
    let version: i64 = r.get(11)?;

    let currency = CurrencyCode::parse(&cur_s).map_err(to_sql_conv)?;
    let party_id = match party_s {
        Some(s) => Some(PartyId::parse(&s).map_err(to_sql_conv)?),
        None => None,
    };
    Ok(DocumentRecord {
        id: DocumentId::parse(&id_s).map_err(to_sql_conv)?,
        doc_kind: r.get(1)?,
        number: r.get(2)?,
        economic_date: BusinessDate::parse(&date_s).map_err(to_sql_conv)?,
        status: serde_json::from_str(&status_s).map_err(to_sql_conv)?,
        party_id,
        currency,
        total: Money::new(total_minor, currency).map_err(to_sql_conv)?,
        required_capability: r.get(8)?,
        header: serde_json::from_str(&header_s).map_err(to_sql_conv)?,
        lines: serde_json::from_str(&lines_s).map_err(to_sql_conv)?,
        version: u32::try_from(version).unwrap_or(1),
    })
}

pub(crate) fn get_document_conn(
    conn: &Connection,
    org_id: &str,
    id: &DocumentId,
) -> Result<Option<DocumentRecord>, ProblemDetails> {
    conn.query_row(
        "SELECT doc_id, doc_kind, number, economic_date, status_json, party_id,
                currency, total_minor, required_capability, header_json, lines_json, version
         FROM sdk_documents WHERE org_id = ?1 AND doc_id = ?2",
        params![org_id, id.as_str()],
        parse_doc_row,
    )
    .optional()
    .map_err(sql_err)
}

pub(crate) fn save_draft_conn(
    conn: &Connection,
    org_id: &str,
    draft: DocumentDraft,
) -> Result<DocumentRecord, ProblemDetails> {
    let seq = next_seq(conn, "doc")?;
    let doc_id = draft
        .id
        .unwrap_or_else(|| DocumentId::from_parts(1_700_000_000_000, 0, seq));
    let (number, version) = match get_document_conn(conn, org_id, &doc_id)? {
        Some(prev) => {
            if prev.status != DocumentStatus::Draft {
                return Err(ProblemDetails::from_code(
                    "aifina.workflow.illegal_transition",
                    "only Draft documents can be edited",
                )
                .with_status(409));
            }
            let next_v = prev.version.checked_add(1).ok_or_else(|| {
                ProblemDetails::from_code("aifina.doc.version_overflow", "version overflow")
            })?;
            (prev.number, next_v)
        }
        None => (format!("DOC-{seq:06}"), 1),
    };
    let rec = DocumentRecord {
        id: doc_id,
        doc_kind: draft.doc_kind,
        number,
        economic_date: draft.economic_date,
        status: DocumentStatus::Draft,
        party_id: draft.party_id,
        currency: draft.currency,
        total: draft.total,
        required_capability: draft.required_capability,
        header: draft.header,
        lines: draft.lines,
        version,
    };
    conn.execute(
        "INSERT INTO sdk_documents (
            org_id, doc_id, doc_kind, number, economic_date, status_json, party_id,
            currency, total_minor, required_capability, header_json, lines_json, version
         ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
         ON CONFLICT(org_id, doc_id) DO UPDATE SET
            doc_kind = excluded.doc_kind,
            number = excluded.number,
            economic_date = excluded.economic_date,
            status_json = excluded.status_json,
            party_id = excluded.party_id,
            currency = excluded.currency,
            total_minor = excluded.total_minor,
            required_capability = excluded.required_capability,
            header_json = excluded.header_json,
            lines_json = excluded.lines_json,
            version = excluded.version",
        params![
            org_id,
            rec.id.as_str(),
            rec.doc_kind,
            rec.number,
            rec.economic_date.to_string(),
            serde_json::to_string(&rec.status).map_err(json_err)?,
            rec.party_id.as_ref().map(PartyId::as_str),
            rec.currency.as_str(),
            rec.total.minor,
            rec.required_capability,
            serde_json::to_string(&rec.header).map_err(json_err)?,
            serde_json::to_string(&rec.lines).map_err(json_err)?,
            i64::from(rec.version),
        ],
    )
    .map_err(sql_err)?;
    Ok(rec)
}

pub(crate) fn transition_status_conn(
    conn: &Connection,
    org_id: &str,
    id: &DocumentId,
    next_status: DocumentStatus,
) -> Result<DocumentRecord, ProblemDetails> {
    let mut doc = get_document_conn(conn, org_id, id)?.ok_or_else(|| {
        ProblemDetails::from_code("aifina.document.not_found", "document not found").with_status(404)
    })?;
    doc.status = doc.status.transition_to(next_status)?;
    doc.version = doc.version.checked_add(1).ok_or_else(|| {
        ProblemDetails::from_code("aifina.doc.version_overflow", "version overflow")
    })?;
    conn.execute(
        "UPDATE sdk_documents SET status_json = ?1, version = ?2 WHERE org_id = ?3 AND doc_id = ?4",
        params![
            serde_json::to_string(&doc.status).map_err(json_err)?,
            i64::from(doc.version),
            org_id,
            id.as_str(),
        ],
    )
    .map_err(sql_err)?;
    Ok(doc)
}

pub(crate) fn link_documents_conn(
    conn: &Connection,
    org_id: &str,
    link: &DocumentLinkRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_document_links (org_id, source_id, link_name, target_entity, target_id)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            org_id,
            link.source_id.as_str(),
            link.link_name,
            link.target_entity,
            link.target_id.as_str(),
        ],
    )
    .map_err(sql_err)?;
    Ok(())
}

pub(crate) fn record_derivation_conn(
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
    .map_err(sql_err)?;
    Ok(())
}

impl DocumentStorePort for SqliteSdkStore {
    fn get_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            get_document_conn(&conn, ctx.org_id.as_str(), id)
        })
    }

    fn save_draft<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: DocumentDraft,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            save_draft_conn(&conn, ctx.org_id.as_str(), draft)
        })
    }

    fn transition_status<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
        next_status: DocumentStatus,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            transition_status_conn(&conn, ctx.org_id.as_str(), id, next_status)
        })
    }

    fn query_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: DocumentQuery,
    ) -> BoxFuture<'a, Result<PageResponse<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT doc_id, doc_kind, number, economic_date, status_json, party_id,
                            currency, total_minor, required_capability, header_json, lines_json, version
                     FROM sdk_documents WHERE org_id = ?1 ORDER BY economic_date ASC, doc_id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str()], parse_doc_row)
                .map_err(sql_err)?;
            let mut hits = Vec::new();
            for row in rows {
                let d = row.map_err(sql_err)?;
                if query.doc_kind.as_deref().is_none_or(|k| d.doc_kind == k)
                    && query.status.is_none_or(|s| d.status == s)
                    && query.from_date.is_none_or(|f| d.economic_date >= f)
                    && query.to_date.is_none_or(|t| d.economic_date <= t)
                    && query
                        .party_id
                        .as_ref()
                        .is_none_or(|p| d.party_id.as_ref() == Some(p))
                {
                    hits.push(d);
                }
            }
            Ok(paginate(hits, query.page.limit))
        })
    }

    fn link_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentLinkRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            link_documents_conn(&conn, ctx.org_id.as_str(), &link)
        })
    }

    fn list_links<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentLinkRecord>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT source_id, link_name, target_entity, target_id
                     FROM sdk_document_links WHERE org_id = ?1 AND source_id = ?2 ORDER BY id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str(), source_id.as_str()], |r| {
                    let s_id: String = r.get(0)?;
                    let t_id: String = r.get(3)?;
                    Ok(DocumentLinkRecord {
                        source_id: DocumentId::parse(&s_id).map_err(to_sql_conv)?,
                        link_name: r.get(1)?,
                        target_entity: r.get(2)?,
                        target_id: PrefixedUlid::parse(&t_id).map_err(to_sql_conv)?,
                    })
                })
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn archive_draft<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let oid = ctx.org_id.as_str();
            let doc = get_document_conn(&conn, oid, id)?.ok_or_else(|| {
                ProblemDetails::from_code("aifina.document.not_found", "document not found")
                    .with_status(404)
            })?;
            if doc.status != DocumentStatus::Draft {
                return Err(ProblemDetails::from_code(
                    "aifina.document.referenced",
                    "cannot archive non-draft document",
                )
                .with_status(409));
            }
            let link_cnt: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sdk_document_links
                     WHERE org_id = ?1 AND (source_id = ?2 OR target_id = ?2)",
                    params![oid, id.as_str()],
                    |r| r.get(0),
                )
                .map_err(sql_err)?;
            let deriv_cnt: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sdk_document_derivations
                     WHERE org_id = ?1 AND (parent_doc_id = ?2 OR child_doc_id = ?2)",
                    params![oid, id.as_str()],
                    |r| r.get(0),
                )
                .map_err(sql_err)?;
            if link_cnt > 0 || deriv_cnt > 0 {
                return Err(ProblemDetails::from_code(
                    "aifina.document.referenced",
                    "cannot archive document referenced by links or derivations",
                )
                .with_status(409));
            }
            conn.execute(
                "DELETE FROM sdk_documents WHERE org_id = ?1 AND doc_id = ?2",
                params![oid, id.as_str()],
            )
            .map_err(sql_err)?;
            Ok(())
        })
    }
}

fn parse_deriv_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<DocumentDerivationLink> {
    let p_s: String = r.get(0)?;
    let c_s: String = r.get(1)?;
    Ok(DocumentDerivationLink {
        parent_doc_id: DocumentId::parse(&p_s).map_err(to_sql_conv)?,
        child_doc_id: DocumentId::parse(&c_s).map_err(to_sql_conv)?,
        relation: r.get(2)?,
        target_ref: r.get(3)?,
    })
}

impl DocumentDerivationPort for SqliteSdkStore {
    fn record_derivation<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentDerivationLink,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            record_derivation_conn(&conn, ctx.org_id.as_str(), &link)
        })
    }

    fn list_children<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        parent_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT parent_doc_id, child_doc_id, relation, target_ref
                     FROM sdk_document_derivations
                     WHERE org_id = ?1 AND parent_doc_id = ?2 ORDER BY id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str(), parent_doc_id.as_str()], parse_deriv_row)
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn list_parents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        child_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT parent_doc_id, child_doc_id, relation, target_ref
                     FROM sdk_document_derivations
                     WHERE org_id = ?1 AND child_doc_id = ?2 ORDER BY id ASC",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![ctx.org_id.as_str(), child_doc_id.as_str()], parse_deriv_row)
                .map_err(sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(sql_err)?);
            }
            Ok(out)
        })
    }

    fn find_journal_for_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        document_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<JournalEntryId>, ProblemDetails>> {
        Box::pin(async move {
            let conn = self.lock_conn()?;
            let jref: Option<String> = conn
                .query_row(
                    "SELECT target_ref FROM sdk_document_derivations
                     WHERE org_id = ?1 AND parent_doc_id = ?2 AND relation = 'journal_entry'
                       AND target_ref IS NOT NULL
                     ORDER BY id DESC LIMIT 1",
                    params![ctx.org_id.as_str(), document_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_err)?;
            match jref {
                Some(s) => Ok(Some(JournalEntryId::parse(&s).map_err(|e| {
                    ProblemDetails::from_code("aifina.infra.id_parse", e.to_string())
                })?)),
                None => Ok(None),
            }
        })
    }
}
