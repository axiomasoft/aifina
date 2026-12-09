//! Exercise sealed native writes, the published view, and branch isolation on SQLite3MC.
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{
    CommandReceiptId, CustomRecordId, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_studio::application::{
    bundle_service::AxiomaIrBundle,
    overlay_sandbox::{HEAD, PUBLISH, ROLLBACK, schema_reloaded},
};
use aifina_testkit::document_scenario::Call;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

fn signed(version: &str, key: &SigningKey) -> Result<Value, Box<dyn std::error::Error>> {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../../../plan/examples/schemas/axioma-ir-v2.schema.json"
    ))?;
    let mut ast = schema["examples"][0].clone();
    for group in [
        "documents",
        "pages",
        "reports",
        "moduleLinks",
        "roles",
        "scenarios",
        "infoRegisters",
        "calculationRegisters",
        "accumulationRegisters",
    ] {
        ast[group] = json!([]);
    }
    ast["keyLedger"]["entries"]
        .as_object_mut()
        .ok_or("entries")?
        .retain(|uid, _| {
            ["001", "002", "003"]
                .iter()
                .any(|suffix| uid.ends_with(suffix))
        });
    ast["version"] = version.into();
    attest(ast, key)
}

fn attest(mut ast: Value, key: &SigningKey) -> Result<Value, Box<dyn std::error::Error>> {
    let digest = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&ast)?)?.ast_digest()?;
    let att = &mut ast["publishGates"]["attestation"];
    att["bundleAstSha256"] = digest.into();
    att.as_object_mut()
        .ok_or("attestation")?
        .remove("signatureEd25519");
    att["signatureEd25519"] = STANDARD
        .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
        .into();
    Ok(ast)
}

#[tokio::test]
async fn studio_publish_rollback_preserves_native_cst() -> Result<(), Box<dyn std::error::Error>> {
    let key = SigningKey::from_bytes(&[41; 32]);
    // Give only the child host an operator-owned trust registry, without mutating global env.
    if std::env::var_os("AIFINA_STUDIO_SMOKE_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "core::studio_publish::studio_publish_rollback_preserves_native_cst",
                "--nocapture",
            ])
            .env("AIFINA_STUDIO_SMOKE_CHILD", "1")
            .env(
                "AIFINA_STUDIO_VERIFIER_KEYS",
                json!({"axioma_ir_gate_v2":STANDARD.encode(key.verifying_key().to_bytes())})
                    .to_string(),
            )
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (_root, _db, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Studio','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",(org.as_str(),ctx.tenant_id.as_str()))?;
    let schema_version: i64 = tx
        .conn()?
        .query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    tx.commit()?;
    let dispatch = async |op: &'static str, tag: &str, body: Value| {
        dispatch_command(&init.core, envelope(&org, Call::new(op, tag, body))?)
            .await
            .map_err(|e| e.to_string())
    };
    let read = async |view: &str, filters: Value| -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(
            &query_metadata(&init.core, view.into(), canonicalize_jcs_string(&filters)?).await?,
        )?)
    };
    let module = "acme.fleet";
    let filter = json!({"moduleKey":module});
    let (one, two) = (CustomRecordId::generate(), CustomRecordId::generate());
    let mut events = schema_reloaded();
    let publish = |id: &CustomRecordId, gen_no: i64, bundle: Value| json!({"moduleKey":module,"revisionId":id,"expectedGeneration":gen_no,"isSandbox":false,"bundle":bundle});
    let first = publish(&one, 0, signed("1.0.0", &key)?);
    let mut denied = first.clone();
    denied["isSandbox"] = true.into();
    assert!(dispatch(PUBLISH, "scope-denial", denied).await.is_err());
    let mut tampered = first.clone();
    tampered["bundle"]["title"] = "untrusted".into();
    assert!(
        dispatch(PUBLISH, "invalid-signature", tampered)
            .await
            .is_err()
    );
    dispatch(PUBLISH, "first", first.clone()).await?;
    assert_eq!(events.try_recv()?.3, module);
    let id = CustomRecordId::generate();
    let data = json!({"plate_no":"CST-17"});
    let entity = "acme.fleet.vehicle";
    dispatch(
        "studio.record.create",
        "vehicle",
        json!({"id":id,"entityKey":entity,"data":data}),
    )
    .await?;
    let endpoint = json!({"entity":entity,"id":id});
    let link = CustomRecordId::generate();
    dispatch(
        "studio.link.create",
        "link",
        json!({"id":link,"source":endpoint,"target":endpoint,"linkName":"related"}),
    )
    .await?;
    dispatch(PUBLISH, "second", publish(&two, 1, signed("2.0.0", &key)?)).await?;
    assert_eq!(read(HEAD, filter.clone()).await?["revisionId"], json!(two));
    assert!(dispatch(PUBLISH, "stale", first).await.is_err());
    dispatch(
        ROLLBACK,
        "rollback",
        json!({"moduleKey":module,"expectedGeneration":2,"revisionId":one,"isSandbox":false}),
    )
    .await?;
    let head = read(HEAD, filter.clone()).await?;
    assert_eq!(head["revisionId"], json!(one));
    assert_eq!(head["generation"], 3);
    assert_eq!(
        serde_json::from_str::<Value>(head["bundleJcs"].as_str().ok_or("bundle")?)?["version"],
        "1.0.0"
    );
    assert_eq!(read("studio.record", json!({"id":id})).await?, data);
    assert_eq!(
        read("studio.overlay.record", json!({"id":id})).await?,
        Value::Null
    );
    let mut branch = publish(&two, 0, signed("3.0.0", &key)?);
    branch["isSandbox"] = true.into();
    dispatch("studio.overlay.publish", "isolated-head", branch).await?;
    assert_eq!(
        read("studio.overlay.active", filter.clone()).await?["revisionId"],
        json!(two)
    );
    let original = signed("3.0.0", &key)?;
    let rust = format!("const TITLE: &str = {};", original["title"]);
    let mut candidate = original.clone();
    candidate["title"] = "Fleet preview".into();
    let preview_id = CustomRecordId::generate();
    let mut preview = publish(&preview_id, 1, attest(candidate, &key)?);
    preview["isSandbox"] = true.into();
    // Top-level YAML mapping with JSON-compatible flow values.
    let yaml = original
        .as_object()
        .ok_or("source")?
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join("\n");
    preview["preview"] = json!({"rust":rust,"yaml":yaml,"plan":{"operation":"replaceTitle","title":"Fleet preview"}});
    assert!(
        dispatch("studio.schema.preview", "preview-live", preview.clone())
            .await
            .is_err()
    );
    dispatch("studio.overlay.preview", "preview", preview).await?;
    let snapshot = read("studio.overlay.active", filter.clone()).await?;
    assert_eq!(snapshot["revisionId"], json!(preview_id));
    let ir: Value = serde_json::from_str(snapshot["bundleJcs"].as_str().ok_or("preview")?)?;
    assert_eq!(ir["title"], "Fleet preview");
    assert_eq!(read(HEAD, filter).await?["revisionId"], json!(one));
    let tx = engine.host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    assert_eq!(
        conn.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0))?,
        schema_version
    );
    assert_eq!(
        conn.query_row(
            "SELECT target_id FROM cst_module_link WHERE org_id=?1 AND id=?2 AND is_sandbox=0",
            (org.as_str(), link.as_str()),
            |r| r.get::<_, String>(0)
        )?,
        id.as_str()
    );
    aifina_store_sqlite::adapters::metadata::studio_index::build(conn, org.as_str())?;
    assert_eq!(conn.query_row("SELECT build_state FROM studio_index_job WHERE org_id=?1 AND entity_key=?2 AND field_key='plate_no'",(org.as_str(),entity),|r|r.get::<_,String>(0))?,"ACTIVE_READY");
    tx.commit()?;
    Ok(())
}
