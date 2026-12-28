use super::*;

pub(super) fn private(text: &str) {
    for token in [
        "worker-",
        "old-name",
        "private-cohort",
        "emp_000",
        "per_000",
        "employmentExtRef",
        "hoursScaled2",
    ] {
        assert!(!text.contains(token), "private field {token}");
    }
}
const CODES: [&str; 9] = ["Я", "Н", "РВ", "С", "ОТ", "Б", "К", "ДО", "В"];
fn shifts(revision: i64, n: usize) -> Value {
    let mut body = batch(revision);
    body["halfMonthScope"] = json!("FIRST_HALF_1_15");
    let rows: Vec<_> = (0..n)
        .map(|i| {
            let name = if i < 15 {
                "employee".into()
            } else {
                format!("worker-{}", i / 15)
            };
            json!({"employmentExtRef":name,"workDate":format!("2026-04-{:02}",i%15+1),
                   "code":CODES[i%9],"hoursScaled2":800})
        })
        .collect();
    body["employeeShifts"] = json!(rows);
    body
}

async fn sizes(host: &Host, app: &Router) -> Check {
    let mut invalid = shifts(10, 501);
    for (field, v) in [
        ("workDate", json!("2026-04-16")),
        ("workDate", json!("2026-04-31")),
        ("hoursScaled2", json!(-1)),
        ("code", json!("unknown")),
    ] {
        let old = std::mem::replace(&mut invalid["employeeShifts"][500][field], v);
        post(app, &invalid, 422, INVALID).await?;
        invalid["employeeShifts"][500][field] = old;
    }
    for name in ["old-name", "unresolved"] {
        invalid["employeeShifts"][500] =
            json!({"employmentExtRef":name,"workDate":"2026-04-01","code":"Я","hoursScaled2":800});
        post(app, &invalid, 422, INVALID).await?;
    }
    let mut expired = batch(12);
    expired["periodMonth"] = json!("2026-03");
    expired["employeeShifts"][0] = json!({"employmentExtRef":"old-name","workDate":"2026-03-31","code":"Я","hoursScaled2":800});
    post(app, &expired, 422, INVALID).await?;
    let mut overflow = payout::summary(40, i64::MAX);
    overflow["summaryLines"] = json!([overflow["summaryLines"][0], overflow["summaryLines"][0]]);
    post(app, &overflow, 422, INVALID).await?;
    let foreign = host.app("dir_00000000000000000000000099", false).await?;
    post(&foreign, &batch(1), 403, "axioma.auth.permission_denied").await?;
    for (field, v) in [
        ("grossMinor", json!({"currency":"USD","minor":"100"})),
        ("ndflMinor", json!({"currency":"RUB","minor":42})),
    ] {
        let mut malformed = payout::summary(40, 0);
        malformed["summaryLines"][0][field] = v;
        post(app, &malformed, 422, INVALID).await?;
    }
    let pg = host.server.is_some();
    for (table, condition) in [
        (
            "pay_timesheet_t13",
            "NEW.work_date='2026-04-15' AND NEW.employment_id='emp_00000000000000000000000079'",
        ),
        (
            "cmd_receipt",
            "NEW.command_type='payroll.attendance.timesheet'",
        ),
    ] {
        let (add, remove) = if pg {
            (format!("CREATE FUNCTION fail_import() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'attendance interruption'; END $$;
              CREATE TRIGGER interrupt BEFORE INSERT ON {table} FOR EACH ROW WHEN ({condition}) EXECUTE FUNCTION fail_import()"),
              format!("DROP TRIGGER interrupt ON {table}; DROP FUNCTION fail_import()"))
        } else {
            (
                format!(
                    "CREATE TRIGGER interrupt BEFORE INSERT ON {table} WHEN {condition} BEGIN SELECT RAISE(ABORT,'attendance interruption'); END;"
                ),
                "DROP TRIGGER interrupt".into(),
            )
        };
        host.fixture(&add).await?;
        let mut last = shifts(14, 1200);
        last["employeeShifts"][0]["employmentExtRef"] = json!("old-name");
        post(app, &last, 500, "aifina.tax.storage_error").await?;
        host.fixture(&remove).await?;
        host.expect("SELECT (SELECT count(*) FROM pay_timesheet_t13)+(SELECT count(*) FROM seam_attendance_inbox WHERE mode='RAW_TIMESHEET_T13')+(SELECT count(*) FROM sys_outbox WHERE topic='payroll.draft.recalculate')+(SELECT count(*) FROM cmd_receipt WHERE command_type='payroll.attendance.timesheet')+(SELECT count(*) FROM ext_identity_link WHERE external_id='01963a80-7c10-7000-8000-000000000014')",0).await?;
    }
    for (rev, n) in [(11, 499), (12, 500), (13, 501), (14, 1200)] {
        let mut b = shifts(rev, n);
        b["employeeShifts"][0]["employmentExtRef"] = json!("old-name");
        post(app, &b, 200, "").await?;
        host.expect(&format!("SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no={rev} AND is_sensitive AND direction_id='{DIR}' AND hours_scaled_2=800"),i64::try_from(n)?).await?;
    }
    for (code, total) in CODES
        .iter()
        .zip([134, 134, 134, 133, 133, 133, 133, 133, 133])
    {
        host.expect(
            &format!(
                "SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no=14 AND code='{code}'"
            ),
            total,
        )
        .await?;
    }
    Ok(())
}
async fn schedules(host: &Host, app: &Router) -> Check {
    let original = post(app, &batch(1), 200, "").await?;
    post(app, &batch(2), 200, "").await?;
    let mut switch = payout::summary(3, 0);
    switch["periodMonth"] = json!("2026-04");
    post(app, &switch, 409, STALE).await?;
    for seed in 0..500 {
        let mut stale = batch(20000 + seed);
        stale["revisionNo"] = json!(1 + seed % 2);
        let mut changed = batch(1);
        changed["employeeShifts"][0]["hoursScaled2"] = json!(seed);
        let replay = batch(1);
        let requests = [(&changed, 409), (&stale, 409), (&replay, 200)];
        for step in 0..3 {
            let (body, status) = requests[((seed * 17 + step * (1 + seed % 2)) % 3) as usize];
            let (actual, value) = request(app, body).await?;
            assert_eq!(actual, status, "seed {seed}, step {step}, {value}");
            if status == 200 {
                assert_eq!(
                    value["cmdReceiptId"], original["cmdReceiptId"],
                    "seed {seed}"
                );
                assert_eq!(value["data"]["inboxId"], original["data"]["inboxId"]);
                assert_eq!(value["idempotencyReplayed"], true);
            } else {
                assert_eq!(value["code"], STALE, "seed {seed}, step {step}");
            }
        }
    }
    host.expect(
        "SELECT count(*) FROM seam_attendance_inbox WHERE period_month='2026-04'",
        6,
    )
    .await?;
    Ok(())
}

async fn concurrent(host: &Host, app: &Router) -> Check {
    let start = Arc::new(tokio::sync::Barrier::new(3));
    let send = |rev: i64| {
        let start = start.clone();
        let app = app.clone();
        tokio::spawn(
            async move {
                let mut body = batch(rev);
                body["employeeShifts"][0]["hoursScaled2"] = json!(rev * 100);
                start.wait().await;
                request(&app, &body).await.map_err(|e| e.to_string())
            }
            .with_current_subscriber(),
        )
    };
    let (low, high) = (send(3), send(4));
    start.wait().await;
    host.close("2026-04-30", "RSBU").await?;
    let (status, response) = low.await??;
    if status == 409 {
        assert_eq!(response["code"], STALE);
    } else {
        assert_eq!(status, 200, "{response}");
    }
    let (status, response) = high.await??;
    assert_eq!(status, 200, "{response}");
    host.expect("SELECT max(revision_no) FROM seam_attendance_inbox WHERE period_month='2026-04' AND half_month_scope='FULL_MONTH'",4).await?;
    host.expect("SELECT count(*) FROM seam_attendance_inbox i LEFT JOIN pay_timesheet_t13 t ON t.org_id=i.org_id AND t.inbox_id=i.id
      LEFT JOIN pay_retro_recalc_queue q ON q.org_id=i.org_id AND q.inbox_id=i.id
      WHERE i.revision_no=4 AND ((i.outcome='APPLIED' AND t.hours_scaled_2=400 AND q.id IS NULL)
        OR (i.outcome='QUEUED_RETRO' AND t.id IS NULL AND q.corrected_shifts_jcs='[{\"code\":\"Я\",\"hoursScaled2\":400,\"workDate\":\"2026-04-15\"}]'))",1).await?;
    host.expect("SELECT count(*) FROM seam_attendance_inbox i JOIN pay_timesheet_t13 t ON t.org_id=i.org_id AND t.inbox_id=i.id WHERE i.period_month='2026-04' AND i.half_month_scope='FIRST_HALF_1_15' AND i.revision_no=14",1200).await?;
    let mut correction = batch(5);
    correction["employeeShifts"][0]["hoursScaled2"] = json!(675);
    post(app, &correction, 200, "").await?;
    Ok(())
}
pub(super) async fn exercise(host: &Host, app: &Router) -> Check {
    sizes(host, app).await?;
    schedules(host, app).await?;
    concurrent(host, app).await
}

async fn register(host: &Host, sensitive: bool) -> Check {
    let mut c = context()?;
    c.read_sensitive = sensitive;
    let key = "payroll.register.read";
    let filters = json!({"personId":"per_00000000000000000000000000"});
    let page = if let Some(pg) = &host.server {
        pg::PgSemanticQuery::new(pg.placement()?)
            .execute(
                &c,
                QueryRequest {
                    view_key: key.into(),
                    filters,
                    cursor: None,
                    limit: 10,
                },
            )
            .await
    } else {
        let tx = host.file.begin_immediate_write().await?;
        let result = adapters::payroll::reads::query(tx.conn()?, &c, key, &filters, NOW * 1000);
        if result.is_ok() {
            tx.commit()?;
        }
        result
    };
    if sensitive {
        let data = page?.data;
        assert_eq!(
            data["rows"][0]["amount"],
            json!({"currency":"RUB","minor":"12500"})
        );
        let id = data["auditId"].as_str().ok_or("audit")?;
        host.expect(&format!("SELECT count(*) FROM authz_read_audit WHERE id='{id}' AND resource_type='pay_calc_register' AND row_count=1 AND sensitivity='SENSITIVE_HR_PAYROLL'"),1).await?;
    } else {
        let e = page.err().ok_or("unauthorized read")?;
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.authz.sensitive_scope_denied")
        );
    }
    Ok(())
}
async fn local_isolation(host: &Host) -> Check {
    use adapters::sibling::attendance::{Admission, RAW, local_write};
    let mut foreign = context()?;
    foreign.tenant_id = aifina_core::TenantId::generate();
    let mut sibling = context()?;
    sibling.org_id = aifina_core::OrgId::parse(OTHER)?;
    let mut restricted = context()?;
    restricted.read_sensitive = false;
    for (c, status, code) in [
        (foreign, 403, "axioma.auth.permission_denied"),
        (sibling, 422, INVALID),
        (restricted, 403, "axioma.auth.permission_denied"),
    ] {
        let body = batch(7);
        let permit = Admission::signed(&c, "SIBLING", &canonicalize_jcs_bytes(&body)?)?;
        let cmd = CommandEnvelope {
            command_key: RAW.into(),
            idempotency_key: "foreign-import".into(),
            payload: body,
        };
        let tx = host.file.begin_immediate_write().await?;
        let err = local_write(&tx, &c, &cmd, &permit, NOW * 1000)
            .err()
            .ok_or("unauthorized attendance import succeeded")?;
        assert_eq!((err.status, err.code.as_str()), (status, code));
        private(&err.detail);
    }
    host.expect(
        "SELECT count(*) FROM seam_attendance_inbox WHERE revision_no=7",
        0,
    )
    .await
}

async fn isolation(server: &Server) -> Check {
    let mut sibling = context()?;
    sibling.org_id = aifina_core::OrgId::parse(OTHER)?;
    let mut stranger = journal_host::ctx();
    database::seed_pg_org_and_accounts(
        &server.admin,
        stranger.tenant_id.as_str(),
        stranger.org_id.as_str(),
        1,
        "ACTIVE",
        false,
    )
    .await?;
    stranger.active_role_id = "hr_payroll".into();
    for c in [sibling, stranger] {
        for table in [
            "seam_attendance_inbox",
            "pay_timesheet_t13",
            "pay_retro_recalc_queue",
        ] {
            let mut tx = server.tx(&c).await?;
            let n: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(n, 0);
            let statement = match table {
                "seam_attendance_inbox" => {
                    "INSERT INTO seam_attendance_inbox(org_id,id,external_batch_uuid,period_month,half_month_scope,revision_no,mode,digest_sha256_hex,outcome,received_at_utc_ms) VALUES($1,$2,'foreign','2026-12','FULL_MONTH',1,'RAW_TIMESHEET_T13',repeat('a',64),'APPLIED',1)"
                }
                "pay_timesheet_t13" => {
                    "INSERT INTO pay_timesheet_t13(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,work_date,revision_no,code,hours_scaled_2) VALUES($1,$2,$2,$2,$2,true,'2026-12-01',1,'Я',800)"
                }
                _ => {
                    "INSERT INTO pay_retro_recalc_queue(org_id,id,inbox_id,employment_id,direction_id,is_sensitive,affected_period_month,trigger_revision_no,corrected_shifts_jcs,created_at_utc_ms) VALUES($1,$2,$2,$2,$2,true,'2026-12',1,'[]',1)"
                }
            };
            let err = sqlx::query(statement)
                .bind(ORG)
                .bind("ext_00000000000000000000000001")
                .execute(tx.conn())
                .await
                .err()
                .ok_or("foreign insert succeeded")?;
            assert_eq!(
                err.as_database_error().and_then(|e| e.code()).as_deref(),
                Some("42501"),
                "{err}"
            );
        }
    }
    for (dir, read) in [(DIR, false), ("dir_00000000000000000000000099", true)] {
        let mut c = context()?;
        c.visible_direction_ids = dir.into();
        c.read_sensitive = read;
        let mut tx = server.tx(&c).await?;
        let n:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM pay_timesheet_t13)+(SELECT count(*) FROM pay_retro_recalc_queue)").fetch_one(tx.conn()).await?;
        assert_eq!(n, 0);
    }
    Ok(())
}
pub(super) async fn persisted(host: &Host) -> Check {
    host.expect(
        "SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no IN (11,12,13,14)",
        2700,
    )
    .await?;
    // Independent expectations at both sides of each 500-row boundary and the last day.
    for (employee, date, code) in [
        (0, "01", "Я"),
        (33, "05", "ОТ"),
        (33, "06", "Б"),
        (66, "10", "Я"),
        (66, "11", "Н"),
        (79, "15", "РВ"),
    ] {
        host.expect(&format!("SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no=14
            AND employment_id='emp_{employee:026}' AND work_date='2026-04-{date}' AND code='{code}' AND hours_scaled_2=800"),1).await?;
    }
    host.expect("SELECT count(*) FROM pay_retro_recalc_queue WHERE trigger_revision_no=5 AND status='PENDING_ZUP_RETRO' AND corrected_shifts_jcs='[{\"code\":\"Я\",\"hoursScaled2\":675,\"workDate\":\"2026-04-15\"}]'",1).await?;
    host.expect(
        "SELECT count(*) FROM pay_timesheet_t13 WHERE revision_no=5",
        0,
    )
    .await?;
    host.expect("SELECT count(*) FROM fin_journal_line WHERE direction_id IS NOT NULL OR party_id IS NOT NULL",0).await?;
    host.expect("SELECT count(*) FROM (SELECT payload_jcs AS body FROM sys_outbox UNION ALL SELECT result_json FROM cmd_receipt UNION ALL SELECT payload FROM fin_posting_group) public_rows WHERE body LIKE '%worker-%' OR body LIKE '%employee%' OR body LIKE '%emp_000%' OR body LIKE '%hoursScaled2%' OR body LIKE '%private-cohort%'",0).await?;
    register(host, false).await?;
    register(host, true).await?;
    if let Some(pg) = &host.server {
        host.expect("SELECT count(*) FROM pg_roles WHERE rolname=current_user AND pg_has_role(current_user,'axioma_app','member') AND NOT rolbypassrls AND NOT rolsuper",1).await?;
        isolation(pg).await?;
    } else {
        local_isolation(host).await?;
    }
    Ok(())
}
