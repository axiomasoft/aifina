//! Signed Studio head, index, report and restart contract for both persistent hosts.
use crate::document_scenario::Call;
use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{CommandBus, CommandEnvelope, CommandReceipt, QueryRequest, SemanticQuery};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::time::Instant;

/// Fallible integration scenario.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// First immutable revision.
pub const FIRST: &str = "cst_01J00000000000000000000001";
/// Indexed record.
pub const VEHICLE: &str = "cst_01J00000000000000000000010";
/// Root with two child collections.
pub const ROOT: &str = "cst_01J00000000000000000000011";
/// Parent edges in catalog order.
pub const PARENTS: [&str; 3] = [
    "cst_lines:org_id,is_sandbox,record_id>cst_record:org_id,is_sandbox,id",
    "studio_schema_head:org_id,is_sandbox,module_key,revision_id>studio_schema_revision:org_id,is_sandbox,module_key,revision_id",
    "studio_schema_revision:org_id,is_sandbox,module_key,parent_revision_id>studio_schema_revision:org_id,is_sandbox,module_key,revision_id",
];
/// Scope-preserving catalog and ledger checks.
pub const SNAPSHOT:&str="SELECT 'head:'||generation||':'||revision_id FROM studio_schema_head WHERE org_id=$1 AND NOT is_sandbox
 UNION ALL SELECT 'link:'||source_id||':'||target_id||':'||link_name||':'||CAST(ext_json AS TEXT) FROM cst_module_link WHERE org_id=$1 AND NOT is_sandbox
 UNION ALL SELECT 'ledger:'||count(*)||':'||coalesce(sum(base_amount_minor),0) FROM fin_journal_line WHERE org_id=$1
 UNION ALL SELECT 'job:'||entity_key||':'||field_key||':'||build_state FROM studio_index_job WHERE org_id=$1 AND NOT is_sandbox
 ORDER BY 1";
/// Isolate the trusted test key in a child test process, without changing global environment.
pub fn child() -> Res<bool> {
    if std::env::var_os("STUDIO_TEST_HOST").is_some() {
        return Ok(true);
    }
    let key = SigningKey::from_bytes(&[41; 32]);
    assert!(
        std::process::Command::new(std::env::current_exe()?)
            .arg("--nocapture")
            .env("STUDIO_TEST_HOST", "1")
            .env(
                "AXIOMA_STUDIO_VERIFIER_KEYS",
                json!({"axioma_ir_gate_v2":STANDARD.encode(key.verifying_key().to_bytes())})
                    .to_string()
            )
            .status()?
            .success()
    );
    Ok(false)
}

fn signed(version: u8) -> Res<Value> {
    let mut ast = serde_json::from_str::<Value>(include_str!(
        "../../../plan/examples/schemas/axioma-ir-v2.schema.json"
    ))?["examples"][0]
        .take();
    for group in [
        "roles",
        "moduleLinks",
        "scenarios",
        "infoRegisters",
        "accumulationRegisters",
        "calculationRegisters",
    ] {
        ast[group] = json!([]);
    }
    ast["version"] = format!("{version}.0.0").into();
    ast["pages"][0]["slots"] = json!(["doc.waybill.header.right", "doc.waybill.tabs"]);
    ast["pages"][0]["visibleRules"] = json!({});
    ast["pages"][0]["ui_nodes"][0]["props"]["title"] = format!("Fleet {version}").into();
    ast["catalogs"][0]["fields"][0]["indexed"] = (version == 1).into();
    ast["catalogs"][0]["fields"][1]["indexed"] = (version == 3).into();
    let doc = &mut ast["documents"][0];
    doc["proCodeHooks"][0]["wasiWorld"] = "axioma:docs/doc-posting-hook@1.0.0".into();
    doc["headerFields"][0]["indexed"] = (version == 2).into();
    doc["headerFields"][1]["isSensitive"] = true.into();
    doc["postingRules"] = json!([]);
    let mut stops = doc["lineCollections"][0].clone();
    let branch = "01963a90-1100-7000-8000-000000000010";
    let measure = "01963a90-1100-7000-8000-000000000011";
    stops["key"] = "stops".into();
    stops["irUid"] = branch.into();
    stops["fields"][0]["irUid"] = measure.into();
    stops["fields"][0]["key"] = "minutes_scaled11".into();
    doc["lineCollections"]
        .as_array_mut()
        .ok_or("branches")?
        .push(stops);
    let entries = ast["keyLedger"]["entries"]
        .as_object_mut()
        .ok_or("ledger")?;
    entries.retain(|_, e| {
        matches!(
            e["kind"].as_str(),
            Some("catalog" | "document" | "hook" | "field" | "line_collection" | "report" | "page")
        )
    });
    entries.insert(branch.into(),json!({"kind":"line_collection","parentUid":"01963a90-1100-7000-8000-000000000004","symbol":"stops","state":"active"}));
    entries.insert(
        measure.into(),
        json!({"kind":"field","parentUid":branch,"symbol":"minutes_scaled11","state":"active"}),
    );
    ast["reports"][0]["childAggregateBranches"] = json!(["routes", "stops"]);
    ast["reports"][0]["measures"] = json!([
        "fuel_cost_minor",
        "distance_km_scaled11",
        "minutes_scaled11"
    ]);
    let mut att = ast["publishGates"]
        .as_object_mut()
        .ok_or("gates")?
        .remove("attestation")
        .ok_or("attestation")?;
    att["bundleAstSha256"] = format!("sha256:{}", jcs_sha256_hex(&ast)?).into();
    att.as_object_mut()
        .ok_or("signature")?
        .remove("signatureEd25519");
    att["signatureEd25519"] = STANDARD
        .encode(
            SigningKey::from_bytes(&[41; 32])
                .sign(&canonicalize_jcs_bytes(&att)?)
                .to_bytes(),
        )
        .into();
    ast["publishGates"]["attestation"] = att;
    Ok(ast)
}
/// Signed revision at a fixed generation.
pub fn publish(version: u8, generation: i64) -> Res<Call> {
    Ok(Call::new(
        "studio.schema.publish",
        &format!("publish-{generation}"),
        json!({"moduleKey":"acme.fleet","expectedGeneration":generation,"isSandbox":false,
        "revisionId":format!("cst_01J{:023}",generation+1),"bundle":signed(version)?}),
    ))
}
/// Roll back to the signed parent.
pub fn rollback(generation: i64, target: &str) -> Call {
    Call::new(
        "studio.schema.rollback",
        &format!("rollback-{generation}"),
        json!({"moduleKey":"acme.fleet","expectedGeneration":generation,"isSandbox":false,"revisionId":target}),
    )
}
/// Preserve command receipts and structured errors.
pub async fn send(
    bus: &dyn CommandBus,
    c: &TenantCtx,
    call: Call,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut actor = c.clone();
    actor.correlation_id = CommandReceiptId::generate();
    bus.dispatch(
        &actor,
        CommandEnvelope {
            command_key: call.key.into(),
            idempotency_key: call.idempotency,
            payload: call.body,
        },
    )
    .await
}
/// Query through the production read port.
pub async fn view(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    key: &str,
    filters: Value,
) -> Result<Value, ProblemDetails> {
    q.execute(
        c,
        QueryRequest {
            view_key: key.into(),
            filters,
            cursor: None,
            limit: 1,
        },
    )
    .await
    .map(|p| p.data)
}
/// Durable head, including the signed renderer input.
pub async fn head(q: &dyn SemanticQuery, c: &TenantCtx) -> Res<Value> {
    Ok(view(
        q,
        c,
        "studio.schema.active",
        json!({"moduleKey":"acme.fleet"}),
    )
    .await?)
}
/// Compare both renderer slots with literal expectations for the restored module.
pub fn restored(head: &Value, generation: i64, sandbox: bool) -> Res<String> {
    assert_eq!(head["revisionId"], FIRST);
    assert_eq!(head["generation"], generation);
    assert_eq!(head["isSandbox"], sandbox);
    let raw = head["bundleJcs"].as_str().ok_or("head")?;
    let ast: Value = serde_json::from_str(raw)?;
    assert_eq!(ast["version"], "1.0.0");
    let page = &ast["pages"][0];
    assert_eq!(page["renderers"], json!(["flutter_native", "react_web"]));
    assert_eq!(page["uiSchemaVersion"], "UiSchemaV2");
    assert_eq!(
        page["slots"],
        json!(["doc.waybill.header.right", "doc.waybill.tabs"])
    );
    assert_eq!(page["ui_nodes"][0]["props"]["title"], "Fleet 1");
    assert_eq!(ast["catalogs"][0]["fields"][1]["readOnly"], true);
    assert_eq!(
        ast["documents"][0]["proCodeHooks"][0]["hookId"],
        "waybill_post_v1"
    );
    assert_eq!(ast["documents"][0]["headerFields"][0]["indexed"], false);
    let hash = jcs_sha256_hex(&ast)?;
    assert_eq!(
        hash,
        "8454309a5ce6ddbfb3889d479291b437601c3b7755e27e0a3c2767cb32120b30"
    );
    Ok(hash)
}
/// Populate via CommandBus. Only line inserts need host SQL.
pub async fn populate(bus: &dyn CommandBus, c: &TenantCtx) -> Res {
    let endpoint = |entity: &str, id: &str| json!({"entity":entity,"id":id});
    send(bus,c,Call::new("studio.record.create","vehicle",json!({"id":VEHICLE,"entityKey":"acme.fleet.vehicle","data":{"plate_no":"CST-17","legacy_dispatcher_note":"kept"}}))).await?;
    send(bus, c, waybill(11, 50, false)).await?;
    send(bus,c,Call::new("studio.link.create","link",json!({"id":"cst_01J00000000000000000000015","source":endpoint("acme.fleet.waybill",ROOT),"target":endpoint("acme.fleet.vehicle",VEHICLE),"linkName":"vehicle"}))).await?;
    Ok(())
}
/// Fixed document data for native writes and fenced PG attempts.
pub fn waybill(n: i64, minor: i64, overlay: bool) -> Call {
    Call::new(
        if overlay {
            "studio.overlay.record.create"
        } else {
            "studio.record.create"
        },
        &format!("record-{n}"),
        json!({"id":format!("cst_01J{n:023}"),"entityKey":"acme.fleet.waybill","data":{"vehicle_id":VEHICLE,"fuel_cost_minor":{"minor":minor.to_string(),"currency":"USD"}}}),
    )
}
/// Child facts with one unique parent, never a line cross product.
pub fn lines(org: &aifina_core::OrgId) -> String {
    let mut sql = String::new();
    for (branch, key, count, value) in [
        ("routes", "distance_km_scaled11", 10, "230000000000"),
        ("stops", "minutes_scaled11", 5, "700000000000"),
    ] {
        for i in 1..=count {
            let data = json!({key:value});
            sql += &format!(
                "INSERT INTO cst_lines(org_id,is_sandbox,id,record_id,collection_key,line_no,data_json) VALUES('{org}',false,'cst_01J{:023}','{ROOT}','{branch}',{i},'{data}');",
                count * 10 + i
            );
        }
    }
    sql
}
/// Restricted fields stay sealed even at the release boundary. Full readers see exact totals.
pub async fn reports(bus: &dyn CommandBus, q: &dyn SemanticQuery, c: &TenantCtx) -> Res {
    let mut restricted = c.clone();
    restricted.read_sensitive = false;
    let filters = || json!({"moduleKey":"acme.fleet","reportKey":"fleet_fuel_burn_report"});
    for (n, amount, total) in [(12, 25, "75"), (13, 25, "100"), (14, 101, "201")] {
        send(bus, c, waybill(n, amount, false)).await?;
        for reader in [c, &restricted] {
            let actual = view(q, reader, "studio.report", filters()).await?;
            let money = if reader.read_sensitive {
                json!({"minor":total,"currency":"USD"})
            } else {
                Value::Null
            };
            assert_eq!(
                actual,
                json!({"fuel_cost_minor":money,"distance_km_scaled11":"2300000000000","minutes_scaled11":"3500000000000"})
            );
        }
    }
    restricted.visible_direction_ids = "dir_01J00000000000000000000001".into();
    let e = view(q, &restricted, "studio.report", filters())
        .await
        .err()
        .ok_or("limited scope")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.security.rls_violation")
    );
    Ok(())
}
/// Fifty independent sandbox writes, with host-selected branch.
pub async fn sandbox(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    native: bool,
) -> Res {
    let mut branch = publish(1, 0)?;
    branch.body["isSandbox"] = true.into();
    branch.idempotency = "studio-overlay-head".into();
    if native {
        branch.key = "studio.overlay.publish";
    }
    send(bus, c, branch).await?;
    let key = if native {
        "studio.overlay.report"
    } else {
        "studio.report"
    };
    let filters = || json!({"moduleKey":"acme.fleet","reportKey":"fleet_fuel_burn_report"});
    let mut restricted = c.clone();
    restricted.read_sensitive = false;
    for (n, minor, total) in [
        (200, 50, "50"),
        (201, 25, "75"),
        (202, 25, "100"),
        (203, 101, "201"),
    ] {
        send(bus, c, waybill(n, minor, native)).await?;
        assert_eq!(
            view(q, c, key, filters()).await?["fuel_cost_minor"],
            json!({"minor":total,"currency":"USD"})
        );
        assert_eq!(
            view(q, &restricted, key, filters()).await?,
            json!({"fuel_cost_minor":null,"distance_km_scaled11":"0","minutes_scaled11":"0"})
        );
    }
    for n in 204..250 {
        send(bus, c, waybill(n, 9900, native)).await?;
    }
    assert_eq!(
        view(q, c, key, filters()).await?["fuel_cost_minor"],
        json!({"minor":"455601","currency":"USD"})
    );
    Ok(())
}

/// Publish the changed index before coordinating the two competing writers.
pub async fn advance(bus: &dyn CommandBus, q: &dyn SemanticQuery, c: &TenantCtx) -> Res {
    send(bus, c, publish(2, 1)?).await?;
    let latest = head(q, c).await?;
    assert_eq!(latest["revisionId"], "cst_01J00000000000000000000002");
    let ast: Value = serde_json::from_str(latest["bundleJcs"].as_str().ok_or("second")?)?;
    assert_eq!(ast["documents"][0]["headerFields"][0]["indexed"], true);
    Ok(())
}

/// Resolve a real publish vs rollback race, or replay just the winner on a clean host.
pub async fn compete(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    serial: Option<bool>,
    wait: impl AsyncFn(),
) -> Res<(bool, i64)> {
    let next = publish(3, 2)?;
    let back = rollback(2, FIRST);
    let won = if let Some(published) = serial {
        send(bus, c, if published { next } else { back }).await?;
        published
    } else {
        let run = async |call| {
            wait().await;
            send(bus, c, call).await
        };
        let (a, b) = futures_util::future::join(run(next), run(back)).await;
        let published = a.is_ok();
        let (ok, err) = if published { (a?, b) } else { (b?, a) };
        assert!(!ok.idempotency_replayed);
        let e = err.err().ok_or("two successful writers")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (409, "aifina.studio.head_conflict"),
            "{}",
            e.detail
        );
        published
    };
    let active = head(q, c).await?;
    assert_eq!(active["generation"], 3);
    if won {
        assert_eq!(active["revisionId"], "cst_01J00000000000000000000003");
        send(bus, c, rollback(3, "cst_01J00000000000000000000002")).await?;
        send(bus, c, rollback(4, FIRST)).await?;
    }
    let generation = if won { 5 } else { 3 };
    restored(&head(q, c).await?, generation, false)?;
    Ok((won, generation))
}

/// Full command latency on warm hosts, including admission and commit. No worker calls.
pub async fn measure(bus: &dyn CommandBus, c: &TenantCtx, start: i64) -> Res<CommandReceiptId> {
    let mut samples = [Vec::new(), Vec::new()];
    let mut last = None;
    for generation in (start..start + 200).step_by(2) {
        for (i, cmd) in [publish(2, generation)?, rollback(generation + 1, FIRST)]
            .into_iter()
            .enumerate()
        {
            let now = Instant::now();
            let receipt = send(bus, c, cmd).await?;
            samples[i].push(now.elapsed().as_micros());
            assert!(!receipt.idempotency_replayed);
            last = Some(receipt.cmd_receipt_id);
        }
    }
    for (name, mut times) in ["publish", "rollback"].into_iter().zip(samples) {
        times.sort_unstable();
        eprintln!(
            "{name} n=100 us median={} p95={} max={} below10ms={}",
            times[49],
            times[94],
            times[99],
            times.partition_point(|t| *t < 10000)
        );
    }
    last.ok_or_else(|| "missing receipt".into())
}

/// Validate all committed projections after loss of the final response.
pub async fn replay(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    generation: i64,
    id: CommandReceiptId,
) -> Res {
    let replay = send(bus, c, rollback(generation - 1, FIRST)).await?;
    assert!(replay.idempotency_replayed);
    assert_eq!(replay.cmd_receipt_id, id);
    restored(&head(q, c).await?, generation, false)?;
    assert_eq!(
        view(q, c, "studio.record", json!({"id":VEHICLE})).await?,
        json!({"plate_no":"CST-17","legacy_dispatcher_note":"kept"})
    );
    assert_eq!(
        view(
            q,
            c,
            "studio.report",
            json!({"moduleKey":"acme.fleet","reportKey":"fleet_fuel_burn_report"})
        )
        .await?,
        json!({"fuel_cost_minor":{"minor":"201","currency":"USD"},"minutes_scaled11":"3500000000000","distance_km_scaled11":"2300000000000"})
    );
    Ok(())
}

/// Exact branch outcome, including absence of the losing publisher's job.
pub fn outcome(rows: &[String], won: bool, generation: i64, state: &str) {
    let mut expected = vec![
        format!("head:{generation}:{FIRST}"),
        format!("job:acme.fleet.vehicle:plate_no:{state}"),
        format!("job:acme.fleet.waybill:vehicle_id:{state}"),
        "ledger:0:0".into(),
        format!("link:{ROOT}:{VEHICLE}:vehicle:{{}}"),
    ];
    if won {
        expected.push(format!(
            "job:acme.fleet.vehicle:legacy_dispatcher_note:{state}"
        ));
    }
    expected.sort();
    assert_eq!(rows, expected);
}
