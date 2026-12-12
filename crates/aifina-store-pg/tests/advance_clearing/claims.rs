use super::*;
use aifina_core::{JournalEntryId, OrgId, PrefixedUlid, TenantId};
use aifina_ports::{CommandBus, CommandEnvelope};
use aifina_store_pg::{
    PgStoreError, PgTx2Hook, TenantPrologueCtx, begin_write_tx, with_pg_tx_hook,
};
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

const STORAGE: &str = "aifina.finbridge.storage";

fn refusal(e: ProblemDetails, status: u16, code: &str, detail: &str) {
    let diagnostic = match e.detail.rsplit_once(" at line ") {
        Some((message, line)) if line.parse::<u32>().is_ok() => message,
        _ => &e.detail,
    };
    assert_eq!(
        (e.status, e.code.as_str(), diagnostic),
        (status, code, detail),
        "{e:?}"
    );
}

impl Clearing {
    fn competing(
        &self,
        after: i64,
        leg: usize,
        edit: impl FnOnce(&mut Value),
    ) -> TestResult<Value> {
        let payload = self.allocation(after, leg);
        let mut body: Value =
            serde_json::from_str(payload["body"].as_str().ok_or("missing signed body")?)?;
        body.as_object_mut().ok_or("invalid body")?.remove("digest");
        change_identity(&mut body, "alloc_01JEF962K6L7M8N9P0Q1R2S3V0");
        edit(&mut body);
        Ok(signed_fact(&self.key, after, 5, |f| *f = body))
    }

    pub(super) async fn reused_leg(&self) -> TestResult {
        let before = self.state(true).await?;
        let (unit, doc, buyer, contract, invoice, batch): (String, String, String, String, String, String) = sqlx::query_as(
            "SELECT t.filing_unit_id,j.document_id,i.party_id,i.contract_id,a.vat_invoice_id,b.id
             FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id
             JOIN fin_open_item i ON i.org_id=l.org_id AND i.id=l.open_item_id AND i.orig_amount_minor=1
             JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
             JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id
             JOIN tax_event t ON t.org_id=j.org_id AND t.source_doc_id=j.document_id
             WHERE b.batch_kind='CLEARING' AND l.leg_role='CREDIT_SETTLEMENT' AND t.idempotency_key=$1||':tax'")
             .bind(&self.shipment).fetch_one(&self.host.owner).await?;
        let cmd = CommandEnvelope {
            command_key: "ru.vat.advance.clear".into(),
            idempotency_key: "reused-settlement-leg".into(),
            payload: json!({"filingUnitId":unit,"sourceDocId":doc,"buyerPartyId":buyer,"contractId":contract,
                "shipmentSfNo":"DUPLICATE-SHIP","salesKvo":"01","advanceDeductionKvo":"22","allocationKey":"already-posted",
                "clearedAdvances":[{"advanceInvoiceId":invoice,"settlementBatchId":batch,"clearVat":{"minor":"0","currency":"RUB"}}]}),
        };
        let err = self
            .host
            .bus
            .dispatch(&self.host.ctx, cmd)
            .await
            .err()
            .ok_or("reused leg")?;
        refusal(
            err,
            409,
            "aifina.tax.duplicate_record",
            "FinBridge shipment already issued",
        );
        assert_eq!(self.state(true).await?, before);
        Ok(())
    }

    pub(super) async fn retry_refund(
        &self,
        after: i64,
        leg: usize,
    ) -> TestResult<CommandReceiptId> {
        let err = self
            .interrupt(
                self.refund(after, leg),
                "finbridge_inbox_fact",
                "IF EXISTS (SELECT FROM fin_settlement_batch b
               JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id
               WHERE j.org_id=NEW.org_id AND j.posting_group_id=NEW.posting_group_id)
             THEN RAISE EXCEPTION 'stop after refund clearing'; END IF",
            )
            .await?;
        refusal(
            err,
            500,
            "aifina.tax.storage_error",
            "error returned from database: stop after refund clearing",
        );
        self.send(self.refund(after, leg), "POSTED").await
    }

    async fn interrupt(
        &self,
        payload: Value,
        table: &str,
        action: &str,
    ) -> TestResult<ProblemDetails> {
        let before = self.state(true).await?;
        self.db().execute(&format!(
            "CREATE FUNCTION check_clearing() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN {action}; RETURN NEW; END $$;
             CREATE TRIGGER check_clearing BEFORE INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION check_clearing()"
        )).await?;
        let result = self.ingest(payload).await;
        self.db()
            .execute(&format!(
                "DROP TRIGGER check_clearing ON {table}; DROP FUNCTION check_clearing()"
            ))
            .await?;
        let err = result.err().ok_or("accepted interrupted clearing")?;
        assert_eq!(self.state(true).await?, before, "{table}");
        Ok(err)
    }
}

#[tokio::test]
async fn wrong_item_shipment_and_fabricated_vat_cannot_spend_the_cent() -> TestResult {
    let c = Clearing::shipped("invalid_claims").await?;
    let before = c.state(true).await?;
    for (field, wrong, detail) in [
        (
            "advancePaymentRefs",
            json!([c.shipment]),
            "referenced fact has no advance lot",
        ),
        (
            "externalLegalDocId",
            json!("9007199254741207"),
            "missing or ambiguous shipment obligation",
        ),
    ] {
        let payload = c.competing(10404, 0, |f| f[field] = wrong)?;
        let error = c
            .ingest(payload)
            .await
            .err()
            .ok_or("accepted invalid allocation")?;
        refusal(error, 500, STORAGE, detail);
        assert_eq!(c.state(true).await?, before);
    }
    // A real clearing entry is still not evidence of VAT for the gross-only leg.
    let err = c
        .interrupt(
            c.allocation(10404, 0),
            "fin_settlement_batch",
            "NEW.vat_deduction_entry_id := NEW.clearing_entry_id",
        )
        .await?;
    refusal(
        err,
        422,
        "aifina.tax.settlement_allocation_mismatch",
        "expected one scoped source",
    );
    c.allocate_zero().await?;
    Ok(())
}

#[tokio::test]
async fn deduction_and_receipt_roll_back_before_retry() -> TestResult {
    let c = Clearing::shipped("deduction_retry").await?;
    c.allocate_zero().await?;
    let error = c.interrupt(c.allocation(10405, 1), "finbridge_inbox_fact",
        "IF EXISTS (SELECT FROM ru_vat_purchase_book p
           JOIN fin_settlement_leg l ON l.org_id=p.org_id AND l.id=p.allocation_key
           JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id AND b.vat_deduction_entry_id=p.source_entry_id
           JOIN fin_entry_seal z ON z.org_id=p.org_id AND z.entry_id=p.source_entry_id
           WHERE p.org_id=NEW.org_id AND p.kvo_code='22' AND p.deductible_vat_minor=22)
         THEN RAISE EXCEPTION 'stop after sealed deduction'; END IF").await?;
    refusal(
        error,
        500,
        "aifina.tax.storage_error",
        "error returned from database: stop after sealed deduction",
    );
    c.debt(122).await?;
    let c = c.reopen().await?;
    let receipt = c.send(c.allocation(10405, 1), "POSTED").await?;
    c.replay(c.allocation(10405, 1), &receipt, "POSTED").await?;
    c.cleared().await
}

#[tokio::test]
async fn competing_terminal_allocations_serialize_and_cannot_overclear() -> TestResult {
    let c = Clearing::shipped("terminal_race").await?;
    c.allocate_zero().await?;
    // Keep the license clock stable so the second session reaches the business lock.
    let hwm = jiff::Timestamp::now().as_second() + 120;
    let pinned = sqlx::query(
        "SELECT axioma.lic_advance_clock_or_tamper(scope_key,$1,$1,FALSE,NULL,NULL)
         FROM public.lic_scope_state WHERE account_id=$2",
    )
    .bind(hwm)
    .bind(c.host.ctx.tenant_id.as_str())
    .execute(&c.host.owner)
    .await?;
    assert_eq!(pinned.rows_affected(), 1);
    let start = Arc::new(Barrier::new(2));
    let ready = Arc::clone(&start);
    let hold: PgTx2Hook =
        Arc::new(move |tx| {
            let ready = Arc::clone(&ready);
            Box::pin(async move {
                ready.wait().await;
                loop {
                    let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND locktype='advisory'
                       AND pid<>pg_backend_pid() AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))")
                    .fetch_one(tx.conn()).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
                    if waiting {
                        return Ok(());
                    }
                    tokio::task::yield_now().await;
                }
            })
        });
    let other = c.competing(10405, 1, |_| {})?;
    let winner = with_pg_tx_hook(hold, c.ingest(c.allocation(10405, 1)));
    let peer = async {
        start.wait().await;
        c.ingest(other).await
    };
    let (a, b) = timeout(Duration::from_secs(30), async {
        tokio::join!(winner, peer)
    })
    .await?;
    assert_eq!(a?.data["outcome"], "POSTED");
    refusal(
        b.err().ok_or("second terminal claim")?,
        500,
        STORAGE,
        "stale delivered prefix",
    );
    c.cleared().await?;
    let before = c.state(true).await?;
    let retry = c
        .ingest(c.competing(10406, 1, |_| {})?)
        .await
        .err()
        .ok_or("overclear")?;
    refusal(
        retry,
        500,
        STORAGE,
        "[422 aifina.ledger.invalid_telescopic_slice] invalid telescopic inputs: settle=122, open_amount=0, open_measure=0",
    );
    assert_eq!(c.state(true).await?, before);
    c.db()
        .expect(
            "SELECT status||'/'||(result_json::jsonb->>'outcome') FROM cmd_receipt
         WHERE command_type='finbridge.ingest' ORDER BY 1",
            &["COMPLETED/POSTED"; 5],
        )
        .await?;
    c.db().expect("SELECT processed_cursor||'/'||pending_ack_cursor||'/'||effect_version FROM finbridge_stream",&["10406/10406/5"]).await
}

#[tokio::test]
async fn batches_and_deductions_are_visible_only_in_the_bound_organization() -> TestResult {
    let c = Clearing::shipped("clearing_scope").await?;
    c.allocate_zero().await?;
    c.send(c.allocation(10405, 1), "POSTED").await?;
    let actor = c.actor();
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..actor.clone()
    };
    let other = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..actor.clone()
    };
    for ctx in [&sibling, &other] {
        metadata_database::seed_pg_org_and_accounts(
            &c.host.owner,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let c = c.reopen().await?;
    let policies: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_policies p ON c.relname=p.tablename
         WHERE c.relnamespace='public'::regnamespace AND p.schemaname='public' AND p.roles='{axioma_app}'
           AND current_setting('server_version_num')::int/10000=19
           AND c.relname IN ('fin_settlement_batch','fin_settlement_leg','finbridge_balance','ru_vat_purchase_book')
           AND c.relforcerowsecurity AND row_security_active(c.oid)
           AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
           AND has_table_privilege(c.oid,'UPDATE')=(c.relname='finbridge_balance')
         GROUP BY c.relname HAVING
           bool_or(permissive='RESTRICTIVE' AND cmd='ALL' AND qual LIKE '%current_org_id%' AND with_check=qual)
           AND (c.relname<>'finbridge_balance' OR bool_or(permissive='RESTRICTIVE' AND cmd='ALL'
             AND qual LIKE '%axioma.tenant_id%' AND with_check=qual))
           AND bool_or(permissive='PERMISSIVE' AND cmd='SELECT' AND qual LIKE '%current_actor_id%')
           AND bool_or(permissive='PERMISSIVE' AND cmd='INSERT' AND with_check LIKE '%current_active_persona%')
         ORDER BY 1").fetch_all(&c.host.runtime).await?;
    assert_eq!(
        policies,
        [
            "fin_settlement_batch",
            "fin_settlement_leg",
            "finbridge_balance",
            "ru_vat_purchase_book"
        ]
    );
    for (ctx, counts, state) in [
        (&actor, (2_i64, 4_i64, 1_i64, 2_i64), "23503"),
        (&sibling, (0, 0, 0, 0), "42501"),
        (&other, (0, 0, 0, 0), "42501"),
    ] {
        let mut tx = begin_write_tx(
            &c.host.runtime,
            &TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?,
        )
        .await?;
        let observed: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM fin_settlement_batch),(SELECT count(*) FROM fin_settlement_leg),
              (SELECT count(*) FROM ru_vat_purchase_book),(SELECT count(*) FROM finbridge_balance WHERE balance_kind='ALLOCATION')")
            .fetch_one(tx.conn()).await?;
        assert_eq!(observed, counts);
        let updated = sqlx::query("UPDATE finbridge_balance SET gross_minor=gross_minor WHERE org_id=$1 AND balance_kind='ALLOCATION'")
            .bind(actor.org_id.as_str()).execute(tx.conn()).await?;
        assert_eq!(i64::try_from(updated.rows_affected())?, counts.3);
        let err = sqlx::query(
            "INSERT INTO finbridge_fact_posting_group(id,org_id,tenant_id,source_fact_ref,posting_group_id) VALUES($1,$2,$3,$4,$5)")
            .bind(PrefixedUlid::generate("ext")?.as_str()).bind(actor.org_id.as_str()).bind(actor.tenant_id.as_str())
            .bind(source(&c.allocation(10405,1))).bind(JournalEntryId::generate().as_str())
            .execute(tx.conn()).await.err().ok_or("invalid allocation membership")?;
        let db = err.as_database_error().ok_or("expected SQLSTATE")?;
        assert_eq!(db.code().as_deref(), Some(state), "{err}");
        if state == "23503" {
            assert!(
                db.constraint()
                    .is_some_and(|s| s.contains("posting_group_id"))
            );
        }
        tx.rollback().await?;
    }
    for ctx in [&sibling, &other] {
        let read = c
            .svc
            .inspect(&c.host.query, ctx, json!({"sourceFactRef":c.shipment}))
            .await
            .err()
            .ok_or("foreign read")?;
        let write = c
            .svc
            .dispatch(&c.host.bus, ctx, INGEST, c.allocation(10405, 1))
            .await
            .err()
            .ok_or("foreign write")?;
        for e in [read, write] {
            assert_eq!(
                (e.status, e.code.as_str()),
                (403, "aifina.authz.access_denied")
            );
        }
    }
    c.cleared().await
}
