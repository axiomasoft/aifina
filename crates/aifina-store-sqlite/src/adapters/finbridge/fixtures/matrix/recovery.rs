use super::*;
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    async fn concurrent_delivery(&mut self, proof: Value) -> Result {
        let start = Barrier::new(2);
        let worker = async || {
            start.wait().await;
            self.command(INGEST, proof.clone()).await
        };
        let (a, b) = timeout(Duration::from_secs(90), async {
            tokio::join!(worker(), worker())
        })
        .await
        .map_err(|_| format!("duplicate delivery at cursor {} timed out", self.after + 1))?;
        let (a, b) = (a?, b?);
        assert_ne!(a.idempotency_replayed, b.idempotency_replayed);
        assert_eq!(a.cmd_receipt_id, b.cmd_receipt_id);
        for r in [a, b] {
            assert_eq!(r.status_code, if D::PG { 201 } else { 200 });
            assert_eq!(r.data["outcome"], "POSTED");
        }
        self.after += 1;
        self.version += 1;
        Ok(())
    }

    pub(super) async fn interrupt(&mut self) -> Result {
        self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        let child = self.fact(7, |f| f["money"]["amount"] = json!("0.01"));
        self.deliver(&child, "QUARANTINED").await?;
        let payment = self.fact(0, |f| f["money"]["amount"] = json!("0.01"));
        self.post(payment, &[("51", "62.02", 1)]).await?;
        self.prior_invoice().await?;
        for i in 4..=49 {
            let item = self.fact(7, |f| {
                change_identity(f, &format!("exp_01JEF964K6L7M8N9P0Q1R2S3{i:02}"));
                f["money"]["amount"] = json!("0.01");
            });
            if i % 10 == 0 {
                self.concurrent_delivery(item).await?;
            } else {
                self.deliver(&item, "POSTED").await?;
            }
        }
        assert_eq!(
            self.save(self.checkpoint(4, 47, 0)?).await?["outcome"],
            "VERIFIED"
        );
        owner(self.bus,&self.owner,"ledger.period.soft_close",json!({"periodDate":"2025-12-31","bookCode":"RSBU","expectedEpoch":1,"reason":"year complete"})).await?;
        self.svc.revoke();
        let err = self
            .svc
            .authorize_delivery(&self.ctx)
            .err()
            .ok_or("expected refusal")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );
        self.pending().await
    }

    async fn pending(&self) -> Result {
        let prefix = self.svc.prefix(self.read, &self.ctx).await?;
        assert_eq!(
            (prefix.processed, prefix.pending, prefix.confirmed),
            (49, 49, 0)
        );
        self.db.expect("SELECT cursor_seq||'/'||quarantine_reason_code FROM finbridge_quarantine WHERE status='OPEN'",&["1/MISSING_ORIGINAL_FACT_REF"]).await?;
        self.db.expect("SELECT lock_status||'/'||lock_epoch FROM fin_period_lock WHERE period_id='2025-12' AND book_code='RSBU'",&["SOFT_CLOSED/2"]).await
    }

    pub(super) async fn resume_pending(&mut self) -> Result {
        self.pending().await?;
        self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        self.after = 49;
        self.version = 49;
        let opening = self.inspect(json!({})).await?;
        let id = opening["openings"][0]["id"]
            .as_str()
            .ok_or("lost opening")?;

        let err = self
            .hard_close()
            .await
            .err()
            .ok_or("closed over missing parent")?;
        super::controls::refusal(err, "finbridge_quarantine_non_empty")?;
        let replay = self
            .command(
                REPLAY,
                json!({"opening":id,"attempt":CommandReceiptId::generate()}),
            )
            .await?;
        assert_eq!(replay.data["outcome"], "POSTED");
        self.version += 1;
        super::controls::refusal(
            self.hard_close()
                .await
                .err()
                .ok_or("closed on pre-replay proof")?,
            "SUBLEDGER_SYNC_STALE",
        )?;
        assert_eq!(
            self.save(self.checkpoint(4, 48, 0)?).await?["outcome"],
            "VERIFIED"
        );
        let (ack, closed) = timeout(Duration::from_secs(90), async {
            tokio::join!(self.confirm_processed_prefix(), self.hard_close())
        })
        .await
        .map_err(|_| "ACK 49 and hard close timed out")?;
        ack?;
        closed?;
        self.committed_prefix(
            49,
            &[
                "finbridge.confirm_ack/1",
                "finbridge.ingest/49",
                "finbridge.replay/1",
            ],
        )
        .await?;
        let invoice = self
            .db
            .rows(
                "SELECT source_fact_ref FROM finbridge_inbox_fact WHERE fact_kind='invoice.issued'",
            )
            .await?;
        let credit = self.fact(3, |f| {
            change_identity(f, "cn_01JEF960K6L7M8N9P0Q1R2S3T6");
            f["originalFactRef"] = json!(invoice[0]);
            f["money"]["amount"] = json!("0.02");
            f["externalLegalDocId"] = json!("9007199254741301");
            f["taxContext"]["vatRateCode"] = json!("VAT_20_ARCHIVE_2025");
        });
        let old = self.checkpoint(4, 48, 0)?;
        let (applied, racing) = tokio::join!(self.command(INGEST, credit.clone()), self.save(old));
        assert_eq!(applied?.data["outcome"], "POSTED");
        super::controls::race(racing);
        assert!(
            self.command(INGEST, credit.clone())
                .await?
                .idempotency_replayed
        );
        self.after = 50;
        self.version = 51;
        let cn = source(&credit);
        self.postings(&cn, &[("91.02", "62.01", 2), ("68.02", "91.01", 1)])
            .await?;
        self.credit_register(
            &cn,
            &invoice[0],
            "20",
            "CN-20/SHIP-20/2/1/1/1/2026-Q2/2026-04-06",
        )
        .await?;
        assert_eq!(
            self.save(self.checkpoint(2, 48, 0)?).await?["outcome"],
            "VERIFIED"
        );
        self.confirm_processed_prefix().await?;
        self.committed_prefix(
            50,
            &[
                "finbridge.confirm_ack/2",
                "finbridge.ingest/50",
                "finbridge.replay/1",
            ],
        )
        .await?;
        self.db.expect("SELECT count(*)||'/'||count(DISTINCT source_fact_ref)||'/'||count(DISTINCT posting_group_id) FROM finbridge_inbox_fact WHERE processing_state='POSTED_GL'",&["50/50/50"]).await?;
        self.db
            .expect(
                "SELECT outcome||'/'||count(*) FROM finbridge_delivery GROUP BY outcome ORDER BY 1",
                &["POSTED/49", "QUARANTINED/1"],
            )
            .await?;
        self.db.expect("SELECT status||'/'||resolved_cursor||'/'||resolved_version FROM finbridge_quarantine",&["REPLAYED_RESOLVED/49/50"]).await?;
        self.db.expect("SELECT processed_cursor||'/'||effect_version||'/'||pending_ack_cursor||'/'||confirmed_ack_cursor FROM finbridge_stream WHERE ack_receipt_jcs IS NOT NULL",&["50/51/50/50"]).await?;
        self.db.expect("SELECT lock_status||'/'||lock_epoch FROM fin_period_lock WHERE period_id='2025-12' AND book_code='RSBU'",&["HARD_CLOSED/3"]).await
    }
}

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn committed_prefix(&self, cursor: i64, expected: &[&str]) -> Result {
        let table = if D::PG {
            "cmd_receipt"
        } else {
            "local_cmd_receipt"
        };
        let committed = if D::PG {
            "status='COMPLETED' AND status_code=201"
        } else {
            "committed_at_utc_ms>0 AND result_jcs IS NOT NULL"
        };
        self.db
            .expect(
                &format!(
                    "SELECT command_type||'/'||count(DISTINCT idempotency_key)
            FROM {table} WHERE org_id='{}' AND {committed} AND command_type IN
            ('finbridge.ingest','finbridge.confirm_ack','finbridge.recognize','finbridge.replay')
            GROUP BY command_type ORDER BY 1",
                    self.ctx.org_id
                ),
                expected,
            )
            .await?;
        let rows = self
            .db
            .rows(&format!(
                "SELECT ack_receipt_jcs FROM finbridge_stream WHERE org_id='{}' AND tenant_id='{}'
            AND processed_cursor={cursor} AND confirmed_ack_cursor={cursor}",
                self.ctx.org_id, self.ctx.tenant_id
            ))
            .await?;
        let [row] = rows.as_slice() else {
            return Err("missing confirmed prefix".into());
        };
        let receipt: Value = serde_json::from_str(row)?;
        assert_eq!(receipt["cursor"], cursor.to_string());
        self.svc.source.verify_ack(
            cursor,
            receipt["body"]
                .as_str()
                .ok_or("missing ACK body")?
                .as_bytes(),
            receipt["signature"]
                .as_str()
                .ok_or("missing ACK signature")?,
        )?;
        Ok(())
    }
}
