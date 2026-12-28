use super::{
    replay_transaction, restore_snapshot_rows,
    tests::{baseline, read_tables},
};
use rusqlite::Connection;

const ORG: &str = "org_01J00000000000000000000001";
type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn employment_snapshots_restore_occupancy_before_counting_legacy_slots() -> TestResult {
    let source = baseline()?;
    let direction = "dir_01J00000000000000000000001";
    let slot = "hsl_01J00000000000000000000001";
    source.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,1,'Sales','sales',1,'/')", [ORG, direction])?;
    source.execute(
        "INSERT INTO hr_staffing_slot(org_id,id,direction_id,position_title,okz_code_5,fte_limit_bps,base_salary_minor,created_at)
         VALUES(?1,?2,?3,'Sales','12345',10000,30000,1)", [ORG, slot, direction])?;
    for (n, start) in [(1, "2026-01-01"), (2, "2026-02-01")] {
        let person = format!("pty_{n:026}");
        let vault = format!("hpv_{n:026}");
        let employment = format!("emp_{n:026}");
        source.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
            VALUES(?1,?2,?3,printf('%064x',?4),x'0001',1)", (ORG, &vault, &person, n))?;
        source.execute(
            "INSERT INTO hr_person(org_id,id,hr_pii_vault_id,snils_blind_idx,created_at)
            VALUES(?1,?2,?3,printf('%064x',?4),1)",
            (ORG, &person, &vault, n),
        )?;
        source.execute("INSERT INTO hr_employment(org_id,id,person_id,staffing_slot_id,direction_id,employment_kind,hired_on,created_at)
            VALUES(?1,?2,?3,?4,?5,'PRIMARY_TD',?6,1)", (ORG, &employment, &person, slot, direction, start))?;
        if n == 1 {
            source.execute("INSERT INTO hr_position_occupancy(org_id,id,employment_id,staffing_slot_id,direction_id,valid_from,valid_to,fte_fraction_bps,recorded_at)
                VALUES(?1,'occ_01J00000000000000000000001',?2,?3,?4,?5,'2026-02-01',10000,1)", (ORG, &employment, slot, direction, start))?;
            source.execute("INSERT INTO pay_calc_register(org_id,id,person_id,employment_id,in_period_month,for_period_month,for_start_date,for_end_date,
                component_code,priority_band,pit_income_code,pit_base_group,amount_minor,created_at)
                VALUES(?1,'pay_01J00000000000000000000001',?2,?3,'2026-01','2026-01',?4,'2026-01-31','SALARY',1,'2000','RES_MAIN_5STEP',30000,1)",
                (ORG, &person, &employment, start))?;
            source.execute("INSERT INTO hr_pay_period_tranche(org_id,id,employment_id,direction_id,kind,accrual_month,cash_date,currency,
                actual_minor,net_minor,offset_minor,cash_bases_jcs,carry_jcs,request_sha256,pack_sha256,result_jcs,created_at)
                VALUES(?1,'pay_01J00000000000000000000002',?2,?3,'FINAL_H2','2026-01','2026-01-31','USD',
                30000,27000,0,'[]','[]',hex(zeroblob(32)),hex(zeroblob(32)),'{}',1)", (ORG, &employment, direction))?;
        }
    }
    source.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
        VALUES(?1,'RSBU','2026-01','HARD_CLOSED',3,'payroll',2)", [ORG])?;
    let read = |db: &Connection| {
        read_tables(
            db,
            ORG,
            &[
                "ref_direction",
                "hr_pii_vault",
                "hr_person",
                "hr_staffing_slot",
                "hr_employment",
                "hr_position_occupancy",
                "pay_calc_register",
                "hr_pay_period_tranche",
                "fin_period_lock",
            ],
        )
    };
    let snapshot = read(&source)?;
    assert_eq!(snapshot["hr_pay_period_tranche"][0]["net_minor"], "27000");
    let mut target = baseline()?;
    let mut legacy = read_tables(
        &source,
        ORG,
        &[
            "ref_direction",
            "hr_pii_vault",
            "hr_person",
            "hr_staffing_slot",
            "hr_employment",
        ],
    )?;
    legacy
        .get_mut("hr_employment")
        .ok_or("missing employment")?
        .truncate(1);
    replay_transaction(&mut target, false, |db| {
        restore_snapshot_rows(db, ORG, &legacy)
    })?;
    for _ in 0..2 {
        replay_transaction(&mut target, false, |db| {
            restore_snapshot_rows(db, ORG, &snapshot)
        })?;
        assert_eq!(read(&target)?, snapshot);
    }
    Ok(())
}

#[test]
fn stock_snapshots_replay_changes_with_origin_guards_enabled() -> TestResult {
    let source = baseline()?;
    let member = "mem_01J00000000000000000000001";
    let movement = "mov_01J00000000000000000000001";
    let item = "itm_01J00000000000000000000001";
    let variant = "sku_01J00000000000000000000001";
    let warehouse = "whs_01J00000000000000000000001";
    source.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,1,'Stock','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')", [ORG])?;
    source.execute(
        "INSERT INTO core_membership(org_id,id,created_at,user_id,role)
        VALUES(?1,?2,1,'usr_01J00000000000000000000001','owner')",
        [ORG, member],
    )?;
    for (id, kind) in [
        (item, "item"),
        (variant, "item_variant"),
        (warehouse, "warehouse"),
    ] {
        source.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at)
            VALUES(?1,?2,0,?3,'{}',1,1)", [ORG,id,kind])?;
    }
    source.execute("INSERT INTO inv_stock_movement(id,org_id,item_id,item_variant_id,warehouse_id,custody,basis_id,qty_micro)
        VALUES(?1,?2,?3,?4,?5,'OWN','doc_01J00000000000000000000001',9007199254740993)", [movement,ORG,item,variant,warehouse])?;
    source.execute(
        "INSERT INTO inv_movement_sequence(org_id,id,movement_id,seq) VALUES(?1,?2,?2,1)",
        [ORG, movement],
    )?;
    source.execute(
        "INSERT INTO inv_stocktake(org_id,id,snapshot_seq,commission_members,quorum,status)
        VALUES(?1,'stk_01J00000000000000000000001',1,json_array(?2),1,'OPEN')",
        [ORG, member],
    )?;
    let read = |db: &Connection| {
        read_tables(
            db,
            ORG,
            &[
                "core_organization",
                "core_membership",
                "cst_record",
                "inv_stock_movement",
                "inv_movement_sequence",
                "inv_stocktake",
            ],
        )
    };
    let snapshot = read(&source)?;
    assert_eq!(
        snapshot["inv_stock_movement"][0]["qty_micro"],
        "9007199254740993"
    );
    let mut target = baseline()?;
    replay_transaction(&mut target, false, |db| {
        restore_snapshot_rows(db, ORG, &snapshot)
    })?;
    assert_eq!(read(&target)?, snapshot);

    let mut forged = snapshot;
    forged.get_mut("inv_stocktake").ok_or("missing stocktake")?[0]["snapshot_seq"] = "2".into();
    let error = replay_transaction(&mut target, false, |db| {
        restore_snapshot_rows(db, ORG, &forged)
    })
    .expect_err("origin was changed");
    assert!(error.to_string().contains("ERR_STOCK_IMMUTABLE"), "{error}");
    source.execute(
        "UPDATE inv_stocktake SET status='CLOSED',approver_membership_id=?2 WHERE org_id=?1",
        [ORG, member],
    )?;
    let closed = read(&source)?;
    for _ in 0..2 {
        replay_transaction(&mut target, false, |db| {
            restore_snapshot_rows(db, ORG, &closed)
        })?;
        assert_eq!(read(&target)?, closed);
    }
    Ok(())
}
