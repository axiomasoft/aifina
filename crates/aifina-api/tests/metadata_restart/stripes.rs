//! Contended commits on two resources in opposite input order.
use super::{DB, command, ctx, open, query};
use aifina_core::{PrefixedUlid, TenantCtx};
use aifina_store_pg::PgPool;
use aifina_testkit::{
    TestPg19,
    number_scenario::{post, prepare},
};
use serde_json::json;
use std::sync::Arc;
use tokio::{
    sync::Barrier,
    task::JoinSet,
    time::{Duration, timeout},
};

pub(super) async fn exercise(pg: &TestPg19, c: &TenantCtx) -> Result<(), String> {
    let admin = PgPool::connect(&pg.dsn(DB, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    let (pool, bus, reads) = open(pg, &[c]).await?;
    let bus = Arc::new(bus);
    let direction = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let resource = |item: &str| json!({"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000018","itemVariantId":item});
    let a = resource("sku_01J00000000000000000000013");
    let b = resource("sku_01J00000000000000000000014");
    let seed = prepare(
        &mut async |call| command(&bus, c, call).await,
        &direction,
        &[(a.clone(), 1600), (b.clone(), 1600)],
        "REGISTER_MOVEMENT",
    )
    .await?;
    // The trigger runs when the first movement is flushed, after allocation and both slot updates.
    sqlx::raw_sql("CREATE FUNCTION metadata_test_abort() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected posting abort'; END $$; CREATE TRIGGER metadata_test_abort BEFORE INSERT ON accum_generic_movement FOR EACH ROW EXECUTE FUNCTION metadata_test_abort()").execute(&admin).await.map_err(|e|e.to_string())?;
    let before:i64=sqlx::query_scalar("SELECT last_number FROM doc_number_sequence WHERE org_id=$1 AND doc_type='REGISTER_MOVEMENT'").bind(c.org_id.as_str()).fetch_one(&admin).await.map_err(|e|e.to_string())?;
    assert!(command(&bus, c, post(&seed)).await.is_err());
    let after:i64=sqlx::query_scalar("SELECT last_number FROM doc_number_sequence WHERE org_id=$1 AND doc_type='REGISTER_MOVEMENT'").bind(c.org_id.as_str()).fetch_one(&admin).await.map_err(|e|e.to_string())?;
    assert_eq!(before, after);
    assert_eq!(
        query(&reads, c, "doc.header", json!({"docId":seed})).await?["status"],
        "DRAFT"
    );
    sqlx::raw_sql("DROP TRIGGER metadata_test_abort ON accum_generic_movement; DROP FUNCTION metadata_test_abort()").execute(&admin).await.map_err(|e|e.to_string())?;
    command(&bus, c, post(&seed)).await?;
    let barrier = Arc::new(Barrier::new(16));
    let mut tasks = JoinSet::new();
    for index in 0..16 {
        let inputs = if index % 2 == 0 {
            [(a.clone(), -100), (b.clone(), -100)]
        } else {
            [(b.clone(), -100), (a.clone(), -100)]
        };
        let doc = prepare(
            &mut async |call| command(&bus, c, call).await,
            &direction,
            &inputs,
            "REGISTER_MOVEMENT",
        )
        .await?;
        let barrier = barrier.clone();
        let bus = bus.clone();
        let mut tenant = c.clone();
        tenant.correlation_id = ctx().correlation_id;
        tasks.spawn(async move {
            barrier.wait().await;
            command(&bus, &tenant, post(&doc)).await
        });
    }
    timeout(Duration::from_secs(30), async {
        while let Some(join) = tasks.join_next().await {
            join.map_err(|e| e.to_string())??;
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;
    for resource in [a, b] {
        let sku = resource["itemVariantId"].as_str().ok_or("missing item")?;
        let rows:Vec<i64>=sqlx::query_scalar("SELECT available_qty_micro FROM inv_availability_slot WHERE org_id=$1 AND item_variant_id=$2").bind(c.org_id.as_str()).bind(sku).fetch_all(&admin).await.map_err(|e|e.to_string())?;
        assert_eq!(rows.len(), 16);
        assert!(rows.iter().all(|n| *n >= 0));
        let movements:Vec<(i64,i64)>=sqlx::query_as("SELECT movement_sign,qty_micro FROM accum_generic_movement WHERE org_id=$1 AND item_variant_id=$2").bind(c.org_id.as_str()).bind(sku).fetch_all(&admin).await.map_err(|e|e.to_string())?;
        let net: i128 = movements
            .into_iter()
            .map(|(sign, qty)| i128::from(sign) * i128::from(qty))
            .sum();
        assert_eq!(net, 0);
        assert_eq!(rows.into_iter().map(i128::from).sum::<i128>(), net);
    }
    pool.close().await;
    admin.close().await;
    Ok(())
}
