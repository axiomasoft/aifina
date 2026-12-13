//! Identical bank history, frozen Qwen projections and literal rank oracles.
#[expect(
    dead_code,
    reason = "Share the approval suite's independent human and live role setup"
)]
#[path = "../approval_restart/decision.rs"]
mod decision;
use aifina_api::authz_runtime::AuthzRuntime;
use aifina_core::{ActorKind, CommandReceiptId, Money, OrgId, PrefixedUlid, TenantCtx, TenantId};
use aifina_ports::{
    CommandBus, CommandEnvelope, HitlDecision, HumanActorProof, Proposal, QueryRequest,
    SemanticQuery, StructuredDiffPreview,
};
use aifina_store_sqlite::adapters::{
    hitl::{Action, Source},
    scenario,
};
use aifina_testkit::journal_fixture::cash_and_receivable_accounts;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const ORG: &str = "org_01J00000000000000000000001";
pub(super) const ACCOUNT: &str = "pay_01J00000000000000000000001";
pub(super) const PARTY: &str = "pty_01J00000000000000000000001";
pub(super) const FIRST: &str = "mem_01J00000000000000000000026";
pub(super) const MODEL: &str = "Qwen3-Embedding-0.6B@97b0c614be4d77ee51c0cef4e5f07c00f9eb65b3";
pub(super) const QUERY: &str = "Service fee";
pub(super) const DOC: &str = "doc_01J00000000000000000000023";
pub(super) const LINK: &str = "UPDATE doc_header SET party_id=$1 WHERE org_id=$2 AND id=$3";
pub(super) const STREAK: &str =
    "SELECT confirmed_count FROM org_categorization_memory WHERE org_id=$1 AND id=$2";
pub(super) const SAMPLES: [(&str, &str); 7] = [
    ("26", QUERY),
    ("60", "Consulting services"),
    ("61", "Consulting services"),
    ("70", "Warehouse lease"),
    ("71", "Warehouse lease"),
    ("80", QUERY),
    ("81", QUERY),
];

// Qwen3-Embedding-0.6B model.safetensors sha256
// 0437e45c94563b09e13cb7a64478fc406947a93cb34a7e05870fc8dcd48e23fd.
// Each key was tokenized alone, last hidden state of final token truncated
// to 512 dimensions, L2 normalized, scaled by 1024 and rounded to nearest.
pub(super) fn vector(text: &str) -> Check<Vec<i16>> {
    let v: Value = serde_json::from_str(include_str!("categorization_vectors.json"))?;
    Ok(serde_json::from_value(v[text].to_owned())?)
}
pub(super) fn memory_id(suffix: &str) -> String {
    format!("mem_01J000000000000000000000{suffix}")
}

pub(super) fn peers(c: &TenantCtx) -> [TenantCtx; 2] {
    [
        TenantCtx {
            org_id: OrgId::generate(),
            ..c.to_owned()
        },
        TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            ..c.to_owned()
        },
    ]
}

pub(super) fn history(reverse: bool) -> String {
    let mut sql=format!("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref)
        VALUES('{ORG}','pay_01J00000000000000000000099','bank','vault-key');
        INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES
        ('{ORG}','{ACCOUNT}','pay_01J00000000000000000000099','12345678901234567890','123456789','USD'),
        ('{ORG}','pay_01J00000000000000000000002','pay_01J00000000000000000000099','12345678901234567891','123456789','USD');
        INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES
        ('{ORG}','{PARTY}',1,'org','Rare','rare','{{}}',TRUE,FALSE,'/'),
        ('{ORG}','pty_01J00000000000000000000002',1,'org','Other','other','{{}}',TRUE,FALSE,'/');");
    let mut rows = [
        ("26", 1, 1, "Service fee", "26", 20),
        ("44", 1, 1, "Rent", "44", 21),
        ("51", 1, 2, "Monthly   FEE", "51", 7),
        ("60", 1, 2, "Consulting services", "60", 2),
        ("61", 1, 2, "Consulting services", "61", 3),
        ("70", 1, 2, "Warehouse lease", "20", 4),
        ("71", 1, 2, "Warehouse lease", "60", 10),
        ("80", 1, 1, "Monthly fee", "80", 0),
        ("81", 2, 1, "Monthly fee", "81", 999),
    ];
    if reverse {
        rows.reverse();
    }
    for (id, account, party, purpose, category, count) in rows {
        sql.push_str(&format!("INSERT INTO org_categorization_memory(org_id,id,account_id,party_id,purpose_key,category,confirmed_count)
          VALUES('{ORG}','{}','pay_01J0000000000000000000000{account}','pty_01J0000000000000000000000{party}','{purpose}','{category}',{count});",memory_id(id)));
    }
    sql
}

pub(super) fn request(filters: Value) -> QueryRequest {
    QueryRequest {
        view_key: scenario::MEMORY.into(),
        filters,
        limit: 1,
        cursor: None,
    }
}
pub(super) fn filters(hybrid: bool) -> Check<Value> {
    let mut v = json!({"accountId":ACCOUNT,"partyId":PARTY,"purpose":" monthly fee "});
    if hybrid {
        v["embedding"] = json!({"modelRevision":MODEL,"values":vector(QUERY)?});
    }
    Ok(v)
}
pub(super) fn expect(rows: &[(&str, i64)]) -> Value {
    json!({"categories":rows.iter().map(|(category,score)|json!({"category":category,"score":score})).collect::<Vec<_>>()})
}
pub(super) const LEXICAL: [(&str, i64); 3] = [("44", 16393442), ("51", 16393442), ("26", 16129032)];
pub(super) const HYBRID: [(&str, i64); 6] = [
    ("26", 32522474),
    ("44", 16393442),
    ("51", 16393442),
    ("60", 16129032),
    ("61", 15873015),
    ("20", 15625000),
];
const EDITED: [(&str, i64); 5] = [
    ("44", 16393442),
    ("51", 16393442),
    ("60", 16393442),
    ("61", 16129032),
    ("20", 15873015),
];

pub(super) async fn verify(
    q: &impl SemanticQuery,
    c: &TenantCtx,
    foreign: &[TenantCtx],
    edited: bool,
) -> Check {
    for hybrid in [false, true] {
        let expected: &[(&str, i64)] = match (edited, hybrid) {
            (false, false) => &LEXICAL,
            (false, true) => &HYBRID,
            (true, false) => &[("44", 16393442), ("51", 16393442)],
            (true, true) => &EDITED,
        };
        let page = q.execute(c, request(filters(hybrid)?)).await?;
        eprintln!("edited={edited} hybrid={hybrid} {}", page.data);
        assert_eq!(page.data, expect(expected));
        assert!(page.next_cursor.is_none());
        for other in foreign {
            assert_eq!(
                q.execute(other, request(filters(hybrid)?)).await?.data,
                expect(&[])
            );
        }
    }
    Ok(())
}

pub(super) async fn denied(
    q: &impl SemanticQuery,
    c: &TenantCtx,
    input: Value,
    status: u16,
    code: &str,
) -> Check {
    let err = q
        .execute(c, request(input))
        .await
        .err()
        .ok_or("unexpected memory access")?;
    assert_eq!((err.status, err.code.as_str()), (status, code), "{err}");
    Ok(())
}

pub(super) async fn invalid_requests(q: &impl SemanticQuery, c: &TenantCtx) -> Check {
    let mut wrong = filters(true)?;
    wrong["embedding"]["modelRevision"] = json!("unknown");
    let mut cases = vec![wrong, json!({})];
    for values in [
        json!(vec![0; 512]),
        json!(vec![1; 511]),
        json!(vec![1; 513]),
        json!(vec![32768; 512]),
        json!("malformed"),
    ] {
        let mut v = filters(false)?;
        v["embedding"] = json!({"modelRevision":MODEL,"values":values});
        cases.push(v);
    }
    for v in cases {
        denied(q, c, v, 422, "aifina.validation.invalid_payload").await?;
    }
    let unknown = TenantCtx {
        active_role_id: "unassigned".into(),
        ..c.to_owned()
    };
    denied(q, &unknown, json!({}), 403, "aifina.authz.access_denied").await
}

pub(super) fn accounts() -> String {
    let base = cash_and_receivable_accounts(ORG, "USD");
    let alt = base.replace("051'", "044'").replace("062'", "068'");
    base.replace("'51'", "'26'") + &alt.replace("'51'", "'44.01'").replace("'62'", "'68'")
}

pub(super) async fn draft(bus: &dyn CommandBus, c: &TenantCtx) -> Check {
    let commands: Vec<(String, Value)> = serde_json::from_str(include_str!(
        "../../../aifina-client-bridge/tests/fixtures/confirmation_draft.json"
    ))?;
    for (key, body) in commands {
        let receipt = bus
            .dispatch(
                &decision::person(c),
                CommandEnvelope {
                    command_key: key,
                    idempotency_key: CommandReceiptId::generate().to_string(),
                    payload: body,
                },
            )
            .await?;
        assert!(!receipt.idempotency_replayed);
    }
    Ok(())
}

pub(super) async fn edit(bus: &dyn CommandBus, c: &TenantCtx) -> Check {
    let agent = TenantCtx {
        actor_kind: ActorKind::Ai,
        active_role_id: "chief_accountant".into(),
        ..c.to_owned()
    };
    let human = decision::person(&agent);
    let auth = AuthzRuntime::default();
    for actor in [&agent, &human] {
        decision::grant(&auth, actor)?;
    }
    let source: Source = serde_json::from_str(include_str!(
        "../../../aifina-client-bridge/tests/fixtures/confirmation_source.json"
    ))?;
    let proposal = Proposal {
        plan_id: PrefixedUlid::generate("pln")?,
        org_id: c.org_id.to_owned(),
        initiator_actor_id: agent.actor_id.to_owned(),
        source_session_id: agent.session_id.to_owned(),
        ability_key: "doc.primary.post".into(),
        target_id: PrefixedUlid::parse(DOC)?,
        revision: 1,
        preview: StructuredDiffPreview {
            before: Money::zero(source.gross.currency),
            after: source.gross,
            rate: Some(source.rate),
            rounding_mode: source.rounding,
        },
    };
    let now = jiff::Timestamp::now();
    let authorize: Arc<aifina_store_sqlite::adapters::hitl::CommitAuthorizer> =
        Arc::new(move |ctx, ms| {
            let (_, denial) = auth.evaluate_and_record_trace(
                ctx,
                "doc.primary.post",
                &Default::default(),
                ms / 1000,
            )?;
            denial.map_or(Ok(()), Err)
        });
    let action = |account: &str| Action {
        authorize: Arc::clone(&authorize),
        proposal: proposal.clone(),
        token_digest: [57; 32],
        expires: now.as_millisecond() + 300000,
        source: source.clone(),
        account: account.into(),
        initial_account: "26".into(),
        choice: None,
        response: "{}".into(),
    };
    action("26")
        .dispatch(bus, &agent, CommandReceiptId::generate().to_string())
        .await?;
    let mut commit = action("44.01");
    let choice = HitlDecision::EditAndCommit {
        after: source.gross,
    };
    let proof = HumanActorProof {
        actor_user_id: human.actor_id.to_owned(),
        session_id: human.session_id.to_owned(),
        issued_at_epoch_seconds: now.as_second(),
        proof_token: PrefixedUlid::generate("mfa")?.to_string(),
        max_age_seconds: 300,
    };
    let evidence = serde_json::from_value(
        json!({"actorUserId":human.actor_id,"sessionId":human.session_id,
        "issuedAtEpochSeconds":now.as_second(),"factorKind":"webauthn_passkey","verified":true,"boundOperation":commit.challenge(&choice)?}),
    )?;
    commit.choice = Some((choice, proof, evidence));
    commit
        .dispatch(bus, &human, CommandReceiptId::generate().to_string())
        .await?;
    Ok(())
}
