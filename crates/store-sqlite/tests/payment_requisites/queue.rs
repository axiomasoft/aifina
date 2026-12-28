//! Exercise production create, enqueue and worker claim. No network transport.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use rusqlite::Connection;
use aifina_store_sqlite::engines::bank::{
    proxyma::{Approval, DRAFT_APPROVAL},
    storage::DRAFT,
};

fn activate(db: &Connection, ctx: &TenantCtx) -> Test<PaymentRules> {
    let (bytes, archive) = payment_catalog::signed(&catalog()?)?;
    let hash = hex::encode(Sha256::digest(&bytes));
    db.execute_batch(
        "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
        VALUES('tax_01J00000000000000000000001','RU','COUNTRY','Fixture','RUB','2020-01-01');",
    )?;
    db.execute("INSERT INTO regc_package VALUES('tax_01J00000000000000000000002',1,'1.0.0','stable','global',2,'{}',?1,'federal_base')",[&hash])?;
    db.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,
        status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
        VALUES ('tax_01J00000000000000000000003',?1,?2,'bank','tax_01J00000000000000000000001','1.0.0',?3,?4,'ACTIVE',1,1,
        'tax_01J00000000000000000000002',?5,'{}',?6,'{}')",
        (ctx.tenant_id.as_str(),ctx.org_id.as_str(),hash,STANDARD.encode(&archive.signature),std::str::from_utf8(&archive.manifest)?,bytes))?;
    Ok(PaymentRules::from_pack(&archive)?)
}

fn approval(dir: &std::path::Path, c: &TenantCtx, party: &PartyId) -> Test<Approval> {
    let root = dir.join(c.org_id.as_str()).join(party.as_str());
    std::fs::create_dir_all(&root)?;
    let dest = json!({"account":"03100643000000018600","bic":"017003983"});
    std::fs::write(
        root.join("2026-04-14.json"),
        canonicalize_jcs_bytes(&json!({
        "orgId":c.org_id,"payeeId":party,"paymentDate":DATE,"observedAtMs":1,"validUntilMs":100000,
        "accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE","activeInn":"7707083893",
        "activeBic":"017003983","owned":dest,"registered":dest}))?,
    )?;
    Ok(Approval {
        registry_dir: dir.into(),
        proof: aifina_ports::HumanActorProof {
            actor_user_id: c.actor_id.clone(),
            session_id: c.session_id.clone(),
            proof_token: "mfa-step-up-token".into(),
            issued_at_epoch_seconds: 1,
            max_age_seconds: 300,
        },
        evidence: aifina_authz::TrustedMfaEvidence {
            actor_user_id: c.actor_id.clone(),
            session_id: c.session_id.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: 1,
            payment_scope: Some((c.org_id.clone(), PaymentId::parse(ID)?)),
            bound_operation: Some("bank.draft.push_unsigned".into()),
            bound_amount_minor: Some(1250050),
            bound_account: Some("03100643000000018600".into()),
        },
    })
}

#[tokio::test]
async fn sealed_claim_rechecks_active_directory_and_saved_form() -> Test {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("db");
    std::fs::create_dir(&home)?;
    let open = || {
        SqliteLifecycleHost::open(
            home.join("orders.db"),
            &[7; 32].into(),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )
    };
    let anchor = LocalAuthorityAnchor::initialize_new(
        dir.path().join("seal"),
        &home,
        AuthoritySealPayload {
            origin_lineage_id: "local".into(),
            active_lineage_id: "local".into(),
            expected_writer_epoch: 1,
            high_water_effect_seq: 0,
            high_water_doc_numbers: Default::default(),
        },
        &SigningKey::from_bytes(&[29; 32]),
    )?;
    let host = open()?;
    let mut ctx = TenantCtx {
        org_id: OrgId::from_parts(1, 0, 1),
        tenant_id: TenantId::from_parts(1, 0, 2),
        actor_id: ActorId::from_parts(1, 0, 3),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: "standalone_owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let party = PartyId::from_parts(1, 0, 5);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT,writer_epoch INTEGER) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'local',1);")?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",(ctx.org_id.as_str(),ctx.tenant_id.as_str()))?;
    db.execute_batch(&bank_day::parents(ctx.org_id.as_str()))?;
    let rules = activate(db, &ctx)?;
    for edit in bank_day::edits() {
        invalid(
            tax::command(db, &ctx, CREATE, &edit.body, &edit.idempotency, 1000)
                .expect_err("edited unified order"),
        );
    }
    let body = |req| -> Test<Value> {
        Ok(
            json!({"accountId":bank_day::BANK,"payeePartyId":party,"form":rules.build_budget(header()?,req)?}),
        )
    };
    for (req, field, bad) in [
        (SocialFund, "105", json!("45382001")),
        (SocialFund, "22", json!(UIN)),
        (SocialFund, "102", json!("0")),
        (SocialFund, "profiles", json!([])),
        (Other(UIN, "Сбор"), "22", json!("0")),
        (
            ThirdParty("7707083893", "0", "Плательщик"),
            "thirdPartyPayerJcs",
            Value::Null,
        ),
        (Garnishment(UIN, "1", 1205, "Выплата"), "20", json!("2")),
        (
            Garnishment(UIN, "1", 1205, "Выплата"),
            "garnished",
            json!({"minor":"1206","currency":"RUB"}),
        ),
    ] {
        let mut v = body(req)?;
        v["form"][field] = bad;
        invalid(tax::command(db, &ctx, CREATE, &v, "edit", 1000).expect_err(field));
    }
    let wrong = TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 99),
        ..ctx.clone()
    };
    let e = tax::command(db, &wrong, CREATE, &body(SocialFund)?, "wrong", 1000)
        .expect_err("tenant fence");
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let v = body(SocialFund)?;
    assert_eq!(
        tax::command(db, &ctx, CREATE, &v, "create", 1000)?,
        r#"{"aggregateId":"pay_01J00000000000000000000041","status":"DRAFT"}"#
    );
    let projection:String=db.query_row("SELECT order_kind||'/'||payer_status_101||'/'||payer_kpp_102||'/'||payee_kpp_103||'/'||kbk_104||'/'||municipality_105||'/'||uin_22||'/'||purpose_24 FROM bnk_payment_order_58n",[],|r|r.get(0))?;
    assert_eq!(
        projection,
        "BUDGET_SFR_TRAUMA_6911/08/770501001/770601001/79710212000061000160/45382000/0/087123456789"
    );
    ctx.correlation_id = CommandReceiptId::generate();
    let result = DRAFT_APPROVAL.sync_scope(Some(approval(dir.path(), &ctx, &party)?), || {
        tax::command(db, &ctx, DRAFT, &json!({"orderId":ID}), "upload", 1000)
    })?;
    assert_eq!(
        result,
        r#"{"aggregateId":"pay_01J00000000000000000000041","status":"QUEUED"}"#
    );
    db.execute("UPDATE tax_pack_install SET status='SUPERSEDED'", [])?;
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    let store = SqliteBankStore(Arc::new(open()?), Arc::new(RwLock::new(anchor)));
    let claim = || store.apply(&ctx, Transition::Claim("upload".into()), 2000);
    invalid(claim().await.err().ok_or("inactive evidence")?);
    let tx = store.0.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("UPDATE tax_pack_install SET status='ACTIVE'", [])?;
    db.execute(
        "UPDATE bnk_sync_job SET request_jcs=replace(request_jcs,'45382000','45382001')",
        [],
    )?;
    tx.commit()?;
    invalid(claim().await.err().ok_or("edited queue")?);
    // Even matching copies must pass the live validator after restart.
    for (field, bad) in [
        ("22", json!("10000000000000000002")),
        ("24", json!("Сбор//ВЗС//12-05//")),
        ("24", json!(format!("//ВЗС//12-05//{}", "Ж".repeat(197)))),
        ("20", json!("4")),
    ] {
        let mut saved = body(Garnishment(UIN, "3", 1205, "Сбор"))?;
        if field == "24" {
            saved["form"]["purpose"] = bad.to_owned();
        }
        saved["form"][field] = bad;
        let tx = store.0.begin_immediate_write().await?;
        overwrite(tx.conn()?, &saved["form"])?;
        tx.commit()?;
        invalid(claim().await.err().ok_or(field)?);
    }
    let tx = store.0.begin_immediate_write().await?;
    overwrite(tx.conn()?, &v["form"])?;
    tx.commit()?;
    let Progress::Ready(work) = claim().await? else {
        return Err("no reservation".into());
    };
    let Operation::Draft { order, form_jcs } = work.operation else {
        return Err("not a draft".into());
    };
    assert_eq!(order.payee_account20, "03100643000000018600");
    assert_eq!(order.purpose, "087123456789");
    let wire: Value = serde_json::from_str(&form_jcs)?;
    assert_eq!(wire["amount"], json!({"minor":"1250050","currency":"RUB"}));
    assert_eq!(wire["105"], "45382000");
    // Discard the claim before egress. Only a fenced unused answer permits fresh approval.
    recovery::unused(&store, &mut ctx, dir.path(), &party).await
}

fn overwrite(db: &Connection, form: &Value) -> Test {
    db.execute(
        "UPDATE bnk_payment_order_58n SET order_jcs=?1",
        [canonicalize_jcs_string(form)?],
    )?;
    db.execute(
        "UPDATE bnk_sync_job SET request_jcs=(SELECT order_jcs FROM bnk_payment_order_58n)",
        [],
    )?;
    Ok(())
}

#[path = "draft_recovery.rs"]
mod recovery;
