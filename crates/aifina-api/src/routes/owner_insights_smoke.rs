//! Real HTTP + SQLite verification for Z187 tax deadline and Z188 direction-scoped logistics variance.
use super::*;
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, JournalEntryId, Money, PrefixedUlid, QtyMicro,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ledger::{
    application::rollup_projection_builder::analytic_slice,
    domain::{
        coa::{LegInput, LegSide},
        dimensions::HotDimensionSlots,
        journal::{
            JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode,
            sealed::{EntryIdentity, SealedGroup},
        },
    },
};
use aifina_store_sqlite::rusqlite::Connection;

fn ensure_dir(db: &Connection, org: &str, dir_id: &str) -> Result<(), Error> {
    db.execute(
        "INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES(?1,?2,1,?2,?2,1,'/')",
        [org, dir_id],
    )?;
    Ok(())
}

fn ensure_article(db: &Connection, org: &str, art_id: &str, name: &str) -> Result<(), Error> {
    db.execute(
        "INSERT OR IGNORE INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode)
         VALUES(?1,?2,1,?3,?3,1,'/',0,'CF_OP','DEDUCTIBLE_100')",
        [org, art_id, name],
    )?;
    Ok(())
}

fn ensure_mgmt_account(
    db: &Connection,
    org: &str,
    code: &str,
    kind: &str,
) -> Result<String, Error> {
    if let Ok(existing) = db.query_row(
        "SELECT id FROM fin_account_version WHERE org_id=?1 AND code=?2 LIMIT 1",
        [org, code],
        |r| r.get::<_, String>(0),
    ) {
        return Ok(existing);
    }
    let account = AccountId::generate();
    let version = PrefixedUlid::generate("acv")?;
    db.execute(
        "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
         VALUES(?1,?2,1,?3,'MGMT',?4,'RUB','2026-01-01')",
        [org, account.as_str(), code, kind],
    )?;
    db.execute(
        "INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
         VALUES(?1,?2,1,?3,?4,'balance',?5,TRUE,'{}','/','2026-01-01',1)",
        [org, version.as_str(), account.as_str(), code, kind],
    )?;
    Ok(version.to_string())
}

fn post_mgmt_line(
    db: &Connection,
    org: &str,
    date: &str,
    dr_ver: &str,
    cr_ver: &str,
    amount: i64,
    article: &str,
    side: &str,
    dir_id: &str,
    desc: &str,
) -> Result<(), Error> {
    let entry_id = JournalEntryId::generate();
    let group_id = JournalEntryId::generate();
    let bdate = BusinessDate::parse(date)?;
    let period = &date[..7];
    let cur = CurrencyCode::RUB;
    let money = Money::new(amount, cur)?;
    let zero = Money::new(0, cur)?;
    let art_ulid = PrefixedUlid::parse(article)?;
    let dir_ulid = PrefixedUlid::parse(dir_id)?;
    let bridge = ReconBridgeCode::ScopeMgmtOnly;
    let book = bridge.books()[0];

    let make_slots = |line_side: &str| {
        if line_side == side {
            HotDimensionSlots {
                article_id: Some(art_ulid.clone()),
                direction_id: Some(dir_ulid.clone()),
                ..Default::default()
            }
        } else {
            Default::default()
        }
    };
    let lines = vec![
        JournalLine {
            leg: LegInput {
                account_version_id: PrefixedUlid::parse(dr_ver)?,
                side: LegSide::Debit,
                amount: money,
                base_amount: money,
                hot_slots: make_slots("debit"),
                extra_dims: Default::default(),
            },
            nu_amount: zero,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: None,
            tax_diff_code: None,
            tax_calculation_id: None,
        },
        JournalLine {
            leg: LegInput {
                account_version_id: PrefixedUlid::parse(cr_ver)?,
                side: LegSide::Credit,
                amount: money,
                base_amount: money,
                hot_slots: make_slots("credit"),
                extra_dims: Default::default(),
            },
            nu_amount: zero,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: None,
            tax_diff_code: None,
            tax_calculation_id: None,
        },
    ];
    let slices: Vec<String> = lines
        .iter()
        .map(analytic_slice)
        .collect::<Result<Vec<_>, _>>()?;
    let line_ids = [
        PrefixedUlid::generate("jln")?,
        PrefixedUlid::generate("jln")?,
    ];
    let pair_id = PrefixedUlid::generate("jcp")?;
    let posting = PostingGroup {
        document_id: None,
        economic_date: bdate,
        doc_signed_on: bdate,
        edo_received_on: None,
        occurred_on: bdate,
        tax_period_nu: None,
        vat_period: None,
        vat_sheet_kind: None,
        functional_currency: cur,
        recon_bridge_code: bridge,
        entries: vec![JournalEntry {
            book_code: book,
            occurred_on: None,
            lines: lines.clone(),
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: money,
                nu_amount: zero,
            }],
        }],
    };
    let snapshot = SealedGroup {
        id: group_id.clone(),
        reason: None,
        identities: vec![EntryIdentity {
            id: entry_id.clone(),
            line_ids: line_ids.to_vec(),
            pair_ids: vec![pair_id.clone()],
            analytic_slices: slices.clone(),
            reversal: None,
            entry_kind: None,
            line_reversals: Vec::new(),
            close_run_id: None,
        }],
        force_sensitive: false,
        posting: posting.clone(),
    };
    let ts = 1_700_000_000_000_i64;
    let digest = jcs_sha256_hex(&posting)?;
    let emissions = canonicalize_jcs_string(bridge.books())?;
    let payload = canonicalize_jcs_string(&snapshot)?;

    db.execute(
        "INSERT INTO fin_journal_sequence(org_id,committed_seq) VALUES(?1,1)
         ON CONFLICT(org_id) DO UPDATE SET committed_seq=fin_journal_sequence.committed_seq+1",
        [org],
    )?;
    let seq: i64 = db.query_row(
        "SELECT committed_seq FROM fin_journal_sequence WHERE org_id=?1",
        [org],
        |r| r.get(0),
    )?;
    db.execute(
        "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,0)",
        aifina_store_sqlite::rusqlite::params![
            group_id.as_str(),
            org,
            ts,
            entry_id.as_str(),
            seq,
            date,
            payload,
            bridge.as_str()
        ],
    )?;
    db.execute(
        "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,posting_group_id,recon_bridge_code,economic_date,doc_signed_on,sequence,group_count,request_hash,exact_emissions,idempotency_key,is_sensitive_entry)
         VALUES(?1,?2,?3,?1,NULL,?4,?5,?6,?3,?7,'regular',FALSE,'operator','RUB',?8,?9,?5,?5,?10,1,?11,?12,?8,0)",
        aifina_store_sqlite::rusqlite::params![
            entry_id.as_str(),
            org,
            ts,
            book.as_str(),
            date,
            period,
            desc,
            group_id.as_str(),
            bridge.as_str(),
            seq,
            digest,
            emissions
        ],
    )?;
    for (idx, line) in lines.iter().enumerate() {
        let side_s = if idx == 0 { "debit" } else { "credit" };
        let art_opt = line.leg.hot_slots.article_id.as_ref().map(|v| v.as_str());
        let dir_opt = line.leg.hot_slots.direction_id.as_ref().map(|v| v.as_str());
        db.execute(
            "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,nu_amount_minor,recon_bridge_code,is_red_storno,is_sensitive_entry,analytic_slice_blake3,article_id,direction_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'RUB',?9,0,0,?10,FALSE,0,?11,?12,?13)",
            aifina_store_sqlite::rusqlite::params![
                line_ids[idx].as_str(),
                org,
                ts,
                entry_id.as_str(),
                book.as_str(),
                (idx + 1) as i64,
                side_s,
                line.leg.account_version_id.as_str(),
                amount,
                bridge.as_str(),
                slices[idx],
                art_opt,
                dir_opt
            ],
        )?;
    }
    db.execute(
        "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry)
         VALUES(?1,?2,?3,?4,1,2,?5,?6,?7,0,0)",
        aifina_store_sqlite::rusqlite::params![
            pair_id.as_str(),
            org,
            entry_id.as_str(),
            book.as_str(),
            dr_ver,
            cr_ver,
            amount
        ],
    )?;
    db.execute(
        "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,?3,'operator')",
        aifina_store_sqlite::rusqlite::params![org, entry_id.as_str(), ts],
    )?;
    Ok(())
}

async fn grant_role(f: &BankFixture, role: PersonaId, visible_dirs: &str) -> Result<(), Error> {
    let tx = f.host.begin_immediate_write().await?;
    let tenant_raw: String = tx.conn()?.query_row(
        "SELECT tenant_account_id FROM core_organization WHERE id=?1",
        [f.org.as_str()],
        |r| r.get(0),
    )?;
    tx.commit()?;
    let actor = ActorId::generate();
    let session = BearerSession {
        org_id: f.org.clone(),
        tenant_id: TenantId::parse(&tenant_raw)?,
        actor_id: actor.clone(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: role.as_str().into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: visible_dirs.into(),
        read_sensitive: true,
    };
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: format!("role_{}", actor.as_str()),
            org_id: f.org.clone(),
            user_id: actor.to_string(),
            role_id: role.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "fixture".into(),
            grant_reason: "owner insights smoke".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    f.state.register_bearer_session("operator", session);
    Ok(())
}

#[tokio::test]
async fn tax_deadline_http_verifies_confirmed_shortfall_and_unconfirmed_calendar()
-> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let org = f.org.as_str();

    // 1. Role lacking tax.register.read -> 403.
    grant_role(&f, PersonaId::OrgAdmin, "*").await?;
    let (status, _) = call(&f.app, "/api/v1/tax/deadline", None, "").await?;
    assert_eq!(status, 403);

    // 2. Owner on empty DB -> honest calendar_unconfirmed with [5, 25, 28], no coverage promise.
    grant_role(&f, PersonaId::Owner, "*").await?;
    let (status, raw) = call(&f.app, "/api/v1/tax/deadline", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let empty: Value = serde_json::from_slice(&raw)?;
    assert_eq!(empty["data"]["calendarConfirmed"], json!(false));
    assert_eq!(empty["data"]["dueDay"], Value::Null);
    assert_eq!(empty["data"]["scheduledDays"], json!([5, 25, 28]));
    assert_eq!(
        empty["data"]["coverage"]["status"],
        json!("calendar_unconfirmed")
    );
    assert_eq!(empty["data"]["coverage"]["promiseAllowed"], json!(false));

    // 3. Tax obligation present (180000 RUB) WITHOUT production calendar row -> still unconfirmed.
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let jur = PrefixedUlid::generate("jur")?;
    let tax_id = PrefixedUlid::generate("tax")?;
    let other_org = OrgId::generate();
    db.execute(
        "INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n)
         VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/RU','{}')",
        [jur.as_str()],
    )?;
    db.execute(
        "UPDATE core_organization SET country_jurisdiction_id='RU' WHERE id=?1",
        [org],
    )?;
    db.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'Other','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [other_org.as_str()],
    )?;
    db.execute(
        "INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
         VALUES(?1,?2,1,'VAT','2026-Q4','2026-12-26',18000000,'ACCRUED',?3)",
        [
            org,
            tax_id.as_str(),
            PrefixedUlid::generate("tax")?.as_str(),
        ],
    )?;
    // Foreign org obligation with earlier date must never leak.
    db.execute(
        "INSERT INTO tax_obligation(org_id,id,created_at,tax_code,period_key,due_on,amount_minor,status,deadline_rule_version_id)
         VALUES(?1,?2,1,'SECRET','2026-Q4','2026-12-01',99900,'ACCRUED',?3)",
        [
            other_org.as_str(),
            PrefixedUlid::generate("tax")?.as_str(),
            PrefixedUlid::generate("tax")?.as_str(),
        ],
    )?;
    db.execute(
        "INSERT INTO trs_cash_forecast_snap(org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
         VALUES(?1,?2,'2026-12-21',30,'RUB',24000000,17000000,0,0,0,'[]','','{}','{}')",
        [org, PaymentId::generate().as_str()],
    )?;
    tx.commit()?;

    let (status, raw) = call(&f.app, "/api/v1/tax/deadline", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let unconf: Value = serde_json::from_slice(&raw)?;
    assert_eq!(unconf["data"]["calendarConfirmed"], json!(false));
    assert_eq!(unconf["data"]["dueDay"], Value::Null);
    assert_eq!(unconf["data"]["scheduledDays"], json!([5, 25, 28]));
    assert_eq!(unconf["data"]["coverage"]["promiseAllowed"], json!(false));
    assert_eq!(unconf["data"]["obligation"]["minor"], json!("18000000"));
    assert_eq!(unconf["data"]["reserve"]["minor"], json!("17000000"));
    assert!(!String::from_utf8_lossy(&raw).contains("SECRET"));

    // 4. Confirm 2026-12-26 in ref_production_calendar -> shortfall of 10000 RUB (1000000 kop).
    let tx = f.host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id)
         VALUES(?1,?2,1,'2026-01-01',1,'2026-12-26','WORKING',2026,?3)",
        [
            PrefixedUlid::generate("cal")?.as_str(),
            jur.as_str(),
            PrefixedUlid::generate("src")?.as_str(),
        ],
    )?;
    tx.commit()?;

    let (status, raw) = call(&f.app, "/api/v1/tax/deadline", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let shortfall: Value = serde_json::from_slice(&raw)?;
    assert_eq!(shortfall["data"]["calendarConfirmed"], json!(true));
    assert_eq!(shortfall["data"]["dueDay"], json!("2026-12-26"));
    assert_eq!(shortfall["data"]["coverage"]["status"], json!("shortfall"));
    assert_eq!(
        shortfall["data"]["coverage"]["difference"]["minor"],
        json!("1000000")
    );
    assert_eq!(
        shortfall["data"]["coverage"]["promiseAllowed"],
        json!(false)
    );
    assert_eq!(shortfall["data"]["taxIncludedInForecast"], json!(true));
    assert_eq!(shortfall["data"]["deductedOnce"], json!(true));

    // 5. Reserve 180000 RUB in a newer immutable snapshot -> covered.
    let tx = f.host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "INSERT INTO trs_cash_forecast_snap(org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs)
         VALUES(?1,?2,'2026-12-22',30,'RUB',24000000,18000000,0,0,0,'[]','','{}','{}')",
        [org, PaymentId::generate().as_str()],
    )?;
    tx.commit()?;

    let (status, raw) = call(&f.app, "/api/v1/tax/deadline", None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let covered: Value = serde_json::from_slice(&raw)?;
    assert_eq!(covered["data"]["coverage"]["status"], json!("covered"));
    assert_eq!(covered["data"]["coverage"]["promiseAllowed"], json!(true));
    assert_eq!(
        covered["data"]["coverage"]["difference"]["minor"],
        json!("0")
    );
    Ok(())
}

#[tokio::test]
async fn logistics_variance_http_filters_directions_server_side_without_leakage()
-> Result<(), Error> {
    let f = setup_schema(true, true).await?;
    let org = f.org.as_str();
    let dir_a = "dir_01J0000000000000000000000A";
    let dir_b = "dir_01J0000000000000000000000B";
    let art_log = "art_01J00000000000000000000001";
    let art_rev = "art_01J00000000000000000000002";

    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    ensure_dir(db, org, dir_a)?;
    ensure_dir(db, org, dir_b)?;
    ensure_article(db, org, art_log, "logistics")?;
    ensure_article(db, org, art_rev, "revenue")?;
    let exp_ver = ensure_mgmt_account(db, org, "90.07", "active")?;
    let cash_ver = ensure_mgmt_account(db, org, "51.M", "active")?;
    let rev_ver = ensure_mgmt_account(db, org, "90.01", "passive")?;
    // Direction A: w49 expense 20000, revenue 200000; w50 expense 30000, revenue 300000.
    // Week w51 has expense 30000 and NO revenue (verifies unknown share without mutating WORM rows).
    post_mgmt_line(
        db,
        org,
        "2026-12-08",
        &exp_ver,
        &cash_ver,
        2_000_000,
        art_log,
        "debit",
        dir_a,
        "DirA-Log-W49",
    )?;
    post_mgmt_line(
        db,
        org,
        "2026-12-08",
        &cash_ver,
        &rev_ver,
        20_000_000,
        art_rev,
        "credit",
        dir_a,
        "DirA-Rev-W49",
    )?;
    post_mgmt_line(
        db,
        org,
        "2026-12-15",
        &exp_ver,
        &cash_ver,
        3_000_000,
        art_log,
        "debit",
        dir_a,
        "DirA-Log-W50",
    )?;
    post_mgmt_line(
        db,
        org,
        "2026-12-15",
        &cash_ver,
        &rev_ver,
        30_000_000,
        art_rev,
        "credit",
        dir_a,
        "DirA-Rev-W50",
    )?;
    post_mgmt_line(
        db,
        org,
        "2026-12-22",
        &exp_ver,
        &cash_ver,
        3_000_000,
        art_log,
        "debit",
        dir_a,
        "DirA-Log-W51",
    )?;
    // Direction B (secret neighbor): w50 expense 7000.
    post_mgmt_line(
        db,
        org,
        "2026-12-16",
        &exp_ver,
        &cash_ver,
        700_000,
        art_log,
        "debit",
        dir_b,
        "SECRET-DIRB-LOG",
    )?;
    tx.commit()?;

    let req_body = json!({
        "id": "z188-server",
        "basisRef": "ledger.pnl.logistics",
        "categoryKey": art_log,
        "revenueCategoryKey": art_rev,
        "currency": "RUB",
        "baseStart": "2026-12-07",
        "baseEnd": "2026-12-13",
        "currentStart": "2026-12-14",
        "currentEnd": "2026-12-20"
    });

    // 1. Missing report.mgmt.read -> 403.
    grant_role(&f, PersonaId::OrgAdmin, "*").await?;
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/analytics/logistics-variance",
        Some(&req_body),
        "",
        "z188-logistics-step-01",
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 2. Empty direction scope -> 403.
    grant_role(&f, PersonaId::Owner, "").await?;
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/analytics/logistics-variance",
        Some(&req_body),
        "",
        "z188-logistics-step-02",
    )
    .await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&raw));

    // 3. Scoped to dir_a only: sees 20000 -> 30000 (delta 10000, share 10% twice), ZERO trace of dir_b!
    grant_role(&f, PersonaId::Owner, dir_a).await?;
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/analytics/logistics-variance",
        Some(&req_body),
        "",
        "z188-logistics-step-03",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let wire = String::from_utf8_lossy(&raw);
    assert!(!wire.contains("SECRET-DIRB-LOG"));
    assert!(!wire.contains(dir_b));
    assert!(!wire.contains("3700000"));
    assert!(!wire.contains("700000"));
    let scoped: Value = serde_json::from_slice(&raw)?;
    assert_eq!(scoped["comparison"]["comparable"], json!("true"));
    assert_eq!(scoped["basePeriod"]["expense"]["minor"], json!("2000000"));
    assert_eq!(
        scoped["currentPeriod"]["expense"]["minor"],
        json!("3000000")
    );
    assert_eq!(
        scoped["comparison"]["expense_delta"]["minor"],
        json!("1000000")
    );
    assert_eq!(scoped["comparison"]["base_share"]["display"], json!("10%"));
    assert_eq!(
        scoped["comparison"]["current_share"]["display"],
        json!("10%")
    );
    assert_eq!(scoped["comparison"]["exact_share_equal"], json!(true));

    // 4. Full scope ("*") sees both A and B (30000 + 7000 = 37000 in w50).
    grant_role(&f, PersonaId::Owner, "*").await?;
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/analytics/logistics-variance",
        Some(&req_body),
        "",
        "z188-logistics-step-04",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let full: Value = serde_json::from_slice(&raw)?;
    assert_eq!(full["currentPeriod"]["expense"]["minor"], json!("3700000"));

    // 5. Missing revenue in week w51 yields unknown share ("неизвестна").
    grant_role(&f, PersonaId::Owner, dir_a).await?;
    let no_rev_body = json!({
        "id": "z188-no-rev",
        "basisRef": "ledger.pnl.logistics",
        "categoryKey": art_log,
        "revenueCategoryKey": art_rev,
        "currency": "RUB",
        "baseStart": "2026-12-07",
        "baseEnd": "2026-12-13",
        "currentStart": "2026-12-21",
        "currentEnd": "2026-12-27"
    });
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/analytics/logistics-variance",
        Some(&no_rev_body),
        "",
        "z188-logistics-step-05",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let no_rev: Value = serde_json::from_slice(&raw)?;
    assert_eq!(no_rev["comparison"]["current_share"]["known"], json!(false));
    assert_eq!(
        no_rev["comparison"]["current_share"]["display"],
        json!("неизвестна")
    );

    Ok(())
}
