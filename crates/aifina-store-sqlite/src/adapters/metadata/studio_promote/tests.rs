use super::*;
use crate::adapters::metadata::apply_metadata_migration;
use aifina_core::canonicalize_jcs_bytes;
use aifina_studio::{
    application::{bundle_service::AxiomaIrBundle, custom_report_compiler::CustomReport},
    promote::{
        DualWriteStorageRouter, PluginPhysicalPackageEmitter, PromoteStartRequest,
        PromoteToModuleService,
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Instant};

const IR_SCHEMA: &str =
    include_str!("../../../../../../plan/examples/schemas/axioma-ir-v2.schema.json");
fn uid(p: &str, s: &str) -> String {
    format!("{p}_01J9Z8Y7X6W5V4T3S2R1Q0P9{s}")
}

#[test]
fn sqlite_3phase_promote_ulid_parity_and_rollback() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    apply_metadata_migration(&conn)?;
    let (org, ten, id1, id2, id3, id4) = (
        uid("org", "A1"),
        uid("ten", "A0"),
        uid("cst", "N1"),
        uid("cst", "N2"),
        uid("cst", "N3"),
        uid("cst", "N4"),
    );
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Fleet','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')", params![org, ten])?;
    for (id, amt) in [(&id1, 100), (&id2, 200), (&id3, 300)] {
        conn.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,0,'acme.fleet.waybill',?3,10,10)", params![org, id, format!(r#"{{"fuel_cost_minor":{{"currency":"USD","minor":"{amt}"}}}}"#)])?;
    }
    conn.execute("INSERT INTO cst_lines(org_id,is_sandbox,id,record_id,collection_key,line_no,data_json) VALUES(?1,0,?2,?3,'routes',1,'{\"distance_km_scaled11\":\"100000000000\"}')", params![org, uid("cst", "K1"), id1])?;
    conn.execute("INSERT INTO cst_ref_edges(org_id,is_sandbox,source_id,field_key,target_entity,target_id) VALUES(?1,0,?2,'vehicle','acme.fleet.vehicle',?3)", params![org, id1, id2])?;
    conn.execute("INSERT INTO cst_module_link(org_id,id,is_sandbox,source_entity,source_id,link_name,target_entity,target_id,ext_json,created_at) VALUES(?1,?2,0,'acme.fleet.waybill',?3,'vehicle_link','acme.fleet.vehicle',?4,'{}',10)", params![org, uid("cst", "M1"), id1, id2])?;
    let (a1, a2, av1, av2, je) = (
        uid("acc", "01"),
        uid("acc", "02"),
        uid("acc", "11"),
        uid("acc", "12"),
        uid("jrn", "21"),
    );
    for (a, av, code) in [(&a1, &av1, "10"), (&a2, &av2, "60")] {
        conn.execute("INSERT INTO fin_account(org_id,id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,?3,'active','USD','2026-01-01')", params![org, a, code])?;
        conn.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active',1,'{}','','2026-01-01',1)", params![org, av, a, code])?;
    }
    conn.execute("INSERT INTO fin_journal_entry(org_id,id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency) VALUES(?1,?2,1,?2,?3,'BU','2026-01-10','2026-01',10,'waybill','regular',0,'usr_1','USD')", params![org, je, id1])?;
    for (jl, ln, side, av) in [
        (uid("jrn", "31"), 1, "debit", &av1),
        (uid("jrn", "32"), 2, "credit", &av2),
    ] {
        conn.execute("INSERT INTO fin_journal_line(org_id,id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry) VALUES(?1,?2,1,?3,'BU',?4,?5,?6,100,'USD',100,0,0,0)", params![org, jl, je, ln, side, av])?;
    }
    conn.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,10,'usr_1')",
        params![org, je],
    )?;

    let mut v = serde_json::from_str::<Value>(IR_SCHEMA)?["examples"][0].take();
    // The promotion port consumes the SDK vocabulary, as in Studio sandbox preview.
    let doc = &mut v["documents"][0];
    doc["postingRules"][0]["bookCode"] = json!("STATUTORY");
    doc["proCodeHooks"][0]["wasiWorld"] = json!("aifina:docs/doc-posting-hook@1.0.0");
    v["pages"][0]["visibleRules"] = json!({"available":"doc.fuel_cost_minor > 0"});
    let key = SigningKey::from_bytes(&[31; 32]);
    let digest = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?.ast_digest()?;
    let att = &mut v["publishGates"]["attestation"];
    att["bundleAstSha256"] = digest.into();
    att.as_object_mut().ok_or("att")?.remove("signatureEd25519");
    att["signatureEd25519"] = STANDARD
        .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
        .into();
    let bundle = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?;
    let pkg = PluginPhysicalPackageEmitter.emit(
        &bundle,
        &BTreeMap::from([("axioma_ir_gate_v2".into(), key.verifying_key())]),
        1,
    )?;
    let doc_t = pkg
        .entities
        .iter()
        .find(|e| e.entity_kind == "document")
        .ok_or("doc")?;

    let svc = PromoteToModuleService::new(2)?;
    let mut store = SqliteStudioPromoteStore::new(&conn);
    let mut d1 = svc.start_phase1_expand(
        &mut store,
        PromoteStartRequest {
            run_id: uid("cst", "R1"),
            org_id: org.clone(),
            is_sandbox: false,
            module_key: "acme.fleet",
            promotion_epoch: 1,
            started_at_ms: 100,
        },
        doc_t,
    )?;
    for (id, amt, ts) in [(&id1, 150, 200), (&id4, 400, 201)] {
        DualWriteStorageRouter.write_record(
            &mut store,
            &d1,
            &PromotedRowPayload {
                id: id.clone(),
                entity_key: "acme.fleet.waybill".into(),
                amount_minor: amt,
                currency: "USD".into(),
                data_jcs: format!(r#"{{"fuel_cost_minor":{{"currency":"USD","minor":"{amt}"}}}}"#),
                updated_at_ms: ts,
            },
        )?;
    }
    let bf = svc.run_phase2_backfill(&mut store, &mut d1, doc_t)?;
    let id1_amt: i64 = conn.query_row(
        &format!(
            "SELECT amount_minor FROM \"{}\" WHERE id=?1",
            doc_t.physical_table_name
        ),
        [&id1],
        |r| r.get(0),
    )?;
    assert_eq!((bf.rows_scanned, bf.rows_inserted, id1_amt), (4, 2, 150));

    let mut r_pre = CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
        .with_storage_route(DualWriteStorageRouter::route_read(&d1));
    execute_custom_report(&conn, &org, false, &mut r_pre)?;
    let out = svc.execute_phase3_cutover(&mut store, &mut d1, doc_t, 300)?;
    let mut r_post = CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
        .with_storage_route(out.route);
    execute_custom_report(&conn, &org, false, &mut r_post)?;
    assert_eq!(r_pre.result()?, r_post.result()?);
    let (jd, es, ls): (String, String, String) = (
        conn.query_row(
            "SELECT document_id FROM fin_journal_entry WHERE id=?1",
            [&je],
            |r| r.get(0),
        )?,
        conn.query_row(
            "SELECT source_id FROM cst_ref_edges WHERE org_id=?1",
            [&org],
            |r| r.get(0),
        )?,
        conn.query_row(
            "SELECT source_id FROM cst_module_link WHERE org_id=?1",
            [&org],
            |r| r.get(0),
        )?,
    );
    assert_eq!((jd, es, ls), (id1.clone(), id1.clone(), id1));

    conn.execute(
        &format!(
            "UPDATE \"{}\" SET amount_minor=amount_minor+1 WHERE id=?1",
            doc_t.physical_table_name
        ),
        [&id2],
    )?;
    let mut d2 = svc.start_phase1_expand(
        &mut store,
        PromoteStartRequest {
            run_id: uid("cst", "R2"),
            org_id: org.clone(),
            is_sandbox: false,
            module_key: "acme.fleet",
            promotion_epoch: 2,
            started_at_ms: 400,
        },
        doc_t,
    )?;
    let t0 = Instant::now();
    let err = svc
        .execute_phase3_cutover(&mut store, &mut d2, doc_t, 450)
        .err()
        .ok_or("drift")?;
    let elapsed = t0.elapsed();
    assert_eq!(err.code, "axioma.promote.amount_sum_mismatch");
    assert!(elapsed.as_millis() < 10, "rollback took {elapsed:?}");
    let (st, rf): (String, String) = conn.query_row(
        "SELECT state,read_from FROM studio_promote_run WHERE id=?1",
        [&d2.run_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let tier: String = conn.query_row(
        "SELECT storage_tier FROM ext_physical_name_map WHERE org_id=?1 AND ir_uid=?2",
        params![org, doc_t.ir_uid],
        |r| r.get(0),
    )?;
    let cnt: i64 = conn.query_row(
        "SELECT COUNT(*) FROM cst_record WHERE org_id=?1",
        [&org],
        |r| r.get(0),
    )?;
    assert_eq!(
        (st.as_str(), rf.as_str(), tier.as_str(), cnt),
        ("ROLLED_BACK", "cst", "zero_ddl_cst", 4)
    );
    conn.execute_batch("COMMIT;")?;
    Ok(())
}
