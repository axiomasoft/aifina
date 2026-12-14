//! Identical delivery schedules, verified authority and replay expectations on both stores.
use super::bank_day::*;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    CurrencyCode, Money, OrgId, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{HumanActorProof, scenario::StandingAuthorization};
use aifina_store_sqlite::{
    adapters::scenario,
    engines::bank::statement::{CATEGORIZE, TRANSACTIONS},
};
use aifina_testkit::document_scenario::Call;
use aifina_treasury::autopilot::VerifiedAuthorization;
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const GRANT: &str = "grt_01J00000000000000000000051";
const PARTY: &str = "pty_01J00000000000000000000851";
const RUN: &str = "run_01J00000000000000000000051";
pub(super) const INVALID_ROW: &str = "aifina.bank.invalid_request";
pub(super) const GAP: &str = "aifina.ledger.period_close_blocked_by_bank_gap";

pub(super) fn admission(ctx: &TenantCtx, pg: bool) -> Check<String> {
    let grant = StandingAuthorization {
        id: GRANT.parse()?,
        org_id: ctx.org_id.clone(),
        grantor_id: ctx.actor_id.clone(),
        account_id: BANK.parse()?,
        max_amount: Money::new(5_000_000, CurrencyCode::RUB)?,
        minimum_confirmations: 5,
        minimum_confidence_nano: 960_000_000,
        maximum_z_nano: 3_000_000_000,
        starts_at: 1,
        expires_at: 4_000_000_000,
    };
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "confirmation".into(),
        issued_at_epoch_seconds: 95,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: 95,
        payment_scope: None,
        bound_operation: Some(VerifiedAuthorization::challenge(&grant)?),
        bound_amount_minor: Some(5_000_000),
        bound_account: Some(BANK.into()),
    };
    VerifiedAuthorization::issue(&grant, ctx, Some(&proof), &evidence, 100)?;
    let deal = canonicalize_jcs_string(
        &json!({"party_id":PARTY,"as_of":DAY,"amount":{"minor":"5000000","currency":"RUB"},"prepayment":true}),
    )?;
    let (column, stamp) = if pg { ("", "") } else { (",created_at", ",1") };
    let org = &ctx.org_id;
    let actor = &ctx.actor_id;
    let terms = canonicalize_jcs_string(&grant)?;
    Ok(format!("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES('{org}','{PARTY}',1,'org','Supplier','supplier','{{}}',TRUE,FALSE,'/');
        INSERT INTO org_categorization_memory(org_id,id,account_id,party_id,purpose_key,category,confirmed_count)
        VALUES('{org}','mem_01J00000000000000000000051','{BANK}','{PARTY}','Металл','60.01',5);
        INSERT INTO pty_due_diligence_check(org_id,id,party_id,request_key,request_digest,checked_on,fresh_through,disposition,score,deal_jcs,dossier_ref)
        VALUES('{org}','chk_01J00000000000000000000051','{PARTY}','supplier','supplier','{DAY}','{DAY}','Green',100,'{deal}','supplier');
        INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency{column})
        VALUES('{GRANT}','{}','{org}','{actor}',10000000,'RUB'{stamp});
        INSERT INTO agt_bank_grant_terms(id,org_id,grantor_id,account_id,authorization_jcs,expires_at_ms,revoked)
        VALUES('{GRANT}','{org}','{actor}','{BANK}','{terms}',4000000000000,FALSE);",ctx.tenant_id))
}

fn signed(org: &OrgId, day: &Value) -> Check<Call> {
    let money = Money::new(5_000_000, CurrencyCode::RUB)?;
    let fp = jcs_sha256_hex(&(org, BANK, DAY, false, money, "7707083893"))?;
    let mut steps = Vec::new();
    for id in ["142-A", "142-B"] {
        let row = lookup(day, id)?;
        let payload = posting(org, id, 5_000_000, 60, 51)?.body;
        steps.push(json!({"txId":row["id"],"fingerprint":fp,"partyId":PARTY,"category":"60.01","green":true,"confidenceNano":980000000,"median":money,"mad":money,"posting":payload}));
    }
    let plan = json!({"runId":RUN,"orgId":org,"grantId":GRANT,"engagementEpoch":1,"policyEpoch":1,"staffEpoch":1,"expiresAt":4000000000_i64,"steps":steps});
    let signature = SigningKey::from_bytes(&[39; 32]).sign(&canonicalize_jcs_bytes(&plan)?);
    Ok(Call::new(
        scenario::START,
        "supplier-start",
        json!({"plan":plan,"signature":hex::encode(signature.to_bytes())}),
    ))
}

fn contradict(tag: &str, amount: &str, direction: &str) -> Call {
    let xml = format!(
        r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt>
        <Acct><Id><Othr><Id>{ACCOUNT}</Id></Othr></Id></Acct>
        <Ntry><Amt Ccy="RUB">{amount}</Amt><CdtDbtInd>{direction}</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts>
        <BookgDt><Dt>{DAY}</Dt></BookgDt><AcctSvcrRef>card</AcctSvcrRef></Ntry></Stmt></BkToCstmrStmt></Document>"#
    );
    Call::new(
        aifina_store_sqlite::engines::bank::statement::IMPORT,
        tag,
        json!({"connectionId":CONN,"period":{"start":DAY,"end":DAY},"format":"CAMT","fileBase64":STANDARD.encode(xml)}),
    )
}

pub(super) fn draft(tag: &str, row: &Value) -> Call {
    Call::new(
        CATEGORIZE,
        &format!("draft-{tag}"),
        json!({"txId":row["id"]}),
    )
}

pub(super) struct Replay {
    receipts: Vec<(Call, String)>,
    rows: Value,
    digest: Value,
}
impl Replay {
    async fn record(&mut self, send: impl AsyncFn(Call) -> Check<Receipt>, call: Call) -> Check {
        let (receipt, replay) = send(call.to_owned()).await?;
        assert!(!replay);
        self.receipts.push((call, receipt));
        Ok(())
    }

    pub(super) async fn finish(
        &mut self,
        org: &OrgId,
        send: impl AsyncFn(Call) -> Check<Receipt>,
        read: impl AsyncFn(&str, Value) -> Check<Value>,
    ) -> Check {
        let manual = posting(org, "reviewed-refund", 10_000, 51, 76)?;
        // Lose the response, recover the committed receipt, retain it over two restarts.
        drop(send(manual.to_owned()).await?);
        let (receipt, replayed) = send(manual.to_owned()).await?;
        assert!(replayed);
        self.receipts.push((manual, receipt));
        send(file("reconcile-after-review")).await?;
        self.verify(send, read).await
    }

    pub(super) async fn verify(
        &self,
        send: impl AsyncFn(Call) -> Check<Receipt>,
        read: impl AsyncFn(&str, Value) -> Check<Value>,
    ) -> Check {
        for (call, receipt) in &self.receipts {
            let (id, replay) = send(call.to_owned()).await?;
            assert!(replay);
            assert_eq!(&id, receipt);
        }
        assert_eq!(read(TRANSACTIONS, json!({})).await?, self.rows);
        assert_eq!(
            read(scenario::DIGEST, json!({"posted_on":DAY})).await?,
            self.digest
        );
        Ok(())
    }
}

fn extra(tag: &str, day: &str, id: &str, pending: bool) -> Check<Poll> {
    let card = id == "card";
    let amount = if card {
        Money::new(1_500_000, CurrencyCode::RUB)?
    } else {
        Money::new(311, CurrencyCode::USD)?
    };
    let entry = json!({"externalEntryId":id,"bookingDate":day,"amount":amount,
        "isCredit":false,"counterpartyInn":"","counterpartyName":"Shop","purpose":"Delayed","occurrenceSeq":0,
        "status":if pending{"PENDING_HOLD"}else{"POSTED_SETTLED"}});
    transport(
        tag,
        if card { ACCOUNT } else { FX },
        json!({"start":day,"end":day}),
        vec![entry],
        None,
    )
}

pub(super) async fn exercise_identity(
    org: &OrgId,
    mode: u8,
    send: impl AsyncFn(Call) -> Check<Receipt>,
    fetch: impl AsyncFn(Poll) -> Check,
    read: impl AsyncFn(&str, Value) -> Check<Value>,
    reject: impl AsyncFn(Call, u16, &'static str) -> Check,
) -> Check<Replay> {
    let day = arrive(mode, &send, &fetch, &read).await?;
    let list = async || read(TRANSACTIONS, json!({})).await;
    let (receipt, replayed) = send(morning()).await?;
    assert!(replayed);
    let mut saved = Replay {
        receipts: vec![(morning(), receipt)],
        rows: Value::Null,
        digest: Value::Null,
    };
    let refund = draft("review", lookup(&day, "credit")?);
    saved.record(&send, refund).await?;
    assert_eq!(list().await?, day);
    let start = signed(org, &day)?;
    let mut invalid = start.to_owned();
    invalid.idempotency.push_str("-invalid");
    invalid.body["plan"]["steps"][0]["green"] = json!(false);
    reject(invalid, 403, "aifina.auth.permission_denied").await?;
    saved.record(&send, start).await?;
    let second = lookup(&day, "142-B")?;
    saved
        .record(
            &send,
            Call::new(
                scenario::EXECUTE,
                "supplier-next",
                json!({"runId":RUN,"txId":second["id"]}),
            ),
        )
        .await?;
    let linked = list().await?;
    let mut links = BTreeSet::new();
    for id in ["142-A", "142-B"] {
        let row = lookup(&linked, id)?;
        assert_eq!(row["id"], lookup(&day, id)?["id"]);
        assert!(
            links.insert(
                row["journalEntryId"]
                    .as_str()
                    .ok_or("missing scenario link")?
            )
        );
        reject(draft(id, row), 422, INVALID_ROW).await?;
    }
    let digest = read(scenario::DIGEST, json!({"posted_on":DAY})).await?;
    let postings = digest["postings"].as_array().ok_or("review postings")?;
    assert_eq!(postings.len(), 2);
    for (_, id) in &saved.receipts[2..] {
        assert!(postings.contains(&json!({"org_id":org,"posted_on":DAY,"receipt_id":id,"category":"60.01","amount":{"minor":"5000000","currency":"RUB"}})),"{digest} {id}");
    }
    saved.digest = digest;
    saved
        .record(&send, posting(org, "reviewed-card", 1_500_000, 71, 51)?)
        .await?;
    // Omit just the reviewed credit. Recompute the GL gap from closed evidence.
    send(file("missing-refund")).await?;
    let close = Call::new(
        "ledger.period.hard_close",
        "gap",
        json!({"bookCode":"RSBU","periodDate":"2026-04-30","expectedEpoch":1,"reason":"month end"}),
    );
    reject(close, 409, GAP).await?;
    // A genuinely different source digest must not demote the card.
    fetch(extra("late-card", DAY, "card", true)?).await?;
    assert_eq!(list().await?, linked);
    for (tag, amount, direction) in [
        ("changed-amount", "15000.01", "DBIT"),
        ("changed-sign", "15000.00", "CRDT"),
    ] {
        reject(contradict(tag, amount, direction), 422, INVALID_ROW).await?;
        assert_eq!(list().await?, linked);
    }
    fetch(poll("reverse-after-posting", &["142-B", "142-A"], None)?).await?;
    let enriched = pages(&fetch, &read).await?;
    for (id, seq) in [("142-A", 0), ("142-B", 1)] {
        let row = lookup(&enriched, id)?;
        let prior = lookup(&linked, id)?;
        assert_eq!(row["entry"]["occurrenceSeq"], seq);
        assert_eq!(row["id"], prior["id"]);
        assert_eq!(row["journalEntryId"], prior["journalEntryId"]);
    }
    fetch(extra("expired", DAY, "expired", true)?).await?;
    fetch(extra("overnight", "2026-04-17", "overnight", true)?).await?;
    let holds = list().await?;
    for (id, expired) in [("expired", true), ("overnight", false)] {
        let row = lookup(&holds, id)?;
        assert_eq!(row["expired"], expired);
        assert_eq!(row["entry"]["status"], "PENDING_HOLD");
        assert!(row["journalEntryId"].is_null());
        reject(draft(id, row), 422, INVALID_ROW).await?;
    }
    fetch(extra("cleared", "2026-04-18", "overnight", false)?).await?;
    let rows = list().await?;
    assert_eq!(rows.as_array().ok_or("transactions")?.len(), 10);
    let cleared = lookup(&rows, "overnight")?;
    assert_eq!(cleared["id"], lookup(&holds, "overnight")?["id"]);
    assert_eq!(cleared["entry"]["status"], "POSTED_SETTLED");
    assert_eq!(cleared["entry"]["bookingDate"], "2026-04-18");
    for id in ["credit", "card"] {
        assert!(lookup(&rows, id)?["journalEntryId"].is_null());
    }
    saved.rows = rows;
    Ok(saved)
}
