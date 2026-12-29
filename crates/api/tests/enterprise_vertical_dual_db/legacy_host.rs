//! Legacy Dual-DB test harness moved out of `aifina-config-enterprise` so the
//! configuration crate remains pure over `aifina-sdk` with zero internal infra deps.

use aifina_config_enterprise::{
    CONFIG_YAML, ORDER_TEMPLATE, command_ability, config_source, dispatch, invoice_source, query,
};
use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_docs::posting_sandbox::PostingSandbox;
use aifina_ledger::adapters::queries::MetadataQuery;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, DualDbSqlTx, QueryPage, QueryRequest,
    SemanticQuery,
};
use aifina_schema_gen::{
    dual_db_ddl_generator::{DualDbDdlCompiler, LogicalType::*, TableSpec, ix, req, uq},
    entity_envelope::AxiomaEntityEnvelope,
};
use aifina_store_sqlite::{
    adapters::metadata::query_metadata, standalone_db_opener::SqliteLifecycleHost,
};
use aifina_studio::application::bundle_service::AxiomaIrBundle;
use aifina_wasm_host::WasmHostRuntime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

type Result<T> = std::result::Result<T, ProblemDetails>;
const SLOT: &str = "conf:enterprise";
const EXT: &str = "ext_01J00000000000000000000ENT";
const CURRENT: &str = "9999-12-01";

fn invalid(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.enterprise.invalid", "Invalid Enterprise data")
        .with_status(422)
}

fn conflict(code: &'static str) -> ProblemDetails {
    ProblemDetails::from_code(code, "Enterprise state conflict").with_status(409)
}

fn missing() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.enterprise.not_found",
        "Enterprise reference not found",
    )
    .with_status(404)
}

fn unavailable(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.unavailable", "Local storage unavailable")
        .with_status(503)
}

fn ledger(node: &Value, parent: Option<&str>, entries: &mut Value) -> Result<()> {
    for (collection, kind) in [
        ("catalogs", "catalog"),
        ("documents", "document"),
        ("headerFields", "field"),
        ("lineCollections", "line_collection"),
        ("fields", "field"),
        ("proCodeHooks", "hook"),
        ("accumulationRegisters", "accumulation_register"),
        ("reports", "report"),
        ("roles", "role"),
    ] {
        for child in node[collection].as_array().into_iter().flatten() {
            let uid = child["irUid"]
                .as_str()
                .or_else(|| child["hookUid"].as_str())
                .ok_or_else(|| invalid(collection))?;
            let symbol = child["key"]
                .as_str()
                .or_else(|| child["handlerSymbol"].as_str());
            entries[uid] = json!({"kind":kind,"symbol":symbol,"parentUid":parent,"state":"active"});
            ledger(child, Some(uid), entries)?;
        }
    }
    Ok(())
}

fn tables() -> Result<Vec<TableSpec>> {
    let c = config_source()?;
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
                text("bucket_month").with_check(
                    "bucket_month='9999-12-01' OR (length(bucket_month)=10 AND
                     substr(bucket_month,1,4) BETWEEN '1900' AND '2999' AND
                     CAST(CAST(substr(bucket_month,1,4) AS INTEGER) AS TEXT)=substr(bucket_month,1,4) AND
                     substr(bucket_month,5,1)='-' AND substr(bucket_month,6,2) IN
                     ('01','02','03','04','05','06','07','08','09','10','11','12') AND
                     substr(bucket_month,8,3)='-01')",
                ),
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

fn compile_ddl(pg: bool) -> Result<String> {
    let mut ddl = String::new();
    let active = "EXISTS (SELECT 1 FROM ext_plugin_org WHERE org_id=NEW.org_id AND plugin_key='conf:enterprise' AND enabled)";
    if pg {
        ddl.push_str(&format!(
            "CREATE OR REPLACE FUNCTION public.ent_write_gate() RETURNS trigger LANGUAGE plpgsql SET search_path=pg_catalog,public AS $$
            BEGIN IF NOT {active} THEN RAISE EXCEPTION 'READ_ONLY' USING ERRCODE='42501'; END IF; RETURN NEW; END; $$;\n"
        ));
    }
    for spec in tables()? {
        let n = spec.name;
        if pg {
            ddl.push_str(&DualDbDdlCompiler::compile_pg19(&spec).map_err(invalid)?);
            ddl.push_str(&format!(
                "CREATE OR REPLACE TRIGGER ent_write_gate BEFORE INSERT OR UPDATE ON public.{n} FOR EACH ROW EXECUTE FUNCTION public.ent_write_gate();\n"
            ));
        } else {
            ddl.push_str(&DualDbDdlCompiler::compile_sqlite_strict(&spec).map_err(invalid)?);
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

/// Schema-validated built-in configuration with a content-bound WIT component.
pub struct Package {
    /// Canonical Studio IR before publication signing.
    pub bundle: AxiomaIrBundle,
    manifest: String,
}

impl Package {
    /// Typst source for the order confirmation in the bundle.
    pub const ORDER_TEMPLATE: &str = ORDER_TEMPLATE;

    /// Type-check the actual deployment guest before generating any install SQL.
    pub fn compile(host: &WasmHostRuntime, component: &[u8], verified_at: &str) -> Result<Self> {
        let _ = CONFIG_YAML;
        PostingSandbox::prepare_checked(host, component, "{}".into())?;
        let config = config_source()?;
        if config["slot"] != SLOT
            || config["reserve"]["current"] != CURRENT
            || config["reserve"]["policy"] != "block_strict_pit"
            || config["extension"] != "cst_module_link"
        {
            return Err(invalid(SLOT));
        }
        let mut ast = config["ir"].clone();
        let mut entries = json!({});
        ledger(&ast, None, &mut entries)?;
        ast["keyLedger"] = json!({"schema":"axioma.ir.keys.v2","entries":entries});
        ast["documents"][0]["proCodeHooks"][0]["sha256Wasm"] =
            hex::encode(Sha256::digest(component)).into();
        ast["publishGates"] = json!({"axf2dBudgetVerified":true,"referenceLockChecked":true,
            "glBalanceZeroDeltaVerified":true,"queryCostLeadingOrgIndexVerified":true});
        let digest = format!("sha256:{}", jcs_sha256_hex(&ast).map_err(invalid)?);
        ast["publishGates"]["attestation"] = json!({"verifierId":"axioma_ir_gate_v2",
            "bundleAstSha256":digest,"verifiedAt":verified_at});
        let bundle = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&ast).map_err(invalid)?)?;
        let manifest = canonicalize_jcs_string(&json!({"bundle":ast,"capabilities":config["capabilities"],
            "postingHook":{"priority":100,"componentHex":hex::encode(component),"accountingCritical":true}})).map_err(invalid)?;
        Ok(Self { bundle, manifest })
    }

    /// Install once in the administrator's DDL transaction. Activation remains organization-local.
    pub fn installation_sql(&self, pg: bool, now_ms: i64) -> Result<String> {
        let ddl = compile_ddl(pg)?;
        let manifest = self.manifest.replace('\'', "''");
        Ok(format!(
            "{ddl}\nINSERT INTO ext_plugin(id,created_at,plugin_key,version,min_sdk_version,manifest,status,execution_tier,kill_switch_revoked)
            VALUES('{EXT}',{now_ms},'{SLOT}','1.0.0','1.0.0','{manifest}','ACTIVE','third_party_wasm',FALSE)
            ON CONFLICT(id) DO NOTHING;"
        ))
    }
}

/// Offline composition using the encrypted lifecycle host and an injected clock.
pub struct LocalEnterprise(pub Arc<SqliteLifecycleHost>, pub fn() -> i64);

impl CommandBus for LocalEnterprise {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            let command = cmd.command_key.as_str();
            if ctx.active_role_id != "standalone_owner" {
                let allowed = aifina_authz::PersonaId::parse(&ctx.active_role_id)
                    .zip(command_ability(command).and_then(aifina_authz::lookup_ability))
                    .is_some_and(|(p, spec)| p.spec().ability_mask.contains_bit(spec.bit_index));
                if !allowed {
                    return Err(ProblemDetails::from_code(
                        "aifina.authz.access_denied",
                        "role lacks capability",
                    )
                    .with_status(403));
                }
            }
            let mut tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            tx.verify_org(ctx).await?;
            let org = ctx.org_id.as_str();
            let hash = jcs_sha256_hex(&(command, &cmd.payload)).map_err(invalid)?;
            let idem = format!("{command}/{}", cmd.idempotency_key);
            let prior = tx
                .query_rows(
                    "SELECT result_json,payload_sha256 FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2",
                    vec![org.into(), idem.as_str().into()],
                )
                .await?;
            if let Some(row) = prior.first() {
                if row.text("payload_sha256")? != hash {
                    return Err(conflict("aifina.idempotency.fingerprint_mismatch"));
                }
                let mut receipt: CommandReceipt =
                    serde_json::from_str(row.text("result_json")?).map_err(invalid)?;
                receipt.idempotency_replayed = true;
                return Ok(receipt);
            }
            let now = (self.1)();
            let invoice = invoice_source(command, &cmd.payload)?;
            if let Some(id) = &invoice
                && query_metadata(
                    tx.conn().map_err(unavailable)?,
                    ctx,
                    false,
                    MetadataQuery::Document(id.clone()),
                )?
                .data
                .is_null()
            {
                return Err(missing());
            }
            dispatch(
                &mut tx,
                ctx,
                command,
                &cmd.payload,
                now,
                false,
                invoice.as_ref(),
            )
            .await?;
            let receipt = CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            };
            tx.execute(
                "INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,status_code,result_json,created_at,updated_at)
                VALUES($1,$2,$3,$4,$5,'COMPLETED',201,$6,$7,$7)",
                vec![
                    org.into(),
                    receipt.cmd_receipt_id.as_str().into(),
                    command.into(),
                    idem.into(),
                    hash.into(),
                    canonicalize_jcs_string(&receipt).map_err(invalid)?.into(),
                    now.into(),
                ],
            )
            .await?;
            tx.commit().map_err(unavailable)?;
            Ok(receipt)
        })
    }
}

impl SemanticQuery for LocalEnterprise {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage>> {
        Box::pin(async move {
            let mut tx = self.0.begin_immediate_write().await.map_err(unavailable)?;
            let page = query(&mut tx, ctx, q, false).await?;
            tx.commit().map_err(unavailable)?;
            Ok(page)
        })
    }
}
