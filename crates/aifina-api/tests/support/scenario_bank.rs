//! Shared signed inputs and independent durable expectations for both command hosts.
use aifina_core::{
    ActorId, CommandReceiptId, CurrencyCode, JournalEntryId, Money, OrgId, PartyId, PrefixedUlid,
    TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::scenario::{Direction, StandingAuthorization, receipt_key};
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const ORG: &str = "org_01J00000000000000000000001";
pub(super) const RUN: &str = "run_01J00000000000000000000001";
pub(super) const FIRST: &str = "pay_01J00000000000000000000001";
pub(super) const NEXT: &str = "pay_01J00000000000000000000002";
pub(super) const THIRD: &str = "pay_01J00000000000000000000003";
pub(super) const KEYS: [&str; 2] = ["scenario-contender-left", "scenario-contender-right"];
pub(super) const SAME_KEY: &str = "scenario-same-key-replay";
pub(super) const TABLES: [&str; 4] = [
    "agt_scenario_runs",
    "agt_idempotency_records",
    "agt_bank_grant_terms",
    "org_categorization_memory",
];
pub(super) const FKS: [(&str, &str, &str); 6] = [
    (TABLES[0], "run_id", "agt_run"),
    (TABLES[1], "receipt_id", "cmd_receipt"),
    (TABLES[1], "scenario_run_id", TABLES[0]),
    (TABLES[2], "account_id", "bnk_account"),
    (TABLES[3], "account_id", "bnk_account"),
    (TABLES[3], "party_id", "party_party"),
];

// Restore the pre-metering agent parent and the register layout before secondary indexes.
// All primary and foreign keys remain enforced while START writes the predecessor.
pub(super) const PREDECESSOR: &str = "
    ALTER TABLE agt_run DROP COLUMN reserved_microcredits;
    ALTER TABLE agt_run DROP COLUMN captured_microcredits;
    DROP INDEX agt_step_key_uq;
    DROP INDEX agt_step_receipt_uq;
    DROP INDEX org_memory_pattern_uq;";

fn signer() -> SigningKey {
    SigningKey::from_bytes(&[39; 32])
}

pub(super) fn child(name: &str) -> Check<bool> {
    if std::env::var_os("AIFINA_SCENARIO_RESTART_CHILD").is_some() {
        return Ok(true);
    }
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env("AIFINA_SCENARIO_RESTART_CHILD", "1")
        .env(
            "AIFINA_BANK_SOURCE_VERIFY_KEY_HEX",
            hex::encode(signer().verifying_key().as_bytes()),
        )
        .status()?;
    assert!(status.success(), "{status}");
    Ok(false)
}

pub(super) struct Batch {
    pub signed: Value,
    pub terms: String,
    pub seed: Vec<(&'static str, Vec<String>)>,
}

pub(super) fn batch(ctx: &TenantCtx, pg: bool) -> Check<Batch> {
    signed_batch(ctx, pg, false)
}

pub(super) fn signed_batch(ctx: &TenantCtx, pg: bool, dual: bool) -> Check<Batch> {
    let bank = PrefixedUlid::generate("pay")?;
    let party = PartyId::generate();
    let grant = StandingAuthorization {
        id: PrefixedUlid::generate("grt")?,
        org_id: OrgId::parse(ORG)?,
        grantor_id: ActorId::generate(),
        account_id: bank,
        max_amount: Money::new(500, CurrencyCode::USD)?,
        minimum_confirmations: 5,
        minimum_confidence_nano: 960_000_000,
        maximum_z_nano: 3_000_000_000,
        starts_at: 1,
        expires_at: 4_000_000_000,
    };
    let terms = canonicalize_jcs_string(&grant)?;
    let deal = json!({"party_id":party,"as_of":"2026-03-15","amount":{"minor":"43","currency":"USD"},"prepayment":true});
    let conn = PrefixedUlid::generate("pay")?;
    let import = PrefixedUlid::generate("pay")?;
    let bank = &grant.account_id;
    let mut seed = vec![
        (
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES($1,$2,'bank','vault-key')",
            vec![ORG.into(), conn.to_string()],
        ),
        (
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES($1,$2,$3,'12345678901234567890','123456789','USD')",
            vec![ORG.into(), bank.to_string(), conn.to_string()],
        ),
        (
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES($1,$2,1,'org','Client','client','{}',TRUE,FALSE,'/')",
            vec![ORG.into(), party.to_string()],
        ),
        (
            "INSERT INTO org_categorization_memory(org_id,id,account_id,party_id,purpose_key,category,confirmed_count) VALUES($1,$2,$3,$4,'Service','62',5)",
            vec![
                ORG.into(),
                PrefixedUlid::generate("mem")?.to_string(),
                bank.to_string(),
                party.to_string(),
            ],
        ),
        (
            "INSERT INTO pty_due_diligence_check(org_id,id,party_id,request_key,request_digest,checked_on,fresh_through,disposition,score,deal_jcs,dossier_ref) VALUES($1,$2,$3,'fixture','fixture','2026-03-15','2026-03-15','Green',100,$4,'fixture')",
            vec![
                ORG.into(),
                PrefixedUlid::generate("chk")?.to_string(),
                party.to_string(),
                canonicalize_jcs_string(&deal)?,
            ],
        ),
        (
            if pg {
                "INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency) VALUES($1,$2,$3,$4,500,'USD')"
            } else {
                "INSERT INTO agt_autonomy_grants(id,tenant_id,org_id,issuer_identity_id,cap_minor,currency,created_at) VALUES($1,$2,$3,$4,500,'USD',1)"
            },
            vec![
                grant.id.to_string(),
                ctx.tenant_id.to_string(),
                ORG.into(),
                grant.grantor_id.to_string(),
            ],
        ),
        (
            "INSERT INTO agt_bank_grant_terms(id,org_id,grantor_id,account_id,authorization_jcs,expires_at_ms,revoked) VALUES($1,$2,$3,$4,$5,4000000000000,FALSE)",
            vec![
                grant.id.to_string(),
                ORG.into(),
                grant.grantor_id.to_string(),
                bank.to_string(),
                terms.to_owned(),
            ],
        ),
        (
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES($1,$2,$3,$4,'2026-03-15','2026-03-15')",
            vec![
                ORG.into(),
                import.to_string(),
                bank.to_string(),
                "a".repeat(64),
            ],
        ),
    ];
    let direction = PrefixedUlid::generate("dir")?;
    if dual {
        seed.push(("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
            VALUES($1,$2,1,'Trade','trade',TRUE,'/')", vec![ORG.into(),direction.to_string()]));
    }
    let mut steps = Vec::new();
    for (n, id) in [FIRST, NEXT, THIRD].into_iter().enumerate() {
        let fp = format!("{n:064x}");
        seed.push(("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
        VALUES($1,$2,$3,$4,'2026-03-15',43,'USD',TRUE,FALSE,$5,0,$5,'POSTED_SETTLED','Client','','Service')",
        vec![ORG.into(),id.into(),bank.to_string(),import.to_string(),fp.to_owned()]));
        let entry = JournalEntryId::generate();
        let mut f = JournalFixture::new(
            ORG,
            ctx.actor_id.as_str(),
            entry.as_str(),
            "2026-03-15",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.amount = 43;
        f.currency = "USD";
        f.statutory = dual;
        let mut posting = f.posting()?;
        if dual {
            posting.entries[1].lines[1].leg.hot_slots.direction_id = Some(direction.to_owned());
        }
        let money = Money::new(43, CurrencyCode::USD)?;
        steps.push(json!({"txId":id,"fingerprint":fp,"partyId":party,"category":"62","green":true,"confidenceNano":980000000,"median":money,"mad":money,"posting":posting}));
    }
    let plan = json!({"runId":RUN,"orgId":ORG,"grantId":grant.id,"engagementEpoch":1,"policyEpoch":1,"staffEpoch":1,"expiresAt":4000000000_i64,"steps":steps});
    let signature = hex::encode(signer().sign(&canonicalize_jcs_bytes(&plan)?).to_bytes());
    Ok(Batch {
        signed: json!({"plan":plan,"signature":signature}),
        terms,
        seed,
    })
}

pub(super) const PROGRESS: &str = "
SELECT r.status,r.completed_steps,g.used_minor,r.plan_jcs,t.authorization_jcs,
 (SELECT count(*) FROM agt_idempotency_records WHERE org_id=r.org_id),
 (SELECT count(*) FROM fin_journal_entry WHERE org_id=r.org_id),
 (SELECT count(*) FROM fin_entry_seal WHERE org_id=r.org_id),
 (SELECT count(*) FROM fin_journal_line WHERE org_id=r.org_id),
 (SELECT count(*) FROM agt_events WHERE org_id=r.org_id),
 (SELECT count(*) FROM cmd_receipt WHERE org_id=r.org_id AND status='COMPLETED'
    AND (command_type LIKE 'scenario.bank.%' OR command_type LIKE 'POST /api/v1/bank/scenarios/%'))
FROM agt_scenario_runs r
JOIN agt_run a ON (a.org_id,a.id)=(r.org_id,r.run_id)
JOIN agt_session s ON (s.org_id,s.id)=(a.org_id,a.session_id)
JOIN agt_bank_grant_terms t ON t.org_id=r.org_id AND NOT t.revoked
JOIN agt_autonomy_grants g ON (g.org_id,g.id)=(t.org_id,t.id)
JOIN bnk_account b ON (b.org_id,b.id)=(t.org_id,t.account_id)
JOIN org_categorization_memory m ON (m.org_id,m.account_id)=(b.org_id,b.id)
WHERE r.org_id=$1 AND r.id=$2 AND r.total_steps=3 AND g.cap_minor=500 AND g.currency='USD'
 AND m.category='62' AND m.confirmed_count=5 AND m.purpose_key='Service'";

pub(super) const EFFECTS: &str = "
SELECT i.step_id,i.idempotency_key,c.id,c.idempotency_key,i.entry_id,i.id,s.sealed_at,c.result_json
FROM agt_idempotency_records i
JOIN cmd_receipt c ON (c.org_id,c.id)=(i.org_id,i.receipt_id) AND c.status='COMPLETED'
JOIN bnk_statement_tx t ON (t.org_id,t.id,t.journal_entry_id)=(i.org_id,i.step_id,i.entry_id)
JOIN fin_entry_seal s ON (s.org_id,s.entry_id)=(i.org_id,i.entry_id)
JOIN fin_journal_line d ON (d.org_id,d.entry_id)=(i.org_id,i.entry_id) AND d.side='debit'
JOIN fin_journal_line k ON (k.org_id,k.entry_id)=(i.org_id,i.entry_id) AND k.side='credit'
WHERE i.org_id=$1 AND i.scenario_run_id=$2 AND i.direction='execute' AND i.lease_status='executed'
 AND d.account_version_id='acv_01J00000000000000000000051' AND k.account_version_id='acv_01J00000000000000000000062'
 AND d.amount_minor=43 AND k.amount_minor=43 AND d.base_amount_minor=43 AND k.base_amount_minor=43
 AND d.currency='USD' AND k.currency='USD' AND d.book_code='MGMT' AND k.book_code='MGMT'
ORDER BY i.step_id";

pub(super) type Progress = (
    String,
    i64,
    i64,
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
);
pub(super) type Effect = (String, String, String, String, String, String, i64, String);
pub(super) fn verify(b: &Batch, progress: &[Progress], rows: &[Effect], keys: &[&str]) -> Check {
    let n = 1 + i64::try_from(keys.len())?;
    let state = if n == 3 { "completed" } else { "running" };
    let (used, lines) = (43 * n, 2 * n);
    assert_eq!(
        progress,
        [(
            state.into(),
            n,
            used,
            canonicalize_jcs_string(&b.signed["plan"])?,
            b.terms.to_owned(),
            n,
            n,
            n,
            lines,
            n,
            n
        )]
    );
    assert_eq!(rows.len(), usize::try_from(n)?);
    // SHA-256 of independently sorted literal preimages, including the direction.
    let expect = [
        (
            FIRST,
            "3137d2bc5353b774384fa33ebda4e33ae4e79054bddf95dff1c583fa83f5949e",
            "a71b769785b22e7ab3918932ceeee6eef945673427bb78cb993fd65f5aff5125",
        ),
        (
            NEXT,
            "6410794c4cc66dfc8c17a45a0fb3ffa0ee5fb1654da43c290a5e20dcc7aae452",
            "d314aa4b5f626f4592feb6ef8edecc1c7279071e62f396c378c2b2f4ae1deed5",
        ),
        (
            THIRD,
            "af4974e357386ba01d57ef6b859911beee54e9f973217a3d9f878d657877f06d",
            "20f44309022f788f6cf2f272e5351679c4ef939924768cebdcaf4c894c602a41",
        ),
    ];
    for (idx, ((id, key, receipt, cmd, entry, record, _, raw), (step, forward, reverse))) in
        rows.iter().zip(expect).enumerate()
    {
        assert_eq!(id, step);
        assert_eq!(key, forward);
        assert_eq!(
            cmd,
            if idx == 0 {
                "metadata-contract-bank-start"
            } else {
                keys[idx - 1]
            }
        );
        for (dir, hash) in [
            (Direction::Execute, forward),
            (Direction::Compensate, reverse),
        ] {
            assert_eq!(
                receipt_key(&OrgId::parse(ORG)?, &PrefixedUlid::parse(RUN)?, step, dir)?,
                hash
            );
        }
        CommandReceiptId::parse(receipt)?;
        JournalEntryId::parse(entry)?;
        PrefixedUlid::parse(record)?;
        let result: Value = serde_json::from_str(raw)?;
        let data = result.get("data").unwrap_or(&result);
        assert_eq!(
            data,
            &json!({"aggregateId":RUN,"entryId":entry,"reviewReason":null,"status":if step==THIRD{"completed"}else{"running"}})
        );
    }
    Ok(())
}

pub(super) const LOCAL_RUN: &str = "run_01J00000000000000000000099";
pub(super) const INSERT_RUN:&str="INSERT INTO agt_scenario_runs(org_id,id,run_id,scenario_code,plan_jcs,total_steps,completed_steps,status)
 VALUES($1,'run_01J00000000000000000000099',$2,'bank_categorization','{}',1,0,'running')";
pub(super) const INSERT_TERMS:&str="INSERT INTO agt_bank_grant_terms(org_id,id,account_id,grantor_id,authorization_jcs,expires_at_ms,revoked)
 VALUES($1,'grt_01J00000000000000000000099',$2,'act_01J00000000000000000000099','{}',4000000000000,FALSE)";
pub(super) const INSERT_MEMORY:&str="INSERT INTO org_categorization_memory(org_id,id,party_id,account_id,category,purpose_key,confirmed_count)
 VALUES($1,'mem_01J00000000000000000000099',$2,$3,'62','Other',5)";
pub(super) const INSERT_STEP:&str="INSERT INTO agt_idempotency_records(org_id,id,scenario_run_id,step_id,direction,idempotency_key,receipt_id,lease_status)
 VALUES($1,'rec_01J00000000000000000000099',$2,'other','execute','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',$3,'executed')";

pub(super) fn digest(v: &Value, org: &OrgId, rows: &[Effect]) -> Check {
    assert_eq!(v["org_id"], org.as_str());
    assert_eq!(v["posted_on"], "2026-03-15");
    let postings = v["postings"].as_array().ok_or("postings")?;
    assert_eq!(postings.len(), rows.len());
    for row in rows {
        assert!(postings.contains(&json!({"org_id":ORG,"receipt_id":row.2,"posted_on":"2026-03-15","amount":{"minor":"43","currency":"USD"},"category":"62"})));
    }
    Ok(())
}
