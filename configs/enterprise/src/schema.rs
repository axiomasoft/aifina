//! One physical projection per declared catalog, document and register.
use crate::{Result, invalid, package::source};
use aifina_schema_gen::{
    dual_db_ddl_generator::{DualDbDdlCompiler, LogicalType::*, TableSpec, ix, req, uq},
    entity_envelope::AxiomaEntityEnvelope,
};

fn tables() -> Result<Vec<TableSpec>> {
    let c = source()?;
    let id = |n| req(n, PrefixedUlid);
    let text = |n| req(n, CanonicalText);
    let mut tables = Vec::new();
    for (name, prefix, check, sync, mut cols, indexes) in [
        (
            "ent_project",
            "prj",
            "substr(id,1,4)='prj_'",
            "MASTER_BIDI",
            vec![text("name")],
            vec![],
        ),
        (
            "ent_contract",
            "ctr",
            "substr(id,1,4)='ctr_'",
            "MASTER_BIDI",
            vec![id("project_id")],
            vec![ix(
                "ent_contract_project",
                vec!["tenant_id", "org_id", "project_id"],
            )],
        ),
        (
            "ent_contract_stage",
            "csg",
            "substr(id,1,4)='csg_'",
            "MASTER_BIDI",
            vec![id("contract_id")],
            vec![ix(
                "ent_stage_contract",
                vec!["tenant_id", "org_id", "contract_id"],
            )],
        ),
        (
            "ent_sales_order",
            "ord",
            "substr(id,1,4)='ord_'",
            "DOC_OWNER_WINS",
            vec![
                id("stage_id"),
                req("economic_date", BusinessDate),
                req("lines", SignedJcsText),
                req("is_release", BoolFlag),
            ],
            vec![],
        ),
        (
            "ent_acc_stock_reserve_mov",
            "arm",
            "substr(id,1,4)='arm_'",
            "LEDGER_APPEND",
            vec![
                id("order_id"),
                id("item_id"),
                req("economic_date", BusinessDate),
                req("qty_micro", QtyMicroI64),
                req("active", BoolFlag),
            ],
            vec![
                ix(
                    "ent_reserve_pit",
                    vec![
                        "tenant_id",
                        "org_id",
                        "item_id",
                        "active",
                        "economic_date",
                        "order_id",
                    ],
                ),
                ix(
                    "ent_reserve_order",
                    vec!["tenant_id", "org_id", "order_id", "active"],
                ),
            ],
        ),
        (
            "ent_acc_stock_reserve_tot",
            "arm",
            "substr(id,1,4)='arm_'",
            "LOCAL_ONLY",
            vec![
                id("item_id"),
                // This key includes the current-balance sentinel, outside BusinessDate's
                // PostgreSQL range. Ordinary keys are always first-of-month.
                text("bucket_month").with_check(
                    "bucket_month='9999-12-01' OR (length(bucket_month)=10 AND
                     substr(bucket_month,1,4) BETWEEN '1900' AND '2999' AND
                     CAST(CAST(substr(bucket_month,1,4) AS INTEGER) AS TEXT)=substr(bucket_month,1,4) AND
                     substr(bucket_month,5,1)='-' AND substr(bucket_month,6,2) IN
                     ('01','02','03','04','05','06','07','08','09','10','11','12') AND
                     substr(bucket_month,8,3)='-01')"),
                req("qty_micro", QtyMicroI64).with_check("qty_micro >= 0"),
            ],
            vec![uq(
                "ent_reserve_bucket",
                vec!["tenant_id", "org_id", "item_id", "bucket_month"],
            )],
        ),
        (
            "ent_price_list",
            "prc",
            "substr(id,1,4)='prc_'",
            "DOC_OWNER_WINS",
            vec![
                req("effective_date", BusinessDate),
                text("currency"),
                text("rounding_mode"),
                req("lines", SignedJcsText),
                text("payload_sha256"),
                req("known_at", UnixEpochMsI64),
            ],
            vec![],
        ),
        (
            "ent_info_price_bitemp",
            "pbt",
            "substr(id,1,4)='pbt_'",
            "LEDGER_APPEND",
            vec![
                id("price_list_id"),
                id("item_id"),
                text("currency"),
                req("price_minor", MoneyMinorI64).with_check("price_minor >= 0"),
                text("rounding_mode"),
                req("effective_date", BusinessDate),
                req("known_at", UnixEpochMsI64),
            ],
            vec![ix(
                "ent_price_bitemp_lookup",
                vec![
                    "tenant_id",
                    "org_id",
                    "item_id",
                    "currency",
                    "effective_date",
                    "known_at",
                ],
            )],
        ),
    ] {
        let entity = if prefix == "arm" {
            "ent_acc_stock_reserve"
        } else {
            name
        };
        if c["physical"][entity] != format!("{prefix}_") {
            return Err(invalid(name));
        }
        cols.insert(0, id("org_id"));
        let mut spec = AxiomaEntityEnvelope::standard(prefix, sync)
            .build_table(name, cols, indexes)
            .map_err(invalid)?;
        spec.columns[1] = id("id").with_check(check);
        tables.push(spec);
    }
    Ok(tables)
}

pub(super) fn compile(pg: bool) -> Result<String> {
    let mut ddl = String::new();
    let active = "EXISTS (SELECT 1 FROM ext_plugin_org WHERE org_id=NEW.org_id AND plugin_key='conf:enterprise' AND enabled)";
    if pg {
        ddl.push_str(&format!("CREATE OR REPLACE FUNCTION public.ent_write_gate() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog,public AS $$
            BEGIN IF NOT {active} THEN RAISE EXCEPTION 'READ_ONLY' USING ERRCODE='42501'; END IF; RETURN NEW; END; $$;\n"));
    }
    for spec in tables()? {
        let n = spec.name;
        if pg {
            ddl.push_str(&DualDbDdlCompiler::compile_pg19(&spec).map_err(invalid)?);
            ddl.push_str(&format!("CREATE OR REPLACE TRIGGER ent_write_gate BEFORE INSERT OR UPDATE ON public.{n} FOR EACH ROW EXECUTE FUNCTION public.ent_write_gate();\n"));
        } else {
            ddl.push_str(&DualDbDdlCompiler::compile_sqlite_strict(&spec).map_err(invalid)?);
            // The raw-table authorizer admits row reads only from the envelope's
            // own generated view triggers. They already enforce the bound org.
            let active = active.replace("NEW.org_id", "axioma_current_org_id()");
            for op in ["INSERT", "UPDATE"] {
                ddl.push_str(&format!(
                    "CREATE TRIGGER IF NOT EXISTS {n}_gate_{op} BEFORE {op} ON _raw_{n}
                    WHEN NOT {active} BEGIN SELECT RAISE(ABORT,'READ_ONLY'); END;\n"
                ));
            }
        }
    }
    Ok(ddl)
}
