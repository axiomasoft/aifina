//! Recalculate the imported snapshot, including an employment missing from the correction.
use super::*;
use crate::{
    adapters::sibling::{
        attendance::{Admission, RAW, local_write},
        attendance_fixtures::batch,
    },
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_core::{ActorKind, canonicalize_jcs_bytes};
use aifina_ports::CommandEnvelope;

async fn import(host: &SqliteLifecycleHost, ctx: &TenantCtx, revision: i64) -> Result<(), Error> {
    let mut service = ctx.clone();
    service.actor_kind = ActorKind::Service;
    service.correlation_id = CommandReceiptId::generate();
    let mut body = batch(revision);
    body["periodMonth"] = json!(JUNE);
    let mut shifts = Vec::new();
    for day in 1..=20 {
        for name in ["kept", "removed"] {
            if revision == 2 && name == "removed" {
                continue;
            }
            let code = if revision == 2 && day > 17 {
                "Б"
            } else {
                "Я"
            };
            shifts.push(json!({"employmentExtRef":name,"workDate":format!("2026-06-{day:02}"),"code":code,"hoursScaled2":800}));
        }
    }
    body["employeeShifts"] = json!(shifts);
    let permit = Admission::signed(&service, "SIBLING", &canonicalize_jcs_bytes(&body)?)?;
    let cmd = CommandEnvelope {
        command_key: RAW.into(),
        idempotency_key: body["batchId"].as_str().ok_or("missing batch ID")?.into(),
        payload: body,
    };
    let tx = host.begin_immediate_write().await?;
    let receipt = local_write(&tx, &service, &cmd, &permit, NOW * 1000 + revision)?;
    assert_eq!(
        receipt.data["status"],
        if revision == 1 {
            "APPLIED"
        } else {
            "QUEUED_RETRO"
        }
    );
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn imported_retro_survives_restart_and_newer_source() -> Result<(), Error> {
    let (dir, host, mut ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch(include_str!("../../../../sql/sys_outbox.sql"))?;
    let h = personnel(db, &ctx, 10_000_000)?;
    let org = ctx.org_id.as_str();
    let removed = id("emp");
    let slot = id("slt");
    db.execute("INSERT INTO hr_staffing_slot(org_id,id,direction_id,position_title,okz_code_5,fte_limit_bps,base_salary_minor,created_at) VALUES(?1,?2,?3,'Employee','11111',10000,10000000,1)",params![org,slot,ctx.visible_direction_ids])?;
    db.execute("INSERT INTO hr_employment(id,org_id,person_id,staffing_slot_id,direction_id,employment_kind,hired_on,created_at) VALUES(?1,?2,?3,?4,?5,'PRIMARY_TD','2026-03-10',1)",params![removed,org,h.person_id.as_str(),slot,ctx.visible_direction_ids])?;
    let people = [("kept", h.employment_id.as_str()), ("removed", &removed)];
    for (name, emp) in people {
        db.execute("INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id) VALUES(?1,?2,1,'SIBLING',?3,'employment',?4)",params![id("ext"),org,name,emp])?;
        db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-06','2026-06','2026-06-01','2026-06-30','SALARY',10,'2000','RES_MAIN_5STEP',20000,10000000,1)",params![id("pcr"),org,h.person_id.as_str(),emp,ctx.visible_direction_ids])?;
    }
    activate(db, &mut ctx)?;
    tx.commit()?;
    import(&host, &ctx, 1).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for (_, emp) in people {
        command(
            db,
            &ctx,
            "payroll.tranche.post",
            &tranche(emp, JUNE, "2026-06-30", 10_000_000, "FINAL_H2"),
        )?;
    }
    for status in ["SOFT_CLOSED", "HARD_CLOSED"] {
        assert_eq!(db.execute("UPDATE fin_period_lock SET lock_status=?1,lock_epoch=lock_epoch+1,updated_by='owner',updated_at=1 WHERE book_code='RSBU' AND period_id='2026-06'",[status])?,1);
    }
    tx.commit()?;
    import(&host, &ctx, 2).await?;
    host.suspend_or_shutdown(true).await?;
    drop(host);
    let host = SqliteLifecycleHost::open(
        dir.path().join("db/payroll.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    import(&host, &ctx, 3).await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no=1 AND code='Я'",
        40,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_retro_recalc_queue WHERE trigger_revision_no=2 AND corrected_shifts_jcs='[]'",
        1,
    )?;
    for (emp, amount, days) in [
        (h.employment_id.as_str(), -1_500_000, -3000),
        (&removed, -10_000_000, -20000),
    ] {
        let q:String=db.query_row("SELECT id FROM pay_retro_recalc_queue WHERE employment_id=?1 AND trigger_revision_no=2 AND status='PENDING_ZUP_RETRO'",[emp],|r|r.get(0))?;
        let req = json!({"revisionId":q,"inPeriodMonth":JULY});
        for _ in 0..2 {
            command(db, &ctx, "payroll.retro.recalculate", &req)?;
        }
        let delta:(i64,i64)=db.query_row("SELECT amount_minor,worked_days_milli FROM pay_calc_register WHERE employment_id=?1 AND is_retro_delta AND in_period_month='2026-07' AND for_period_month='2026-06'",[emp],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(delta, (amount, days));
    }
    expect_count(
        db,
        "SELECT count(*) FROM pay_calc_register WHERE is_retro_delta",
        2,
    )?;
    expect_count(db, "SELECT count(*) FROM pay_revision_result", 2)?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_retro_recalc_queue WHERE trigger_revision_no=2 AND status='PROCESSED_IN_OPEN_PERIOD'",
        2,
    )?;
    expect_count(
        db,
        "SELECT count(*) FROM pay_retro_recalc_queue WHERE trigger_revision_no=3 AND status='PENDING_ZUP_RETRO'",
        2,
    )?;
    tx.commit()?;
    Ok(())
}
