//! Signed accounting assertions shared by the PostgreSQL and native buses.
use super::{Case, Database, Result, facts::*, service};
use crate::adapters::finbridge::service::{INGEST, RECOGNIZE, REPLAY, Service};
pub use aifina_bridges::finbridge::fixtures::OSNO_CASES;
use aifina_bridges::finbridge::fixtures::{AccountingSetup, owner};
use aifina_core::{
    ActorKind, CommandReceiptId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::sync::Arc;
mod annual;
mod controls;
mod recovery;
pub use annual::{Exercise, annual};
mod checkpoint;
mod credit;
mod evidence;
mod facts;

struct Matrix<'a, D, F> {
    setup: &'a F,
    db: &'a D,
    bus: &'a dyn CommandBus,
    read: &'a dyn SemanticQuery,
    ctx: TenantCtx,
    owner: TenantCtx,
    svc: Arc<Service>,
    key: SigningKey,
    after: i64,
    version: i64,
}

/// Run the signed accounting case through the supplied application ports.
pub async fn exercise<D: Database, F: AccountingSetup>(
    setup: &F,
    db: &D,
    bus: &dyn CommandBus,
    read: &dyn SemanticQuery,
    ctx: TenantCtx,
    case: Case,
) -> Result {
    let signed_at = jiff::Timestamp::now().as_second();
    let original_pack = setup.seed(db, bus, &ctx, case, signed_at).await?;
    let mut m = bind(setup, db, bus, read, ctx, case)?;
    if case == Case::Checkpoint {
        return m.checkpoint_close().await;
    }
    if case == Case::ClosedQuarter {
        return m.closed_quarter(signed_at, &original_pack).await;
    }
    m.admission().await?;
    m.settlements().await?;
    m.conflicts().await?;
    m.maximum().await?;
    if case == Case::Usn {
        m.partial_recognition(signed_at, &original_pack).await?;
    } else {
        m.historical().await?;
    }
    m.confirm_processed_prefix().await
}

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    fn fact(&self, index: usize, edit: impl FnOnce(&mut Value)) -> Value {
        signed_fact(&self.key, self.after, index, |f| {
            f["cursorSeq"] = json!((self.after + 1).to_string());
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            edit(f);
        })
    }
    async fn command(
        &self,
        op: &str,
        payload: Value,
    ) -> std::result::Result<aifina_ports::CommandReceipt, aifina_core::ProblemDetails> {
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        self.svc.dispatch(self.bus, &ctx, op, payload).await
    }
    async fn inspect(&self, filters: Value) -> Result<Value> {
        Ok(self.svc.inspect(self.read, &self.ctx, filters).await?.data)
    }
    async fn confirm_processed_prefix(&self) -> Result {
        use crate::adapters::finbridge::service::CONFIRM;
        let mut receipt = json!(self.svc.source.ack_receipt_envelope());
        receipt["ackedCursorSeq"] = json!(self.after.to_string());
        let signed = signed_payload(&self.key, 0, &receipt);
        let proof =
            json!({"cursor":self.after,"body":signed["body"],"signature":signed["signature"]});
        let first = self.command(CONFIRM, proof.clone()).await?;
        assert_eq!(first.data["outcome"], "CONFIRMED");
        assert!(
            self.command(CONFIRM, proof.clone())
                .await?
                .idempotency_replayed
        );
        let (table, id) = if D::PG {
            ("cmd_receipt", "id")
        } else {
            ("local_cmd_receipt", "cmd_receipt_id")
        };
        let keys = self
            .db
            .rows(&format!(
                "SELECT idempotency_key FROM {table} WHERE {id}='{}' AND org_id='{}'",
                first.cmd_receipt_id, self.ctx.org_id
            ))
            .await?;
        let [key] = keys.as_slice() else {
            return Err("missing scoped ACK receipt".into());
        };
        let forged = CommandEnvelope {
            command_key: CONFIRM.into(),
            idempotency_key: key.clone(),
            payload: proof,
        };
        assert_eq!(
            self.bus
                .dispatch(&self.ctx, forged)
                .await
                .err()
                .ok_or("expected the signed operation to be refused")?
                .status,
            403
        );
        assert_eq!(
            self.svc.prefix(self.read, &self.ctx).await?.confirmed,
            self.after
        );
        Ok(())
    }
    async fn conflicts(&mut self) -> Result {
        let cash = self.fact(0, |f| f["money"]["amount"] = json!("0.02"));
        let original = source(&cash);
        self.deliver(&cash, "QUARANTINED").await?;
        self.lot(&original, 1, 0, 0, 0).await?;
        self.db.expect(&format!("SELECT quarantine_reason_code FROM finbridge_quarantine WHERE status='OPEN' AND source_fact_ref='{original}'"), &["PAYLOAD_CONFLICT_SAME_FACT_REF"]).await?;
        let opaque = self.fact(0, |f| f["specRevision"] = json!("2027-02"));
        let mut alternate = opaque.clone();
        alternate["body"] = json!(format!(
            "{}\n",
            opaque["body"].as_str().ok_or("missing body")?
        ));
        let claims = tokio::join!(
            self.command(INGEST, opaque),
            self.command(INGEST, alternate)
        );
        let (winner, stale) = match claims {
            (Ok(r), Err(e)) | (Err(e), Ok(r)) => (r, e),
            results => {
                return Err(format!("expected exactly one accepted prefix: {results:?}").into());
            }
        };
        assert_eq!(winner.data["outcome"], "QUARANTINED");
        assert!(stale.detail.contains("stale delivered prefix"), "{stale:?}");
        self.after += 1;
        self.version += 1;
        let replay=self.command(REPLAY,json!({"opening":winner.data["aggregateId"],"attempt":CommandReceiptId::generate()})).await?;
        assert_eq!(replay.data["outcome"], "UNKNOWN_SCHEMA_VERSION");
        let mut other = service(&self.ctx, &self.key);
        Arc::get_mut(&mut other)
            .ok_or("new service already shared")?
            .source
            .subscriber_ref = "another-subscriber".into();
        assert!(
            other
                .inspect(self.read, &self.ctx, json!({"sourceFactRef":original}))
                .await?
                .data
                .is_null()
        );
        Ok(())
    }
    async fn deliver(&mut self, payload: &Value, outcome: &str) -> Result<String> {
        let body: Value = serde_json::from_str(payload["body"].as_str().ok_or("missing body")?)?;
        let cursor = body["cursorSeq"]
            .as_str()
            .ok_or("missing cursorSeq")?
            .parse()?;
        let receipt = self.command(INGEST, payload.clone()).await?;
        assert_eq!(receipt.data["outcome"], outcome, "{body}");
        assert!(!receipt.idempotency_replayed);
        let retry = self.command(INGEST, payload.clone()).await?;
        assert!(retry.idempotency_replayed);
        assert_eq!(retry.cmd_receipt_id, receipt.cmd_receipt_id);
        assert_eq!(retry.data["outcome"], receipt.data["outcome"]);
        assert_eq!(retry.data["aggregateId"], receipt.data["aggregateId"]);
        self.after = cursor;
        self.version += 1;
        let progress = self.inspect(json!({})).await?;
        assert_eq!(progress["processed"], self.after.to_string());
        assert_eq!(progress["pending"], progress["processed"]);
        assert_eq!(progress["confirmed"], "0");
        assert_eq!(progress["effectVersion"], self.version.to_string());
        let stored=self.db.rows(&format!("SELECT signature_evidence_jcs FROM finbridge_delivery WHERE cursor_seq={cursor} AND outcome='{outcome}' AND tenant_id='{}' AND org_id='{}'",self.ctx.tenant_id,self.ctx.org_id)).await?;
        assert_eq!(stored, [canonicalize_jcs_string(payload)?]);
        Ok(receipt.data["aggregateId"]
            .as_str()
            .ok_or("missing aggregateId")?
            .into())
    }

    async fn post(&mut self, payload: Value, pairs: &[(&str, &str, i64)]) -> Result<String> {
        let group = self.deliver(&payload, "POSTED").await?;
        let reference = source(&payload);
        self.db.expect(&format!("SELECT payload_jcs FROM finbridge_inbox_fact WHERE source_fact_ref='{reference}' AND processing_state='POSTED_GL' AND currency='RUB' AND cursor_seq={} AND posting_group_id='{group}'",self.after), &[payload["body"].as_str().ok_or("missing body")?]).await?;
        self.postings(&reference, pairs).await?;
        Ok(reference)
    }
    async fn replay_split(&mut self, reference: &str, replay: Value) -> Result {
        assert_eq!(source(&replay), reference);
        let cursor = self.after;
        let version = self.version;
        let cutoff = json!({"sourceFactRef":reference, "cursor":cursor, "effectVersion":version});
        let before = self.inspect(cutoff.clone()).await?["lines"].clone();
        let membership = format!(
            "SELECT m.posting_group_id FROM finbridge_inbox_fact f
            JOIN finbridge_fact_posting_group m USING (tenant_id,org_id,source_fact_ref)
            WHERE f.tenant_id='{}' AND f.org_id='{}' AND f.source_fact_ref='{reference}'
            AND f.cursor_seq={cursor} ORDER BY m.posting_group_id",
            self.ctx.tenant_id, self.ctx.org_id
        );
        let groups = self.db.rows(&membership).await?;
        assert_eq!(groups.len(), 2);
        assert_ne!(groups[0], groups[1]);
        let primary_sql = format!(
            "SELECT posting_group_id FROM finbridge_inbox_fact
            WHERE source_fact_ref='{reference}' AND cursor_seq={cursor}"
        );
        let primary = self.db.rows(&primary_sql).await?;
        assert_eq!(primary.len(), 1);
        assert!(groups.contains(&primary[0]));
        let mut visible: Vec<_> = before
            .as_array()
            .ok_or("missing posting lines")?
            .iter()
            .map(|line| {
                line["posting_group_id"]
                    .as_str()
                    .ok_or("missing posting group")
            })
            .collect::<std::result::Result<_, _>>()?;
        visible.sort_unstable();
        visible.dedup();
        assert_eq!(visible, groups);
        let accounting = self.accounting_state().await?;
        self.deliver(&replay, "DUPLICATE").await?;
        assert_eq!((self.after, self.version), (cursor + 1, version + 1));
        assert_eq!(self.accounting_state().await?, accounting);
        assert_eq!(self.db.rows(&primary_sql).await?, primary);
        assert_eq!(self.db.rows(&membership).await?, groups);
        assert_eq!(self.inspect(cutoff).await?["lines"], before);
        Ok(())
    }

    async fn postings(&self, reference: &str, pairs: &[(&str, &str, i64)]) -> Result {
        let sql = super::sql::EXPOSURE_PAIRS.replace("?1", &format!("'{reference}'"));
        let mut expected = Vec::new();
        for &(dr, cr, minor) in pairs {
            for (book, debit, credit) in
                [("RSBU", dr, cr), ("MGMT", management(dr)?, management(cr)?)]
            {
                expected.push(format!("{book}/{debit}/{credit}/{minor}"));
            }
        }
        expected.sort();
        let actual=self.db.rows(&format!("WITH pairs(book,dr,cr,n) AS ({sql}) SELECT book||'/'||dr||'/'||cr||'/'||n FROM pairs ORDER BY 1")).await?;
        assert_eq!(actual, expected, "journal of {reference}");
        let query = |cursor, version| json!({"sourceFactRef":reference,"cursor":cursor,"effectVersion":version});
        for (c, v) in [
            (self.after - 1, self.version),
            (self.after, self.version - 1),
        ] {
            assert_eq!(self.inspect(query(c, v)).await?["lines"], json!([]));
        }
        let page = self.inspect(query(self.after, self.version)).await?;
        let mut ids = Vec::new();
        for line in page["lines"].as_array().ok_or("missing posting lines")? {
            assert_eq!(line["cursor_seq"], self.after.to_string());
            ids.push(
                line["line_id"]
                    .as_str()
                    .ok_or("missing line_id")?
                    .to_owned(),
            );
        }
        ids.sort();
        let journal=self.db.rows(&format!("SELECT l.id FROM finbridge_fact_posting_group m JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id WHERE m.source_fact_ref='{reference}' ORDER BY l.id")).await?;
        assert_eq!(journal.len(), expected.len() * 2);
        assert_eq!(ids, journal);
        Ok(())
    }
}

fn management(account: &str) -> Result<&str> {
    Ok(match account {
        "51" => "M.CASH",
        "57.03" => "M.CASH_IN_TRANSIT",
        "62.01" | "76.02" => "M.AR",
        "62.02" => "M.ADV_IN",
        "76.09" => "M.AP",
        "76.АВ" => "M.VAT_REC",
        "68.02" => "M.VAT_PAY",
        "90.01.1" | "90.03" | "91.01" => "M.REV",
        "98.01" => "M.DEFERRED_REV",
        "91.02" => "M.OPEX",
        "007" | "000.OB" | "76.19" => account,
        _ => return Err(format!("missing expected account {account}").into()),
    })
}

fn bind<'a, D: Database, F: AccountingSetup>(
    setup: &'a F,
    db: &'a D,
    bus: &'a dyn CommandBus,
    read: &'a dyn SemanticQuery,
    mut ctx: TenantCtx,
    case: Case,
) -> Result<Matrix<'a, D, F>> {
    let owner = ctx.clone();
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let key = SigningKey::from_bytes(&[13; 32]);
    let mut svc = service(&ctx, &key);
    Arc::get_mut(&mut svc)
        .ok_or("new service already shared")?
        .simplified_tax = case == Case::Usn;
    Ok(Matrix {
        setup,
        db,
        bus,
        read,
        ctx,
        owner,
        key,
        svc,
        after: 0,
        version: 0,
    })
}
