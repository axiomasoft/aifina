//! Transactional filing admission and rollback through the shared seller writer.
#[path = "support/eaeu.rs"]
mod fixture;
#[path = "../../aifina-api/tests/export_compliance_restart/signed.rs"]
mod signed;
use aifina_core::{ActorKind, OrgId, PrefixedUlid, SessionId};
use aifina_store_sqlite as store;
use aifina_store_sqlite::adapters::tax;
use fixture::{Fx, Test};
use serde_json::{Value, json};

const STAT: &str = "sellers.eaeu.submit_statform";
const KND: &str = "sellers.eaeu.submit_knd1151088";
const STUDIO_STAT: &str = "sellers_eaeu.submit_statform";
const STUDIO_KND: &str = "sellers_eaeu.submit_knd1151088";
const STAT_TOPIC: &str = "ru.eaeu.fts_statform";
const KND_TOPIC: &str = "ru.eaeu.knd1151088";
const INVALID: &str = "aifina.validation.invalid_payload";
const DENIED: &str = "aifina.auth.ai_execution_forbidden";
const REPORT: &str = "shipments";

fn post(f: &mut Fx) -> Test<Vec<Value>> {
    f.cmd(
        "sellers.report.post",
        json!({"cabinetId":f.cab,"externalReportId":REPORT}),
    )?;
    serde_json::from_value(f.get(REPORT)?["eaeuQueue"].take()).map_err(Into::into)
}

fn shipments() -> Test<(Fx, String, String)> {
    shipments_with_export("B2C_KVO26")
}

fn shipments_with_export(segment: &str) -> Test<(Fx, String, String)> {
    let mut f = Fx::new()?;
    f.seed(REPORT,&[
        ("out",segment,90_000,"2026-05-15",json!({"destinationCountry":"112","commodityCode":"6109100000","grossWeightMg":1500,"direction":"EXPORT"})),
        ("in","EAEU_DIRECT_EXPORT",100_000,"2026-05-18",json!({"destinationCountry":"417","commodityCode":"6109100001","grossWeightMg":4000,"direction":"IMPORT"})),
    ])?;
    let q = post(&mut f)?;
    assert_eq!(q.len(), 2);
    let id = |cc: &str| {
        q.iter()
            .find(|r| r["countryCode"] == cc)
            .and_then(|r| r["id"].as_str())
            .map(str::to_owned)
            .ok_or("missing country")
    };
    Ok((f, id("BY")?, id("KG")?))
}

fn request(f: &Fx, ids: &[&str]) -> Test<Value> {
    let (proof, ev) = f.approval()?;
    Ok(
        json!({"cabinetId":f.cab,"orgId":f.ctx.org_id,"queueId":ids.first(),"queueIds":ids,
        "reportingMonth":"2026-05","declarantInn":"7707083893","declarantName":"Seller",
        "importStatementRef":"IMP-42","humanProof":proof,"mfaEvidence":ev}),
    )
}

fn reject(f: &mut Fx, key: &str, p: Value, status: u16, code: &str) -> Test {
    let e = f.cmd(key, p).err().ok_or("unexpected filing")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{key}: {e:?}");
    Ok(())
}

fn pristine(f: &Fx, count: usize) -> Test {
    assert_eq!(f.count("sys_outbox")?, 0);
    let data = f.get(REPORT)?;
    let q = data["eaeuQueue"].as_array().ok_or("queue")?;
    assert_eq!(q.len(), count);
    assert!(
        q.iter()
            .all(|r| r["status"] == "PENDING" && r["ftsRegNumber"].is_null())
    );
    Ok(())
}

#[test]
fn human_approval_precedes_filing_validation() -> Test {
    let (mut f, _, id) = shipments()?;
    for key in [STAT, KND, STUDIO_STAT, STUDIO_KND] {
        assert_eq!(
            tax::command_ability(key),
            Some("tax.declaration.sign_submit")
        );
        for case in 0..9 {
            let mut p = request(&f, &[&id])?;
            match case {
                0 => p["humanProof"] = Value::Null,
                1 => p["mfaEvidence"] = Value::Null,
                2 => p["delegatedByAi"] = json!(true),
                3 => p["humanProof"]["proofToken"] = json!(""),
                4 => p["mfaEvidence"]["verified"] = json!(false),
                5 => p["mfaEvidence"]["boundOperation"] = json!("sellers.report.post"),
                6 => p["humanProof"]["sessionId"] = json!(SessionId::generate()),
                7 => {
                    for k in ["humanProof", "mfaEvidence"] {
                        p[k]["issuedAtEpochSeconds"] = json!(1_779_999_799);
                    }
                }
                _ => f.ctx.actor_kind = ActorKind::Ai,
            }
            p["reportingMonth"] = Value::Null;
            reject(&mut f, key, p, 403, DENIED)?;
            f.ctx.actor_kind = ActorKind::Human;
        }
        let p = request(&f, &[&id])?;
        f.ctx.active_role_id = "unassigned".into();
        reject(&mut f, key, p, 403, "aifina.authz.access_denied")?;
        f.ctx.active_role_id = "standalone_owner".into();
    }
    pristine(&f, 2)
}

#[test]
fn scoped_selection_and_invalid_xml_cannot_enqueue() -> Test {
    let (mut f, out, id) = shipments()?;
    for key in [STAT, KND] {
        for (field, foreign) in [
            ("cabinetId", json!(PrefixedUlid::generate("cab")?)),
            ("orgId", json!(OrgId::generate())),
        ] {
            let mut p = request(&f, &[&id])?;
            p[field] = foreign;
            reject(&mut f, key, p, 403, INVALID)?;
        }
        let (other, _, foreign) = shipments()?;
        let p = request(&f, &[&foreign])?;
        reject(&mut f, key, p, 422, INVALID)?;
        pristine(&other, 2)?;
    }
    for (ids, status) in [
        (vec![&id[..], &id], 409),
        (vec![&id, &out], 422),
        (vec![], 422),
    ] {
        let p = request(&f, &ids)?;
        reject(&mut f, STAT, p, status, INVALID)?;
    }
    let mut p = request(&f, &[&id])?;
    p["declarantName"] = json!("invalid\0name");
    reject(&mut f, STAT, p, 422, "aifina.parser.doctype_forbidden")?;
    let mut p = request(&f, &[&id])?;
    p["indirectVat"] = json!({"minor":"22000","currency":"USD"});
    reject(&mut f, KND, p, 422, INVALID)?;
    let p = request(&f, &[&out])?;
    reject(&mut f, KND, p, 409, INVALID)?;
    pristine(&f, 2)
}

#[test]
fn both_import_filings_are_independent_and_replay_safe() -> Test {
    for order in [[STAT, KND], [KND, STAT]] {
        let (mut f, _, id) = shipments()?;
        for key in order {
            let p = request(&f, &[&id])?;
            let result = f.cmd(key, p)?;
            assert_eq!(result["status"], "SUBMITTED");
            if key == KND && order[0] == KND {
                let report = f.get(REPORT)?;
                let row = report["eaeuQueue"]
                    .as_array()
                    .ok_or("queue")?
                    .iter()
                    .find(|r| r["id"] == id)
                    .ok_or("import")?;
                assert_eq!(row["status"], "SUBMITTED");
                assert!(row["ftsRegNumber"].is_null());
            }
            let replay = request(&f, &[&id])?;
            reject(
                &mut f,
                key,
                replay,
                409,
                if key == KND {
                    "aifina.tax.conflict"
                } else {
                    INVALID
                },
            )?;
        }
        assert_eq!(f.count("sys_outbox")?, 2);
        let knd = f.outbox(KND_TOPIC)?;
        assert_eq!(knd.len(), 1);
        let body: Value = serde_json::from_str(&knd[0])?;
        assert_eq!(
            body["indirectTaxBase"],
            json!({"minor":"100000","currency":"RUB"})
        );
        assert_eq!(
            body["indirectVat"],
            json!({"minor":"22000","currency":"RUB"})
        );
        assert_eq!(body["dueOn"], "2026-06-20");
        assert_eq!(body["importStatementRef"], "IMP-42");
        assert_eq!(f.outbox(STAT_TOPIC)?.len(), 1);
        let q = f.get(REPORT)?;
        let row = q["eaeuQueue"]
            .as_array()
            .ok_or("queue")?
            .iter()
            .find(|r| r["id"] == id)
            .ok_or("import")?;
        assert_eq!(row["status"], "SUBMITTED");
        assert!(
            row["ftsRegNumber"]
                .as_str()
                .ok_or("registration")?
                .starts_with("eae_")
        );
    }
    Ok(())
}

#[test]
fn return_references_only_the_original_registration() -> Test {
    let (mut f, id, _) = shipments()?;
    let mut p = request(&f, &[&id])?;
    p["ftsRegNumber"] = json!("FTS-42");
    f.cmd(STAT, p)?;
    let r = f.cmd("sellers.eaeu.return_cancel", json!({"queueId":id}))?;
    assert_eq!(r["status"], "PENDING_CANCELLATION_ON_RETURN");
    assert_eq!(r["supersedesFtsRegNo"], "FTS-42");
    let mut wrong = request(&f, &[&id])?;
    wrong["supersedesFtsRegNo"] = json!("wrong");
    reject(&mut f, STAT, wrong, 409, INVALID)?;
    let p = request(&f, &[&id])?;
    f.cmd(STAT, p)?;
    let rows = f.outbox(STAT_TOPIC)?;
    assert_eq!(rows.len(), 2);
    let mut refs = Vec::new();
    for raw in rows {
        let body: Value = serde_json::from_str(&raw)?;
        if let Some(s) = body["supersedesFtsRegNo"].as_str() {
            refs.push(s.to_string());
        }
    }
    assert_eq!(refs, ["FTS-42"]);
    Ok(())
}

#[test]
fn failure_on_second_package_rolls_back_first_before_retry() -> Test {
    let mut f = Fx::new()?;
    let names: Vec<_> = (1..=1000).map(|i| format!("{i:010}")).collect();
    let items:Vec<_>=names.iter().map(|name|(name.as_str(),"B2C_KVO26",900,"2026-05-15",
        json!({"destinationCountry":"BY","commodityCode":name,"grossWeightMg":1500,"direction":"EXPORT"}))).collect();
    f.seed(REPORT, &items)?;
    let queue = post(&mut f)?;
    let ids = queue
        .iter()
        .map(|row| row["id"].as_str().ok_or("queue ID"))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(ids.len(), 1000);
    f.db.execute_batch(
        "CREATE TEMP TRIGGER fail_second BEFORE INSERT ON sys_outbox
        WHEN json_extract(NEW.payload_jcs,'$.packageIndex')=2
        BEGIN SELECT RAISE(ABORT,'late filing failure'); END;",
    )?;
    let p = request(&f, &ids)?;
    reject(&mut f, STAT, p, 500, "aifina.tax.storage_error")?;
    pristine(&f, 1000)?;
    f.db.execute_batch("DROP TRIGGER fail_second")?;
    let p = request(&f, &ids)?;
    let result = f.cmd(STAT, p)?;
    assert_eq!(result["packageCount"], 2);
    let events = result["outboxEventIds"].as_array().ok_or("event IDs")?;
    assert_eq!(events.len(), 2);
    assert_ne!(events[0], events[1]);
    let mut packages = f
        .outbox(STAT_TOPIC)?
        .iter()
        .map(|raw| serde_json::from_str::<Value>(raw))
        .collect::<Result<Vec<_>, _>>()?;
    packages.sort_by_key(|r| r["packageIndex"].as_u64());
    assert_eq!(packages.len(), 2);
    assert_ne!(packages[0]["xmlSha256"], packages[1]["xmlSha256"]);
    for (i, lines) in [999, 1].into_iter().enumerate() {
        let pkg = &packages[i];
        assert_eq!(pkg["packageIndex"], i + 1);
        assert_eq!(pkg["packageCount"], 2);
        assert_eq!(pkg["lineCount"], lines);
        assert_eq!(pkg["schemaId"], "FTS_STATFORM_PP891");
        assert_eq!(pkg["approvedAt"], 1_780_000_070);
    }
    let report = f.get(REPORT)?;
    let rows = report["eaeuQueue"].as_array().ok_or("queue")?;
    assert_eq!(rows.len(), 1000);
    assert!(
        rows.iter()
            .all(|r| r["status"] == "SUBMITTED" && r["ftsRegNumber"] == events[0])
    );
    Ok(())
}

#[test]
fn same_org_cabinets_cannot_share_a_filing() -> Test {
    let (mut f, id, _) = shipments()?;
    let cab = PrefixedUlid::generate("cab")?;
    let contract = PrefixedUlid::generate("ctr")?;
    f.db.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
        SELECT org_id,?1,1,party_id,'MP-2','2026-01-01','RUB',1 FROM cat_contract WHERE org_id=?2 AND id=?3",
        [contract.as_str(),f.ctx.org_id.as_str(),f.ctr.as_str()])?;
    f.db.execute("INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier)
        SELECT org_id,?1,profile,'c2','vault:other',source_verifying_key,?4,payer_identifier
        FROM mkt_seller_account WHERE org_id=?2 AND id=?3",
        [cab.as_str(),f.ctx.org_id.as_str(),f.cab.as_str(),contract.as_str()])?;
    f.ctr = contract;
    let first = std::mem::replace(&mut f.cab, cab);
    f.seed(REPORT,&[("other","B2C_KVO26",900,"2026-05-15",json!({"destinationCountry":"BY","commodityCode":"6109100000","grossWeightMg":1500,"direction":"EXPORT"}))])?;
    let rows = post(&mut f)?;
    let other = rows[0]["id"].as_str().ok_or("other")?;
    let mut p = request(&f, &[&id, other])?;
    p.as_object_mut().ok_or("request")?.remove("cabinetId");
    reject(&mut f, STAT, p, 403, INVALID)?;
    pristine(&f, 1)?;
    f.cab = first;
    let p = request(&f, &[other])?;
    reject(&mut f, STAT, p, 403, INVALID)?;
    pristine(&f, 2)
}

#[test]
fn lost_state_transition_discards_outbox_for_both_filings() -> Test {
    let (mut f, _, id) = shipments()?;
    f.db.execute_batch(
        "CREATE TEMP TRIGGER skip_transition BEFORE UPDATE ON mkt_eaeu_customs_stat_queue
        WHEN NEW.status='SUBMITTED' BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    for key in [STAT, KND] {
        let p = request(&f, &[&id])?;
        reject(&mut f, key, p, 409, INVALID)?;
        pristine(&f, 2)?;
    }
    Ok(())
}

#[test]
fn managed_form_exposes_server_deadlines_and_human_actions() -> Test {
    let source = include_str!("../../../configs/marketplaces/studio/eaeu_compliance.aifina.yaml");
    let loaded = aifina_studio::adapters::yaml_loader::load(source)?;
    let doc: Value = serde_json::from_slice(&loaded.jcs)?;
    let nodes = doc["root"]["children"][0]["children"]
        .as_array()
        .ok_or("nodes")?;
    assert_eq!(nodes.len(), 3);
    let actions = nodes[0]["actions"].as_array().ok_or("filing actions")?;
    assert_eq!(actions.len(), 2);
    let (mut f, export_id, id) = shipments_with_export("EAEU_DIRECT_EXPORT")?;
    for (action, (expected, topic)) in actions
        .iter()
        .zip([(STUDIO_STAT, STAT_TOPIC), (STUDIO_KND, KND_TOPIC)])
    {
        let command = action["command"].as_str().ok_or("command")?;
        assert_eq!(command, expected);
        assert_eq!(action["requiresHumanProof"], true);
        let result = f.cmd(command, request(&f, &[&id])?)?;
        assert_eq!(result["status"], "SUBMITTED");
        assert_eq!(result["topic"], topic);
        assert_eq!(f.outbox(topic)?.len(), 1);
    }
    f.cmd("sellers.eaeu.sweep_180d", json!({"asOf":"2026-11-12"}))?;
    let report = f.get(REPORT)?;
    assert_eq!(nodes[1]["queryRef"], "sellers.report.get#eaeuQueue");
    assert_eq!(nodes[2]["queryRef"], "sellers.report.get#vatZeroTracker");
    for grid in &nodes[1..] {
        assert_eq!(grid["component"], "AfDataGrid");
        let field = grid["queryRef"]
            .as_str()
            .and_then(|s| s.strip_prefix("sellers.report.get#"))
            .ok_or("query")?;
        let rows = report[field].as_array().ok_or("grid rows")?;
        assert!(!rows.is_empty());
        for col in grid["columns"].as_array().ok_or("columns")? {
            let key = col["key"].as_str().ok_or("column key")?;
            for row in rows {
                assert!(row.get(key).is_some(), "{field} missing {key}");
            }
        }
    }
    let import = report["eaeuQueue"]
        .as_array()
        .ok_or("queue")?
        .iter()
        .find(|r| r["id"] == id)
        .ok_or("import")?;
    assert_eq!(import["country_code"], "KG");
    assert_eq!(import["knd1151088_due_on"], "2026-06-20");
    assert_eq!(import["fts_reg_number"], import["ftsRegNumber"]);
    let vat = &report["vatZeroTracker"][0];
    assert_eq!(vat["queue_id"], export_id);
    assert_eq!(vat["confirm_due_on"], "2026-11-11");
    for (alias, field, minor) in [
        ("recalc_vat", "recalcVat", "19800"),
        ("recalc_penalty", "recalcPenalty", "0"),
    ] {
        assert_eq!(vat[alias], json!({"minor":minor,"currency":"RUB"}));
        assert_eq!(vat[field], vat[alias]);
    }
    for (index, expected) in [
        (
            1,
            &[
                "sla_due_on",
                "upd7d_due_on",
                "fts_statform10wd_due_on",
                "knd1151088_due_on",
                "vat0pct180d_confirm_due",
            ][..],
        ),
        (2, &["confirm_due_on"][..]),
    ] {
        let cols = nodes[index]["columns"].as_array().ok_or("columns")?;
        for key in expected {
            assert!(cols.iter().any(|c| c["key"] == *key && c["kind"] == "date"));
        }
    }
    let tracker = nodes[2]["columns"].as_array().ok_or("tracker")?;
    for key in ["recalc_vat", "recalc_penalty"] {
        assert!(
            tracker
                .iter()
                .any(|c| c["key"] == key && c["kind"] == "money")
        );
    }
    Ok(())
}
