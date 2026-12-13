use super::*;
use aifina_core::{ActorId, ActorKind, PaymentId};
use aifina_store_sqlite::{
    engines::bank::{statement, treasury_requests as requests},
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
    treasury::SqliteBankStore,
};
use aifina_treasury::sync_worker::{BankWorkStore, Progress, Reply, Transition};
use std::sync::RwLock;
const RESOLVE: &str = "bank.statement.resolve_shield_incident";
const HARD: &str = "ledger.period.hard_close";
const GAP: &str = "aifina.ledger.period_close_blocked_by_bank_gap";
const IGK_ERROR: &str = "aifina.treasury.earmarked_igk_violation";
const ORDER: &str = "pay_00000000000000000000000011";
const PAYEE: &str = "40702810200000000014";
const PARTY: &str = "pty_00000000000000000000000001";
const LIMIT: &str = "lim_00000000000000000000000001";

async fn poll(h: &Host, root: &Path) -> Check {
    let c = context()?;
    let store: Box<dyn BankWorkStore> = if let Some(pg) = &h.server {
        Box::new(pg::treasury::PgBankStore(
            pg.placement(&c),
            Arc::new(pg::PerOrgTokenBucket::new()),
        ))
    } else {
        let anchor = LocalAuthorityAnchor::initialize_new(
            root.join("seal"),
            &h.home,
            AuthoritySealPayload {
                origin_lineage_id: "MAIN".into(),
                active_lineage_id: "MAIN".into(),
                expected_writer_epoch: 1,
                high_water_effect_seq: 0,
                high_water_doc_numbers: Default::default(),
            },
            &test_signing_key(),
        )?;
        Box::new(SqliteBankStore(
            h.file.clone(),
            Arc::new(RwLock::new(anchor)),
        ))
    };
    // Each bit chooses a hold or a settlement on an overlapping bank page.
    // Repeating the final page also exercises import digest replay.
    let period = json!({"start":DAY,"end":"2026-04-16"});
    for n in 0..12_usize {
        let step = n.min(10);
        let status = if step == 0 {
            "PENDING_HOLD"
        } else {
            "POSTED_SETTLED"
        };
        let mut entries = Vec::new();
        for seed in 0..500_usize {
            let held = step == 0 || (step < 10 && (seed & (1 << (step - 1))) != 0);
            let day = if held || seed.is_multiple_of(2) {
                DAY
            } else {
                "2026-04-16"
            };
            let purpose = if step == 8 { "changed" } else { "contract" };
            entries.push(json!({"externalEntryId":format!("incoming-{seed}"),
                "status":if held{"PENDING_HOLD"}else{"POSTED_SETTLED"},"bookingDate":day,
                "amount":{"minor":if seed.is_multiple_of(3){"40"}else{"100"},"currency":"RUB"},
                "isCredit":true,"counterpartyInn":format!("7707654{seed:03}"),"counterpartyName":"Buyer",
                "purpose":format!("{purpose} {seed}"),"occurrenceSeq":0}));
        }
        let key = format!("statement-fee-{n}");
        h.send(
            statement::SYNC,
            &key,
            json!({"connectionId":BANK,"account20":ACCOUNT,"period":period}),
        )
        .await?;
        let now = h.now * 1000 + 10000 * i64::try_from(n)?;
        let Progress::Ready(job) = store.apply(&c, Transition::Claim(key), now).await? else {
            return Err("poll not claimed".into());
        };
        entries.push(json!({"externalEntryId":"external-fee","status":status,"bookingDate":DAY,
            "amount":{"minor":"100","currency":"RUB"},"isCredit":false,"counterpartyInn":"7707083893",
            "counterpartyName":"Bank","purpose":format!("ИГК {IGK} Commission"),"occurrenceSeq":0}));
        let batch = json!({"account20":ACCOUNT,"period":period,"entries":entries});
        let reply = Reply::Statement(Box::new(serde_json::from_value(batch)?));
        assert!(matches!(
            store
                .apply(&c, Transition::Complete(job, reply), now)
                .await
                .map_err(|e| format!("page {n}: {e:?}"))?,
            Progress::Applied
        ));
        h.count(
            "treasury_shield_incident WHERE status='OPEN'",
            usize::from(n != 0),
        )
        .await?;
    }
    h.count(
        "bnk_statement_tx WHERE is_credit AND status='POSTED_SETTLED'",
        501,
    )
    .await?;
    h.count(
        "bnk_statement_tx WHERE is_credit AND amount_minor=40 AND currency_code='RUB'",
        167,
    )
    .await?;
    h.count(
        "bnk_statement_tx WHERE is_credit AND booking_date='2026-04-16'",
        250,
    )
    .await?;
    h.count("bnk_statement_tx WHERE journal_entry_id IS NOT NULL", 1)
        .await?;
    h.count("bnk_statement_tx WHERE NOT is_credit AND status='POSTED_SETTLED' AND journal_entry_id IS NULL",1).await
}
async fn order(h: &Host, root: &Path) -> Check {
    let dir = root.join(ORG).join(PARTY);
    std::fs::create_dir_all(&dir)?;
    let dest = json!({"account":PAYEE,"bic":"044525225"});
    std::fs::write(
        dir.join(format!("{DAY}.json")),
        canonicalize_jcs_bytes(
            &json!({"orgId":ORG,"payeeId":PARTY,"paymentDate":DAY,"observedAtMs":1,"validUntilMs":4000000000000_i64,"accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE","activeInn":"7707083893","activeBic":"044525225","owned":dest,"registered":dest}),
        )?,
    )?;
    let amount = json!({"minor":"100","currency":"RUB"});
    let form = json!({"kind":"COMMERCIAL","orderId":ORDER,"documentNumber":"1","documentDate":DAY,"payerAccount20":ACCOUNT,"payeeAccount20":PAYEE,"payeeBik9":"044525225","payeeInn":"7707083893","payeeName":"Bank","amount":amount,"vatCode":"NONE","purpose":"Commission","priority58n":5});
    let body = json!({"id":ORDER,"limitId":LIMIT,"payerAccountId":BANK,"payeeId":PARTY,"payeeAccount":PAYEE,"plannedDay":DAY,"statutoryPriority21":5,"priorityBucket":2,"amount":amount,"earmarkedContract":"cnt_00000000000000000000000001","form":form});
    let budget = json!({"id":LIMIT,"articleId":ART,"directionId":DIR,"periodMonth":"2026-04","limit":{"minor":"10000","currency":"RUB"},"policy":"SIGNAL"});
    let approve = json!({"id":ORDER,"resourceId":ORDER,"bankAccount":PAYEE,"amount":amount});
    for (key, body) in [
        (requests::MANAGE, budget),
        (requests::CREATE, body),
        (requests::APPROVE, approve),
    ] {
        let mut c = context()?;
        c.active_role_id = "cfo".into();
        if key == requests::APPROVE {
            c.actor_id = ActorId::generate();
        }
        let auth = requests::ApprovalContext {
            principal: c.actor_id.clone(),
            mode: SodGovernanceMode::ControlledMatrix,
            engine: Default::default(),
            prior_step: None,
            payroll_preparers: Default::default(),
            mfa_verified: true,
            match_threshold: None,
        };
        requests::AUTHORIZATION
            .scope(
                auth,
                requests::PREFLIGHT_DIR.scope(root.into(), h.dispatch(c, key, key, body)),
            )
            .await
            .map_err(|e| format!("{key} {e:?}"))?;
    }
    let raw = h
        .one("SELECT order_jcs FROM bnk_payment_order_58n WHERE state='DRAFT'")
        .await?;
    let form: Value = serde_json::from_str(&raw)?;
    assert_eq!(form["22"], IGK);
    assert_eq!(form["24"], format!("ИГК {IGK} Commission"));
    Ok(())
}
async fn balances(h: &Host, tag: &str, end: &str) -> Check {
    let day = "2026-04-13";
    let text = format!(
        "1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\nСекцияРасчСчет\nРасчСчет={ACCOUNT}\nВалюта=RUB\nДатаНачала=13.04.2026\nДатаКонца=13.04.2026\nНачальныйОстаток=0.00\nКонечныйОстаток={end}\nКонецРасчСчет\nКонецФайла\n"
    );
    h.send(statement::IMPORT,tag,json!({"connectionId":BANK,"format":"CLIENT_BANK","period":{"start":day,"end":day},"fileBase64":STANDARD.encode(text)})).await?;
    Ok(())
}
fn close(date: &str, epoch: i64) -> Value {
    json!({"bookCode":"RSBU","periodDate":date,"expectedEpoch":epoch,"reason":"review completed"})
}
fn refusal(e: ProblemDetails, status: u16, code: &str) {
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    if code == IGK_ERROR {
        assert!(e.hint.is_some())
    }
}
pub(super) async fn exercise(h: &Host) -> Check<Value> {
    let dir = tempfile::tempdir()?;
    let ledger = h
        .one("SELECT id FROM fin_account WHERE code='55.ИГК'")
        .await?;
    h.fixture(&format!(r#"UPDATE core_organization SET settings='{{"bankLedgerAccounts":{{"{BANK}":"{ledger}"}}}}' WHERE id='{ORG}'"#)).await?;
    order(h, dir.path()).await?;
    poll(h, dir.path()).await?;
    let id=h.one("SELECT id FROM treasury_shield_incident WHERE category='IGK_EXTERNAL_VIOLATION' AND reason='UNMATCHED_INSTRUCTION'").await?;
    let tx = h
        .one("SELECT statement_tx_id FROM treasury_shield_incident")
        .await?;
    let review = json!({"incidentId":id,"statementTxId":tx,"evidenceRef":ORDER,"reason":"Verified signed bank confirmation"});
    refusal(
        h.dispatch(
            context()?,
            statement::CATEGORIZE,
            "auto-post",
            json!({"txId":tx}),
        )
        .await
        .err()
        .ok_or("unexpected bank or close success")?,
        422,
        IGK_ERROR,
    );
    for kind in [ActorKind::Ai, ActorKind::Service] {
        let c = TenantCtx {
            actor_kind: kind,
            ..context()?
        };
        refusal(
            h.dispatch(c, RESOLVE, "invalid-actor", json!({"status":"RESOLVED"}))
                .await
                .err()
                .ok_or("unexpected bank or close success")?,
            403,
            "aifina.authz.access_denied",
        );
    }
    refusal(
        h.dispatch(
            context()?,
            RESOLVE,
            "unsupported",
            json!({"status":"RESOLVED"}),
        )
        .await
        .err()
        .ok_or("unexpected bank or close success")?,
        422,
        "aifina.bank.invalid_request",
    );
    refusal(
        h.dispatch(context()?, RESOLVE, "unmatched", review.clone())
            .await
            .err()
            .ok_or("unexpected bank or close success")?,
        422,
        IGK_ERROR,
    );
    h.fixture(&format!("UPDATE bnk_payment_order_58n SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK',external_draft_id='external-fee',bank_signoff_url='https://bank.example/draft' WHERE org_id='{ORG}' AND id='{ORDER}'")).await?;
    let mut wrong = review.clone();
    wrong["evidenceRef"] = json!(PaymentId::generate());
    refusal(
        h.dispatch(context()?, RESOLVE, "wrong-order", wrong)
            .await
            .err()
            .ok_or("unexpected bank or close success")?,
        422,
        IGK_ERROR,
    );
    let foreign = TenantCtx {
        org_id: OTHER.parse()?,
        ..context()?
    };
    refusal(
        h.dispatch(foreign, RESOLVE, "foreign-incident", review.clone())
            .await
            .err()
            .ok_or("unexpected bank or close success")?,
        409,
        "aifina.bank.shield_incident_conflict",
    );
    let restricted = TenantCtx {
        visible_direction_ids: DIR.into(),
        ..context()?
    };
    refusal(
        h.dispatch(restricted, RESOLVE, "scope-check", json!({}))
            .await
            .err()
            .ok_or("unexpected bank or close success")?,
        403,
        "aifina.authz.access_denied",
    );
    let mut swapped = review.clone();
    swapped["statementTxId"] = json!("pay_00000000000000000000000008");
    refusal(
        h.dispatch(context()?, RESOLVE, "wrong-statement", swapped)
            .await
            .err()
            .ok_or("unexpected bank or close success")?,
        409,
        "aifina.bank.shield_incident_conflict",
    );
    let failed = h.dispatch(context()?, RESOLVE, "aborted-review", review.clone());
    if h.server.is_some() {
        let e = pg::with_pg_pre_commit_guard(
            Arc::new(|| Box::pin(async { Err(pg::PgStoreError::Backend("stop review".into())) })),
            failed,
        )
        .await
        .err()
        .ok_or("unexpected bank or close success")?;
        refusal(e, 503, "axioma.infra.upstream_unavailable");
        h.count("cmd_receipt WHERE command_type='bank.statement.resolve_shield_incident' AND status='COMPLETED'",0).await?;
    } else {
        h.fixture("CREATE TRIGGER stop_review BEFORE INSERT ON sync_outbox WHEN NEW.idempotency_key='aborted-review' BEGIN SELECT RAISE(ABORT,'stop review'); END").await?;
        refusal(
            failed
                .await
                .err()
                .ok_or("unexpected bank or close success")?,
            500,
            "aifina.tax.storage_error",
        );
        h.fixture("DROP TRIGGER stop_review").await?;
        h.count(
            "sync_outbox WHERE item_type='bank.statement.resolve_shield_incident'",
            0,
        )
        .await?;
    }
    h.count("treasury_shield_incident WHERE status='OPEN'", 1)
        .await?;
    for day in ["2026-03-31", DAY] {
        h.send(
            "ledger.period.soft_close",
            &format!("soft-{day}"),
            close(day, 1),
        )
        .await?;
    }
    h.send(HARD, "prior-month", close("2026-03-31", 2)).await?;
    let e = h
        .dispatch(context()?, HARD, "blocked-close", close(DAY, 2))
        .await
        .err()
        .ok_or("unexpected bank or close success")?;
    assert_eq!(e.detail, "IGK_EXTERNAL_VIOLATION");
    refusal(e, 409, GAP);
    balances(h, "unbalanced", "1.00").await?;
    let (a, b, closing) = tokio::join!(
        h.dispatch(context()?, RESOLVE, "resolution-a", review.clone()),
        h.dispatch(context()?, RESOLVE, "resolution-b", review.clone()),
        h.dispatch(context()?, HARD, "close-race", close(DAY, 2))
    );
    refusal(
        closing.err().ok_or("unexpected bank or close success")?,
        409,
        GAP,
    );
    let (key, result, loser) = if a.is_ok() {
        ("resolution-a", a?, b)
    } else {
        ("resolution-b", b?, a)
    };
    refusal(
        loser.err().ok_or("unexpected bank or close success")?,
        409,
        "aifina.bank.shield_incident_conflict",
    );
    assert_eq!(result["status"], "RESOLVED");
    assert_eq!(result["actorId"], ACTOR);
    let e = h
        .dispatch(context()?, HARD, "variance-close", close(DAY, 2))
        .await
        .err()
        .ok_or("unexpected bank or close success")?;
    assert_eq!(e.detail, "Unreconciled bank balance in closing month");
    refusal(e, 409, GAP);
    balances(h, "corrected", "0.00").await?;
    balances(h, "repeated", "0.00").await?;
    h.send(HARD, "final-close", close(DAY, 2)).await?;
    Ok(json!({"key":key,"body":review,"time":result["reviewedAtMs"]}))
}
pub(super) async fn restart(h: &Host, decision: Value) -> Check {
    h.count(
        "fin_period_lock WHERE lock_status='HARD_CLOSED' AND period_id IN ('2026-04','2026-03')",
        2,
    )
    .await?;
    h.count(
        "treasury_shield_incident WHERE status='RESOLVED' AND reason='UNMATCHED_INSTRUCTION'",
        1,
    )
    .await?;
    let body = &decision["body"];
    let result = if h.server.is_some() {
        h.send(
            RESOLVE,
            decision["key"].as_str().ok_or("review key")?,
            body.clone(),
        )
        .await?
    } else {
        serde_json::from_str(
            &h.one(&format!(
                "SELECT payload FROM sync_outbox WHERE item_type='{RESOLVE}'"
            ))
            .await?,
        )?
    };
    for key in ["incidentId", "statementTxId", "reason", "evidenceRef"] {
        assert_eq!(result[key], body[key]);
    }
    assert_eq!(result["reviewedAtMs"], decision["time"]);
    assert_eq!(result["originalReason"], "UNMATCHED_INSTRUCTION");
    assert_eq!(result["actorId"], ACTOR);
    Ok(())
}
