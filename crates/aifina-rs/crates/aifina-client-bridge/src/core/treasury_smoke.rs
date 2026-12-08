//! Exercise the real native CommandBus, including its durable receipt and query path.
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
