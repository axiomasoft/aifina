use super::*;
const RECEIVE: &str = "inventory.receive";
const INVALID: &str = "aifina.validation.invalid_payload";
fn reject(result: Result<Value>, status: u16, code: &str) -> Result {
    let e = result.expect_err("rejected command");
    let p = e.downcast_ref::<ProblemDetails>().ok_or("problem")?;
    assert_eq!((p.status, p.code.as_str()), (status, code), "{p:?}");
    Ok(())
}
fn receipt(f: &Fixture) -> Result<Value> {
    let mut v = f.movement(1, 501, false)?;
    v["cost"] = rub_json(501);
    v["acquisitionDate"] = json!(DATE);
    Ok(v)
}
#[test]
fn nested_tree_and_volume_exclusivity() -> Result {
    let f = Fixture::new(Some("FBO"), false)?;
    let mut v = receipt(&f)?;
    let (a, b, c) = (
        "000123456000000012",
        "000000000000000017",
        "000000000000000024",
    );
    for bad in [
        json!([]),
        json!([{"sscc":a,"children":[b]},{"sscc":b,"children":[a],"scans":[SCAN]}]),
        json!([{"sscc":a,"scans":[SCAN]},{"sscc":b,"children":[c]},{"sscc":c,"children":[b]}]),
        json!([{"sscc":a,"children":[b,c]},{"sscc":b,"children":[c]},{"sscc":c,"scans":[SCAN]}]),
        json!([{"sscc":a,"children":[b],"scans":[SCAN]}]),
        json!([{"sscc":a,"scans":[SCAN]},{"sscc":b,"scans":[UNIT]}]),
        json!([{"sscc":a,"children":[a]},{"sscc":a,"scans":[SCAN]}]),
        json!([{"sscc":"000123456000000019","scans":[SCAN]}]),
        json!([{"sscc":a,"scans":[format!("{UNIT}\u{1d}91")]}]),
        json!([{"sscc":a,"scans":[SCAN,UNIT]}]),
    ] {
        v["traceability"]["packing"] = bad;
        reject(f.write(RECEIVE, &v), 422, INVALID)?;
    }
    v["traceability"]["packing"] = json!([{"sscc":b,"scans":[SCAN]},{"sscc":a,"children":[b]}]);
    for bad in [
        json!({}),
        json!({"qtyMicro":"1000000","qtyScaled11":"100000000000"}),
        json!({"qtyMicro":"1000001"}),
    ] {
        v["traceability"]["osu"] = bad;
        reject(f.write(RECEIVE, &v), 422, INVALID)?;
    }
    v["traceability"]["osu"] = json!({"qtyScaled11":"100000000000"});
    v["traceability"]["scans"] = json!([SCAN]);
    reject(f.write(RECEIVE, &v), 422, INVALID)?;
    assert_eq!(
        f.scalar::<i64>("SELECT count(*) FROM inv_stock_movement WHERE org_id=?1")?,
        0
    );
    v["traceability"]["scans"] = json!([]);
    f.write(RECEIVE, &v)?;
    assert_eq!(f.scalar::<String>("SELECT sscc FROM inv_sscc_container WHERE org_id=?1 AND id=(SELECT container_id FROM inv_marking_unit)")?,b);
    Ok(())
}
#[test]
fn seller_returns_require_handoff_and_verified_remarking() -> Result {
    for damaged in [false, true] {
        let f = Fixture::new(Some("OZON_FBS"), false)?;
        f.receive(1, 501, true, false)?;
        let mut v = f.movement(1, 501, false)?;
        v["traceability"]["scans"] = json!([SCAN]);
        f.write(PREPARE, &v)?;
        let task: WithdrawalTask = serde_json::from_str(&f.scalar::<String>(
            "SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic='SellerWithdrawalTask'",
        )?)?;
        let receipt_cmd = json!({"taskId":task.id,"signature":f.sign(RECEIPT,&task)?});
        f.write(RECEIPT, &receipt_cmd)?;
        let mut returned = receipt(&f)?;
        returned["traceability"]["returnTaskId"] = json!(task.id);
        returned["traceability"]["scans"] = json!([if damaged { UNIT } else { SCAN }]);
        reject(f.write(RECEIVE, &returned), 422, INVALID)?;
        v["traceability"]["taskId"] = json!(task.id);
        f.write("inventory.issue", &v)?;
        let root = &f.write(RECEIVE, &returned)?["lotIds"][0];
        let unit = f.unit()?;
        assert_eq!(&unit["lotId"], root);
        assert_eq!(
            unit["state"],
            if damaged {
                "QUARANTINE_DAMAGED_KIZ"
            } else {
                "IN_STOCK"
            }
        );
        let mut again = f.movement(1, 501, false)?;
        let new_scan = SCAN.replace("sig", "new");
        again["traceability"]["scans"] = json!([if damaged { &new_scan } else { SCAN }]);
        if damaged {
            reject(
                f.write(PREPARE, &again),
                403,
                "aifina.auth.ai_execution_forbidden",
            )?;
            let facts = json!([
                root,
                again["basisId"],
                again["traceability"]["lineId"],
                new_scan
            ]);
            again["traceability"]["confirmation"] = json!(f.sign("inventory.remark", &facts)?);
        }
        f.write(PREPARE, &again)?;
        reject(f.write(RECEIPT, &receipt_cmd), 409, INVALID)?;
        assert_eq!(f.unit()?["state"], "FBS_WITHDRAWAL_PENDING");
    }
    Ok(())
}
#[test]
fn effective_channel_and_holiday_gap() -> Result {
    for channel in ["YANDEX_DBS", "YANDEX_FBS", "WB_FBS", "OZON_REAL_FBS"] {
        let f = Fixture::new(Some("FBO"), false)?;
        f.receive(1, 501, true, false)?;
        let mut v = f.movement(1, 501, false)?;
        v["traceability"]["scans"] = json!([SCAN]);
        let calendar = id("jur")?;
        f.db.execute("UPDATE core_organization SET settings=json_set(settings,'$.traceability.calendarId',?1,'$.traceability.skus.'||?2||'.channel',?3)",params![calendar,v["itemVariantId"].as_str(),channel])?;
        let due = if channel == "OZON_REAL_FBS" {
            DATE
        } else {
            reject(f.write(PREPARE, &v), 422, INVALID)?;
            for (day, kind) in [
                (16, "WORKING"),
                (17, "HOLIDAY"),
                (18, "WEEKEND"),
                (19, "SHORTENED"),
                (20, "WORKING"),
            ] {
                f.db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)",params![id("cal")?,calendar,format!("2026-04-{day}"),kind,id("src")?])?;
            }
            "2026-04-20"
        };
        f.write(PREPARE, &v)?;
        assert_eq!(f.unit()?["deadline"], due);
        assert_eq!(f.scalar::<i64>(TASK_COUNT)?, 1);
    }
    Ok(())
}

#[test]
fn commission_emits_one_correction_for_the_valued_unit() -> Result {
    for reason in ["WITHDRAWN_SHORTAGE", "REGRADE_KIZ_MISMATCH"] {
        let mut f = Fixture::new(Some("FBO"), false)?;
        f.receive(1, 501, true, false)?;
        let member = id("mem")?;
        let approver = ActorId::generate();
        for (m, user) in [(&member, &f.ctx.actor_id), (&id("mem")?, &approver)] {
            f.db.execute("INSERT INTO core_membership(org_id,id,created_at,user_id,role) VALUES(?1,?2,1,?3,'owner')",(f.ctx.org_id.as_str(),m,user.as_str()))?;
        }
        let sheet=f.write("inventory.stocktake.open",&json!({"warehouseId":f.base["warehouseId"],"itemVariantId":f.base["itemVariantId"],"custody":"OWN","commission":{"members":[member],"method":"FIFO","accountId":f.base["accountId"]}}))?;
        let sheet = &sheet["aggregateId"];
        f.write(
            stocktake::RECORD,
            &json!({"stocktakeId":sheet,"rawQtyMicro":"0"}),
        )?;
        f.ctx.actor_id = approver;
        let v = f.movement(1, 501, false)?;
        let mut approve = json!({"stocktakeId":sheet,"traceability":{"documentId":v["basisId"],"lineId":v["traceability"]["lineId"],"scans":[SCAN]}});
        if reason == "REGRADE_KIZ_MISMATCH" {
            approve["traceability"]["regradeScans"] = json!([SCAN]);
            reject(f.write(stocktake::APPROVE, &approve), 422, INVALID)?;
            approve["traceability"]["regradeScans"] = json!([SCAN.replace("A91B", "other")]);
        }
        f.write(stocktake::APPROVE, &approve)?;
        reject(f.write(stocktake::APPROVE, &approve), 409, INVALID)?;
        assert_eq!(f.unit()?["state"], reason);
        assert_eq!(f.scalar::<String>("SELECT group_concat(payload_jcs->>'reason') FROM sys_outbox WHERE org_id=?1 AND topic='MarkingCorrectionTask'")?,reason);
    }
    Ok(())
}

#[test]
fn seller_rejects_later_fifo_layer_and_changed_verification_fields() -> Result {
    let f = Fixture::new(Some("OZON_FBS"), false)?;
    f.receive(1, 501, true, false)?;
    let later = SCAN.replace("A91B", "second");
    let mut next = receipt(&f)?;
    next["traceability"]["scans"] = json!([later]);
    f.write(RECEIVE, &next)?;
    let mut issue = f.movement(1, 501, false)?;
    issue["traceability"]["scans"] = json!([later]);
    reject(f.write(PREPARE, &issue), 422, INVALID)?;
    issue["traceability"]["scans"] = json!([SCAN.replace("sig", "different")]);
    reject(
        f.write(PREPARE, &issue),
        422,
        "aifina.marking.fbs_kiz_scan_required",
    )?;
    assert_eq!(f.scalar::<i64>(TASK_COUNT)?, 0);
    assert_eq!(f.unit()?["state"], "IN_STOCK");
    Ok(())
}
