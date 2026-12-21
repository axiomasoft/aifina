//! C0 reference resolution and the monthly reserve report.
use super::*;
use aifina_ports::{QueryPage, QueryRequest};
use serde_json::json;

/// Abilities for live and archived reads.
pub fn query_ability(view: &str) -> Option<&'static str> {
    matches!(
        view,
        "ent.reference" | "ent.status" | "ent_stock_reserve" | "ent_price_lookup"
    )
    .then_some("doc.primary.read")
}

/// Read a scoped projection inside a host tenant transaction.
pub async fn query(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: QueryRequest,
    pg: bool,
) -> Result<QueryPage> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(&q.view_key), !pg)?;
    db.verify_org(ctx).await?;
    let live = enabled(db, ctx).await?;
    if !live
        && q.view_key != "ent.status"
        && db
            .query_rows(
                "SELECT id FROM ext_plugin_org WHERE org_id=$1 AND id=$2 AND plugin_key=$3",
                vec![ctx.org_id.as_str().into(), EXT.into(), SLOT.into()],
            )
            .await?
            .is_empty()
    {
        return Err(missing());
    }
    let data = match q.view_key.as_str() {
        "ent.status" => json!({"status":if live {"ACTIVE"} else {"READ_ONLY"},
            "capabilities":if live {package::source()?["capabilities"].clone()} else {json!([])}}),
        "ent.reference" => {
            let id = PrefixedUlid::parse(q.filters["id"].as_str().ok_or_else(missing)?)
                .map_err(invalid)?;
            let table = match id.prefix() {
                "prj" => "ent_project",
                "ctr" => "ent_contract",
                "csg" => "ent_contract_stage",
                "ord" => "ent_sales_order",
                _ => return Err(missing()),
            };
            let mut args = scope(ctx);
            args.push(id.as_str().into());
            let sql = if live {
                let col = if table == "ent_project" { "name" } else { "id" };
                format!(
                    "SELECT {col} AS label FROM {table} WHERE tenant_id=$1 AND org_id=$2 AND id=$3"
                )
            } else {
                format!("SELECT t.display_name AS label FROM axioma_ref_tombstone t JOIN {table} e ON e.tenant_id=t.tenant_id AND e.id=t.ref_id
                   WHERE e.tenant_id=$1 AND e.org_id=$2 AND t.ref_id=$3 AND t.entity_type='{table}'")
            };
            let rows = db.query_rows(&sql, args).await?;
            let label = rows.first().ok_or_else(missing)?.text("label")?;
            json!({"id":id,"name":label,"archived":!live})
        }
        "ent_stock_reserve" => {
            let item = key(&q.filters, "itemId", "sku")?;
            let mut params = scope(ctx);
            params.push(item.into());
            let rows=db.query_rows("SELECT bucket_month,qty_micro FROM ent_acc_stock_reserve_tot WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 ORDER BY bucket_month",params).await?;
            let buckets=rows.iter().map(|r|Ok(json!({"month":r.text("bucket_month")?,"qtyMicro":r.i("qty_micro")?.to_string()}))).collect::<Result<Vec<_>>>()?;
            json!({"itemId":item,"buckets":buckets})
        }
        "ent_price_lookup" => pricing::lookup(db, ctx, &q.filters).await?,
        _ => return Err(missing()),
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}
