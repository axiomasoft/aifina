//! PostgreSQL personas, fault injection and evidence for the shared native scenarios.
use super::*;
use aifina_core::ProblemDetails;
use aifina_ports::{BoxFuture, CommandReceipt};
use aifina_store_sqlite::adapters::finbridge::fixtures::Database;

// The native host has a single local owner. On PG only a human with the
// period-close grant may prepare a close. Keep the signed service unchanged.
pub(super) struct MatrixBus<'a> {
    pub setup: signed_setup::SetupBus<'a>,
    pub refusals: std::sync::Mutex<Vec<(u16, String)>>,
}

impl MatrixBus<'_> {
    pub(super) fn check(self, case: Case) -> TestResult {
        let errors = self
            .refusals
            .into_inner()
            .map_err(|_| "missing fault evidence")?;
        let expected: &[(u16, &str)] = match case {
            Case::Osno | Case::Usn => &[
                (500, "aifina.finbridge.storage"), // stale invoice balance
                (500, "aifina.finbridge.storage"), // competing prefix
                (409, "aifina.ledger.period_closed"),
                (500, "aifina.ledger.storage_error"), // second group
                (500, "aifina.tax.storage_error"),    // inbox
                (500, "aifina.tax.storage_error"),    // membership
                (500, "aifina.tax.storage_error"),    // provenance
                (500, "aifina.tax.storage_error"),    // stream
            ],
            _ => &[],
        };
        let observed: Vec<_> = errors
            .iter()
            .map(|(status, code)| (*status, code.as_str()))
            .collect();
        assert_eq!(observed, expected);
        Ok(())
    }
}

impl CommandBus for MatrixBus<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let mut actor = ctx.clone();
            if actor.actor_kind == ActorKind::Human
                && matches!(
                    cmd.command_key.as_str(),
                    "ledger.period.soft_close"
                        | "ledger.month_close.policy.configure"
                        | "ledger.month_close.inputs.set"
                        | "ledger.month_close.run"
                )
            {
                actor.active_role_id = "owner".into();
            }
            let key = cmd.command_key.clone();
            let mut result = self.setup.dispatch(&actor, cmd).await;
            // The journal command returns entryId on PG. The shared discrepancy
            // fixture uses the native name for the same sealed journal entry.
            if key == "ledger.post_manual_memo"
                && let Ok(receipt) = &mut result
            {
                assert_eq!(receipt.status_code, 201);
                let entry = receipt.data["entryId"].take();
                assert!(
                    entry
                        .as_str()
                        .is_some_and(|id| aifina_core::JournalEntryId::parse(id).is_ok())
                );
                receipt.data["aggregateId"] = entry;
            }
            if let Err(e) = &mut result {
                if key == "ledger.period.soft_close" {
                    // The shared scenario searches the diagnostic for lowercase "epoch".
                    // Verify the exact PG wire error before normalizing its case for that assertion.
                    assert_eq!(
                        (e.status, e.code.as_str(), e.detail.as_str()),
                        (
                            409,
                            "aifina.ledger.invalid_period_transition",
                            "ERR_PERIOD_EPOCH"
                        )
                    );
                    e.detail.make_ascii_lowercase();
                } else if key == INGEST && e.code != "aifina.finbridge.legacy_receipt_absent" {
                    self.refusals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((e.status, e.code.clone()));
                } else if key == "ledger.period.hard_close" {
                    assert_eq!(
                        (e.status, e.code.as_str()),
                        (409, "aifina.ledger.period_closed")
                    );
                }
            }
            result
        })
    }
}

pub(super) struct MatrixDb<'a>(pub FixtureDb<'a>);
impl Database for MatrixDb<'_> {
    const PG: bool = true;

    async fn execute(&self, sql: &str) -> TestResult {
        self.0.execute(sql).await?;
        // Runtime cannot update the period directly. Run just this injected
        // transition as the ledger guard so permission denial cannot stand in
        // for the journal detecting a stale epoch.
        if sql.starts_with("CREATE FUNCTION fail_matrix()")
            && sql.contains("UPDATE fin_period_lock")
        {
            self.0
                .execute(
                    "ALTER FUNCTION fail_matrix() SET search_path=pg_catalog,public,pg_temp;
                ALTER FUNCTION fail_matrix() SECURITY DEFINER;
                ALTER FUNCTION fail_matrix() OWNER TO axioma_ledger_guard",
                )
                .await?;
        }
        Ok(())
    }

    async fn rows(&self, sql: &str) -> TestResult<Vec<String>> {
        self.0.rows(sql).await
    }

    async fn snapshot(&self, table: &str) -> TestResult<Vec<String>> {
        self.0.snapshot(table).await
    }
}

pub(super) async fn verify(host: Host, case: Case) -> TestResult {
    let host = signed_setup::licensed(host.reopen().await?)?;
    let ctx = TenantCtx {
        actor_kind: ActorKind::Service,
        ..host.ctx.clone()
    };
    let mut svc = service(&ctx, &SigningKey::from_bytes(&[13; 32]));
    Arc::get_mut(&mut svc)
        .ok_or("already shared")?
        .simplified_tax = case == Case::Usn;
    let db = FixtureDb::new(&host.owner, &ctx);
    receipts(&db, case).await?;
    let read = async |filter| -> TestResult<Value> {
        Ok(svc.inspect(&host.query, &ctx, filter).await?.data)
    };
    let (tail, version, confirmed, cursor, effect, groups, lines) = match case {
        Case::Osno => ("10425", "26", "10425", 10420, 21, 2, 8),
        Case::Usn => ("10426", "30", "10426", 10422, 24, 2, 8),
        Case::ClosedQuarter => ("3", "3", "0", 1, 1, 1, 8),
        Case::Checkpoint => ("10451", "6", "0", 10401, 1, 1, 8),
    };
    let p = read(json!({})).await?;
    assert_eq!(
        (&p["processed"], &p["effectVersion"], &p["confirmed"]),
        (&json!(tail), &json!(version), &json!(confirmed))
    );
    let (reference, primary): (String, String) = sqlx::query_as(
        "SELECT source_fact_ref,posting_group_id FROM finbridge_inbox_fact
         WHERE cursor_seq=$1 AND processing_state='POSTED_GL' AND currency='RUB'",
    )
    .bind(i64::from(cursor))
    .fetch_one(&host.owner)
    .await?;
    let journal: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT m.posting_group_id,j.id,l.id FROM finbridge_fact_posting_group m
         JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id
         JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
         JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id AND l.currency='RUB'
         WHERE m.source_fact_ref=$1 ORDER BY 1,2,3",
    )
    .bind(&reference)
    .fetch_all(&host.owner)
    .await?;
    assert_eq!(journal.len(), lines);
    let memberships: std::collections::BTreeSet<_> = journal.iter().map(|r| &r.0).collect();
    assert_eq!(memberships.len(), groups);
    assert!(memberships.contains(&primary));
    for (c, v) in [(cursor - 1, effect), (cursor, effect - 1), (cursor, effect)] {
        let page = read(json!({"sourceFactRef":reference,"cursor":c,"effectVersion":v})).await?;
        assert_eq!(
            page["cutoff"],
            json!({"cursor":c.to_string(),"effectVersion":v.to_string()})
        );
        if (c, v) != (cursor, effect) {
            assert_eq!(page["lines"], json!([]));
            continue;
        }
        let mut actual = Vec::new();
        for row in page["lines"].as_array().ok_or("missing cutoff lines")? {
            assert_eq!(row["cursor_seq"], cursor.to_string());
            let field = |key: &str| {
                row[key]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("missing journal link")
            };
            actual.push((
                field("posting_group_id")?,
                field("entry_id")?,
                field("line_id")?,
            ));
        }
        actual.sort_unstable();
        assert_eq!(actual, journal);
    }
    match case {
        Case::Usn | Case::Osno => books(&db, case).await?,
        Case::Checkpoint => {
            let old = read(json!({"cursor":"10401","effectVersion":"1","currency":"RUB"})).await?;
            let cp = &old["checkpoint"];
            assert_eq!(cp["delta_6201"], "1");
            assert_eq!(cp["delta_6202"], "2");
            assert_eq!(cp["exposure"], "42");
        }
        Case::ClosedQuarter => {
            db.expect("SELECT v.number||'/'||v.gross_minor||'/'||v.vat_minor||'/'||b.vat_period||'/'||b.accepted_on_date
             FROM ru_vat_purchase_book b JOIN ru_vat_invoice v ON v.id=b.vat_invoice_id AND v.org_id=b.org_id
             WHERE b.kvo_code='18' ORDER BY 1",&["CN-E1/2/0/2026-Q3/2026-07-01","CN-E2/2/1/2026-Q3/2026-07-01"]).await?;
        }
    }
    Ok(())
}

async fn books(db: &FixtureDb<'_>, case: Case) -> TestResult {
    db.expect("SELECT DISTINCT fact_kind FROM finbridge_inbox_fact WHERE processing_state='POSTED_GL' ORDER BY 1", &[
        "allocation.applied","allocation.reversed","credit_note.issued","exposure.discrepancy",
        "exposure.over_capture","exposure.over_refund","invoice.issued","payment.captured","refund.succeeded","write_off.recorded"
    ]).await?;
    db.expect(
        "SELECT quarantine_reason_code FROM finbridge_quarantine WHERE status='OPEN' ORDER BY 1",
        &[
            "PAYLOAD_CONFLICT_SAME_FACT_REF",
            "UNKNOWN_SCHEMA_VERSION",
            "VAT_HINT_MISMATCH",
        ],
    )
    .await?;
    db.expect(
        "SELECT balance_kind||'/'||gross_minor||'/'||vat_minor FROM finbridge_balance
        WHERE balance_kind='ALLOCATION' ORDER BY 1",
        &["ALLOCATION/0/0", "ALLOCATION/0/0"],
    )
    .await?;
    db.expect("SELECT v.number||'/'||i.orig_amount_minor||'/'||i.open_amount_minor||'/'||a.open_vat_minor
        FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
        WHERE v.number IN ('FB-1','FB-2','FB-MAX','FB-ORD') AND i.open_vat_minor=a.open_vat_minor ORDER BY 1",
        &["FB-1/1/0/0","FB-2/122/0/0","FB-MAX/999999999999999/999999999999999/180327868852459","FB-ORD/7320000/7320000/1320000"]).await?;
    let usn = case == Case::Usn;
    db.expect(
        "SELECT status||'/'||recognized_net_minor FROM finbridge_deferred_rev_schedule ORDER BY 1",
        if usn {
            &["CANCELLED_STORNO/0", "COMPLETED/55"]
        } else {
            &[]
        },
    )
    .await?;
    db.expect("SELECT k.primary_doc_ref_text||'/'||b.booking_date||'/'||k.income_gr4_minor||'/'||k.ytd_income_minor
        FROM ru_usn_kudir_entry k
        JOIN tax_event t ON t.org_id=k.org_id AND t.id=k.tax_event_id AND t.filing_unit_id=k.filing_unit_id
        JOIN finbridge_inbox_fact f ON f.org_id=t.org_id AND f.tenant_id=t.tenant_id AND t.idempotency_key=f.source_fact_ref||':tax'
        JOIN bnk_statement_tx b ON b.org_id=f.org_id AND b.provider_tx_id=f.payload_jcs::jsonb->>'aggregateRef'
        JOIN fin_entry_seal s ON s.org_id=k.org_id AND s.entry_id=k.source_entry_id AND s.sealed_at<=t.recorded_at_ms
        WHERE b.status='POSTED_SETTLED' AND b.booking_date=k.operation_date AND t.economic_date=k.operation_date
        AND k.currency_code='RUB' AND t.event_status='COMMITTED' ORDER BY f.cursor_seq",if usn {&[
        "FB-1/2026-04-02/1/28400020001","FB-2/2026-04-03/100/28400020101","RF-1/2026-04-10/-1/28400020100",
        "FB-4/2026-07-01/100/28400020200","FB-ORD/2026-04-02/6000000/28406020001","FB-MAX/2026-04-02/819672131147540/819700537167541"
    ]}else{&[]}).await?;
    Ok(())
}

// Correlate actual receipts with primary groups and quarantine openings.
// A resolved orphan still has its original QUARANTINED delivery receipt.
async fn receipts(db: &FixtureDb<'_>, case: Case) -> TestResult {
    let expected: &[&str] = match case {
        Case::ClosedQuarter => &["POSTED/3"],
        Case::Checkpoint => &["POSTED/3", "QUARANTINED/2"],
        Case::Osno => &[
            "DUPLICATE/3",
            "POSTED/18",
            "QUARANTINED/4",
            "REFUSED_GL_RANGE/1",
            "aifina.finbridge.digest_mismatch/1",
        ],
        Case::Usn => &[
            "DUPLICATE/4",
            "POSTED/18",
            "QUARANTINED/4",
            "REFUSED_GL_RANGE/1",
            "aifina.finbridge.digest_mismatch/1",
        ],
    };
    db.expect("SELECT (result_json::jsonb->>'outcome')||'/'||count(*)
        FROM cmd_receipt WHERE command_type='finbridge.ingest' AND status_code=201 AND status='COMPLETED'
        GROUP BY result_json::jsonb->>'outcome' ORDER BY (result_json::jsonb->>'outcome') COLLATE \"C\"",expected).await?;
    db.expect("SELECT d.cursor_seq::text FROM finbridge_delivery d
        LEFT JOIN finbridge_inbox_fact f USING (org_id,tenant_id,stream_id,source_fact_ref)
        WHERE NOT EXISTS(SELECT FROM cmd_receipt r WHERE r.command_type='finbridge.ingest'
            AND r.org_id=d.org_id AND r.result_json::jsonb->>'outcome'=d.outcome
            AND r.result_json::jsonb->>'aggregateId'=CASE d.outcome
              WHEN 'POSTED' THEN f.posting_group_id WHEN 'DUPLICATE' THEN d.stream_id ELSE d.quarantine_id END)",
        &[]).await?;
    db.expect(
        "SELECT l.id FROM finbridge_fact_posting_group m
        JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id
        JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id
        LEFT JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
        LEFT JOIN finbridge_posting_provenance p ON p.tenant_id=m.tenant_id AND p.org_id=m.org_id
         AND p.source_fact_ref=m.source_fact_ref AND p.posting_group_id=m.posting_group_id
         AND p.entry_id=j.id AND p.line_id=l.id
        WHERE z.entry_id IS NULL OR p.line_id IS NULL",
        &[],
    )
    .await
}
