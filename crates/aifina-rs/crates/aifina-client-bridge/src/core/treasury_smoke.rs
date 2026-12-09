//! Exercise the real native CommandBus, including its durable receipt and query path.
#[path = "../../../aifina-wasm-host/tests/support/posting_guest.rs"]
mod posting_guest;
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_pack_ru_bank::treasury_requests::{LIMITS, MANAGE};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};

#[tokio::test]
async fn treasury_request_smoke_native_limit_receipt_and_view()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let id = PrefixedUlid::generate("lim")?;
    let dir = PrefixedUlid::generate("dir")?;
    let article = PrefixedUlid::generate("art")?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',TRUE,'/')",[org.as_str(),dir.as_str()])?;
    db.execute("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',TRUE,'/',FALSE,'CF_OP','DEDUCTIBLE_100')",[org.as_str(),article.as_str()])?;
    tx.commit()?;
    let amount = json!({"minor":"3200","currency":"RUB"});
    let cmd = || {
        Call::new(
            MANAGE,
            "treasury-budget",
            json!({"id":id,"limit":amount,"articleId":article,"directionId":dir,"periodMonth":"2026-12","policy":"SIGNAL"}),
        )
    };
    let first = dispatch_command(&init.core, envelope(&org, cmd())?).await?;
    assert_eq!(first.aggregate_id, id.as_str());
    assert!(
        dispatch_command(&init.core, envelope(&org, cmd())?)
            .await?
            .idempotency_replayed
    );
    let lines: Value = (callbacks!(query, init.core))(LIMITS, json!({})).await?;
    assert_eq!(lines[0]["limit"], amount);
    assert_eq!(lines[0]["reserved"]["minor"], "0");
    Ok(())
}

#[tokio::test]
async fn forecast_native_command_receipt_and_ninety_day_projection()
-> Result<(), Box<dyn std::error::Error>> {
    use aifina_pack_ru_bank::forecast::{GENERATE, VIEW};
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    tx.commit()?;
    let args = json!({"asOfDay":"2026-06-05","currency":"RUB","horizonDays":90});
    let cmd = || envelope(&org, Call::new(GENERATE, "forecast-native", args.clone()));
    let first = dispatch_command(&init.core, cmd()?).await?;
    let repeat = dispatch_command(&init.core, cmd()?).await?;
    assert!(repeat.idempotency_replayed);
    assert_eq!(first.aggregate_id, repeat.aggregate_id);
    let snap: Value = (callbacks!(query, init.core))(VIEW, args).await?;
    assert_eq!(snap["id"], first.aggregate_id);
    assert_eq!(
        snap["dailySeries"].as_array().ok_or("daily series")?.len(),
        90
    );
    assert_eq!(
        snap["minBalance"]["p10"],
        json!({"currency":"RUB","minor":"0"})
    );
    Ok(())
}

#[tokio::test]
async fn primary_doc_native_receipt_and_rollback() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    tx.conn()?.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", org.as_str()),
    )?;
    let ext = aifina_core::ExtensionId::generate();
    let manifest = |required| -> Result<String, Box<dyn std::error::Error>> {
        Ok(canonicalize_jcs_string(
            &json!({"postingHook":{"priority":1,"componentHex":hex::encode(posting_guest::guest(required,"RUB")?)}}),
        )?)
    };
    tx.conn()?.execute_batch(
        &aifina_testkit::journal_fixture::cash_and_receivable_accounts(org.as_str(), "RUB"),
    )?;
    tx.conn()?.execute(
        "INSERT INTO ext_plugin VALUES(?1,1,'demo','1','1',?2,'ACTIVE','third_party_wasm',FALSE)",
        (ext.as_str(), manifest(0)?),
    )?;
    tx.conn()?.execute(
        "INSERT INTO ext_plugin_org VALUES(?1,?2,1,'demo',TRUE,NULL,NULL)",
        (ext.as_str(), org.as_str()),
    )?;
    tx.commit()?;
    let create: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let id = &create["document"]["header"]["id"];
    let send = async |c: Call| -> Result<_, Box<dyn std::error::Error>> {
        Ok(dispatch_command(&init.core, envelope(&org, c)?)
            .await?
            .idempotency_replayed)
    };
    send(Call::new(
        "docs.create_primary",
        "primary-draft",
        create.clone(),
    ))
    .await?;
    let mut post: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/post.json"
    ))?;
    post["docId"] = id.clone();
    let mut stale = post.clone();
    stale["expectedDraftRevision"] = json!(0);
    assert!(
        send(Call::new("docs.post_primary", "primary-stale", stale))
            .await
            .is_err()
    );
    let cmd = || Call::new("docs.post_primary", "primary-post", post.clone());
    assert!(send(cmd()).await.is_err());
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let partial:(i64,i64,i64)=tx.conn()?.query_row("SELECT (SELECT COUNT(*) FROM local_cmd_receipt WHERE command_type='docs.post_primary'),(SELECT COUNT(*) FROM fin_journal_line),(SELECT COUNT(*) FROM accum_generic_movement)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(partial, (0, 0, 0));
    tx.conn()?.execute(
        "UPDATE ext_plugin SET manifest=?2 WHERE id=?1",
        (ext.as_str(), manifest(14884)?),
    )?;
    tx.commit()?;
    assert!(!send(cmd()).await?);
    assert!(send(cmd()).await?);
    let observed: Value = (callbacks!(query, init.core))("docs.primary", json!({"id":id})).await?;
    assert_eq!(observed, create["document"]);
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let facts:(i64,i64,i64)=tx.conn()?.query_row("SELECT (SELECT count(*) FROM local_cmd_receipt WHERE command_type='docs.post_primary'),count(*),sum(amount_minor) FROM accum_generic_movement WHERE org_id=?1",[org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let added:(i64,i64)=tx.conn()?.query_row("SELECT count(*),sum(amount_minor) FROM fin_journal_line WHERE book_code='MGMT' AND side='debit' AND currency='RUB' AND account_version_id=?1",[aifina_testkit::journal_fixture::CASH_VERSION],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(added, (1, 17));
    assert_eq!(facts, (1, 1, 12200));
    Ok(())
}
