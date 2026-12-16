use super::*;
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};

type Error = Box<dyn std::error::Error>;
const PERSON: &str = "pty_00000000000000000000000001";
const SLOT: &str = "hsl_00000000000000000000000001";
const DIRECTION: &str = "dir_00000000000000000000000001";
const OTHER: &str = "dir_00000000000000000000000002";

fn event(id: &PrefixedUlid, date: BusinessDate, code: &str) -> Result<HrEfs1OutboxRecord, Error> {
    let order = PrefixedUlid::generate("efs")?;
    Ok(HrEfs1OutboxRecord {
        signed_event_id: order.to_string(),
        id: order,
        employment_id: id.clone(),
        event_code: code.into(),
        gph_trauma_insured: false,
        event_date: date,
        statutory_deadline_ts: 1,
        status: "QUEUED".into(),
        xml_vaulter_ref: None,
    })
}

fn hire(start: &str, bps: i64, kind: &str) -> Result<(PrefixedUlid, PayrollRepoMutation), Error> {
    let id = PrefixedUlid::generate("emp")?;
    let hired_on = BusinessDate::parse(start)?;
    let employment = HrEmploymentRecord {
        id: id.clone(),
        person_id: PrefixedUlid::parse(PERSON)?,
        staffing_slot_id: Some(PrefixedUlid::parse(SLOT)?),
        direction_id: PrefixedUlid::parse(OTHER)?,
        employment_kind: kind.into(),
        fte_fraction_bps: bps,
        rk_statutory_bps: 10_000,
        sn_statutory_bps: 0,
        is_executive_secret: false,
        hired_on,
        terminated_on: None,
    };
    let mutation =
        PayrollRepoMutation::InsertEmploymentAndEfs1(employment, event(&id, hired_on, "HIRE")?);
    Ok((id, mutation))
}

async fn write(
    host: &SqliteLifecycleHost,
    ctx: &TenantCtx,
    mutation: PayrollRepoMutation,
) -> Result<(), ProblemDetails> {
    let tx = host.begin_immediate_write().await.map_err(db_err)?;
    SqlitePayrollRepo {
        conn: tx.conn().map_err(db_err)?,
        ctx,
        req_hash: String::new(),
        idempotency: "order",
        group_seq: 0,
        keyring: None,
        hire_pii: None,
    }
    .mutate(mutation, 42)?;
    tx.commit().map_err(db_err)
}

async fn counts(host: &SqliteLifecycleHost) -> Result<(i64, i64, i64), Error> {
    let tx = host.begin_immediate_write().await?;
    Ok(tx.conn()?.query_row(
        "SELECT (SELECT count(*) FROM hr_employment), (SELECT count(*) FROM hr_position_occupancy),
                (SELECT count(*) FROM hr_efs1_outbox)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?)
}

fn legacy_fixture(db: &Connection, org: &str) -> Result<(), Error> {
    for spec in baseline_table_specs().into_iter().filter(|t| {
        matches!(
            t.name,
            "ref_direction" | "hr_pii_vault" | "hr_person" | "hr_staffing_slot" | "hr_employment"
        )
    }) {
        db.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    for dir in [DIRECTION, OTHER] {
        db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
                    VALUES(?1,?2,1,?2,?2,1,'/')", (org,dir))?;
    }
    let vault = PrefixedUlid::generate("hpv")?;
    db.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
                VALUES(?1,?2,?3,hex(zeroblob(32)),x'01',1)", (org,vault.as_str(),PERSON))?;
    db.execute(
        "INSERT INTO hr_person(org_id,id,hr_pii_vault_id,snils_blind_idx,created_at)
                VALUES(?1,?2,?3,hex(zeroblob(32)),1)",
        (org, PERSON, vault.as_str()),
    )?;
    db.execute("INSERT INTO hr_staffing_slot(org_id,id,direction_id,position_title,okz_code_5,fte_limit_bps,base_salary_minor,created_at)
                VALUES(?1,?2,?3,'Staff','12345',15000,0,1)", (org,SLOT,DIRECTION))?;
    db.execute("INSERT INTO hr_employment(org_id,id,person_id,staffing_slot_id,direction_id,employment_kind,
                fte_fraction_bps,hired_on,terminated_on,created_at)
                VALUES(?1,?2,?3,?4,?5,'PRIMARY_TD',10000,'2026-03-01','2026-04-01',1)",
               (org,PrefixedUlid::generate("emp")?.as_str(),PERSON,SLOT,OTHER))?;
    Ok(())
}

#[tokio::test]
async fn staffing_capacity_at_turnover() -> Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("staffing.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let ctx = TenantCtx {
        tenant_id: TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 0,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: DIRECTION.into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?);
    legacy_fixture(db, ctx.org_id.as_str())?;
    crate::apply_month_close_migration(db)?;
    crate::apply_month_close_migration(db)?;
    for spec in aifina_schema_gen::payroll_tables::new_tables() {
        let installed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
            [spec.name],
            |r| r.get(0),
        )?;
        assert!(installed, "expected payroll table {} on upgrade", spec.name);
    }
    tx.commit()?;

    let (part_time, assign) = hire("2026-02-01", 5000, "INTERNAL_CONCURRENT")?;
    write(&host, &ctx, assign).await?;
    let before = counts(&host).await?;
    assert_eq!(before, (2, 1, 1));
    // Fits on Feb 15. The historical assignment in a hidden direction starts on March 1.
    let conflict = write(&host, &ctx, hire("2026-02-15", 2500, "PRIMARY_TD")?.1)
        .await
        .expect_err("staffing conflict");
    assert_eq!(conflict.code, "aifina.hr.staffing_fte_exceeded");
    assert_eq!(conflict.status, 409);
    assert_eq!(
        conflict.problem_type,
        "urn:aifina:problem:hr:staffing_fte_exceeded"
    );
    assert!(conflict.hint.is_some());
    assert_eq!(counts(&host).await?, before);

    // Make the last write fail after both the employment and occupancy have been inserted.
    let (_, mut bad_event) = hire("2026-04-01", 10000, "PRIMARY_TD")?;
    if let PayrollRepoMutation::InsertEmploymentAndEfs1(_, ref mut event) = bad_event {
        event.event_code = "INVALID".into();
    }
    assert_eq!(
        write(&host, &ctx, bad_event)
            .await
            .expect_err("outbox CHECK")
            .status,
        422
    );
    assert_eq!(counts(&host).await?, before);

    let tx = host.begin_immediate_write().await?;
    let overlap = tx.conn()?.execute(
        "INSERT INTO hr_position_occupancy(org_id,id,employment_id,staffing_slot_id,direction_id,
                                          valid_from,fte_fraction_bps,recorded_at)
         SELECT org_id,?2,employment_id,staffing_slot_id,direction_id,valid_from,fte_fraction_bps,42
         FROM hr_position_occupancy WHERE employment_id=?1",
        (part_time.as_str(), PrefixedUlid::generate("occ")?.as_str()),
    ).expect_err("overlapping version");
    let overlap = db_err(overlap);
    assert_eq!(
        (overlap.status, overlap.code.as_str()),
        (409, "aifina.hr.temporal_overlap")
    );
    tx.commit()?;

    let (_, hire_at_release) = hire("2026-04-01", 10000, "PRIMARY_TD")?;
    write(&host, &ctx, hire_at_release).await?;
    let end = BusinessDate::parse("2026-04-10")?;
    write(
        &host,
        &ctx,
        PayrollRepoMutation::TerminateEmploymentAndEfs1(
            part_time.clone(),
            end,
            event(&part_time, end, "TERMINATION")?,
        ),
    )
    .await?;
    assert_eq!(counts(&host).await?, (3, 3, 3));
    let tx = host.begin_immediate_write().await?;
    let closed: (String,String,i64) = tx.conn()?.query_row(
        "SELECT succ.direction_id,succ.valid_to,succ.fte_fraction_bps FROM hr_position_occupancy prev
         JOIN hr_position_occupancy succ ON succ.org_id=prev.org_id AND succ.id=prev.superseded_by_id
         WHERE prev.org_id=?1 AND prev.employment_id=?2 AND succ.superseded_by_id IS NULL",
        (ctx.org_id.as_str(),part_time.as_str()), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    assert_eq!(closed, (DIRECTION.into(), end.to_string(), 5000));
    tx.commit()?;

    let (same_day, assign) = hire("2026-04-10", 5000, "EXTERNAL_CONCURRENT")?;
    write(&host, &ctx, assign).await?;
    write(
        &host,
        &ctx,
        PayrollRepoMutation::TerminateEmploymentAndEfs1(
            same_day.clone(),
            end,
            event(&same_day, end, "TERMINATION")?,
        ),
    )
    .await?;
    write(&host, &ctx, hire("2026-04-10", 5000, "PRIMARY_TD")?.1).await?;
    // Five ordinary versions and one distinct, already retired successor.
    let (employments, versions, events) = counts(&host).await?;
    assert_eq!((employments, versions, events), (5, 6, 6));
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let ordinary: i64 = db.query_row(
        "SELECT count(*) FROM hr_position_occupancy WHERE superseded_by_id IS NOT id",
        [],
        |r| r.get(0),
    )?;
    assert_eq!((employments, ordinary, events), (5, 5, 6));
    let terminal: (i64, i64, i64) = db.query_row(
        "SELECT count(*),count(*) FILTER(WHERE prev.superseded_by_id IS NULL),
                count(*) FILTER(WHERE prev.id<>succ.id AND succ.superseded_by_id=succ.id
                  AND succ.valid_from=?3 AND succ.valid_to IS NULL AND succ.superseded_at=42
                  AND succ.fte_fraction_bps=5000 AND prev.superseded_at=42)
         FROM hr_position_occupancy prev LEFT JOIN hr_position_occupancy succ
           ON (succ.org_id,succ.employment_id,succ.id)=(prev.org_id,prev.employment_id,prev.superseded_by_id)
         WHERE prev.org_id=?1 AND prev.employment_id=?2",
        (ctx.org_id.as_str(),same_day.as_str(),end.to_string()),
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(terminal, (2, 0, 1));
    tx.commit()?;
    let (_, mut january) = hire("2026-01-01", 5001, "EXTERNAL_CONCURRENT")?;
    if let PayrollRepoMutation::InsertEmploymentAndEfs1(ref mut employment, _) = january {
        employment.terminated_on = Some(BusinessDate::parse("2026-02-01")?);
    }
    let excessive = write(&host, &ctx, january)
        .await
        .expect_err("staffing conflict");
    assert_eq!(excessive, conflict);
    Ok(())
}
