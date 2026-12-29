//! Persistent SQLite atomic transaction manager implementing [`DomainTxManagerPort`].

use aifina_sdk_domain::{DomainTxManagerPort, DomainTxReceipt, PostingTransaction};
use erp_sdk_core::{EventEnvelope, ProblemDetails, TenantCtx};
use erp_sdk_ports::BoxFuture;
use rusqlite::{Connection, TransactionBehavior, params};

use super::accounting::{
    post_journal_conn, record_deltas_conn, reverse_deltas_conn, reverse_journal_conn,
    write_calc_conn, write_info_conn,
};
use super::documents::{
    link_documents_conn, record_derivation_conn, save_draft_conn, transition_status_conn,
};
use super::{SqliteSdkStore, json_err, sql_err};

pub(crate) fn enqueue_outbox_conn(
    conn: &Connection,
    org_id: &str,
    event: &EventEnvelope,
) -> Result<String, ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_outbox_events (org_id, event_id, event_type, envelope_json)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            org_id,
            event.meta.event_id.as_str(),
            event.meta.event_type,
            serde_json::to_string(event).map_err(json_err)?,
        ],
    )
    .map_err(sql_err)?;
    Ok(event.meta.event_id.to_string())
}

impl DomainTxManagerPort for SqliteSdkStore {
    fn commit_atomic<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        tx_bundle: PostingTransaction,
    ) -> BoxFuture<'a, Result<DomainTxReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sql_err)?;
            let oid = ctx.org_id.as_str();
            let mut receipt = DomainTxReceipt::default();

            if let Some(draft) = tx_bundle.upsert_document {
                receipt.document = Some(save_draft_conn(&tx, oid, draft)?);
            }
            if let Some((doc_id, next_status)) = tx_bundle.transition_status {
                receipt.document = Some(transition_status_conn(&tx, oid, &doc_id, next_status)?);
            }
            if let Some((idem_key, doc_id, eco_date, legs)) = tx_bundle.journal_posting {
                let jr = post_journal_conn(
                    &tx,
                    oid,
                    aifina_sdk_domain::JournalPostRequest {
                        idempotency_key: idem_key,
                        source_document_id: doc_id,
                        economic_date: eco_date,
                        legs,
                    },
                    None,
                )?;
                receipt.journal_entry_id = Some(jr.journal_entry_id);
            }
            if let Some((jid, rev_date, idem_key)) = tx_bundle.journal_reversal {
                let jr = reverse_journal_conn(&tx, oid, &jid, rev_date, &idem_key)?;
                receipt.journal_entry_id = Some(jr.journal_entry_id);
            }
            for (doc_id, eco_date, deltas) in tx_bundle.accumulation_deltas {
                record_deltas_conn(&tx, oid, &doc_id, eco_date, deltas)?;
                receipt.accumulation_batches += 1;
            }
            for (doc_id, rev_date) in tx_bundle.accumulation_reversals {
                reverse_deltas_conn(&tx, oid, &doc_id, rev_date)?;
            }
            for info in tx_bundle.info_writes {
                write_info_conn(&tx, oid, info)?;
                receipt.info_written += 1;
            }
            for calc in tx_bundle.calculation_writes {
                write_calc_conn(&tx, oid, &calc)?;
                receipt.calculations_written += 1;
            }
            for link in tx_bundle.document_links {
                link_documents_conn(&tx, oid, &link)?;
            }
            for dlink in tx_bundle.derivation_links {
                record_derivation_conn(&tx, oid, &dlink)?;
            }
            for ev in tx_bundle.outbox_events {
                enqueue_outbox_conn(&tx, oid, &ev)?;
                receipt.outbox_enqueued += 1;
            }

            tx.commit().map_err(sql_err)?;
            Ok(receipt)
        })
    }
}
