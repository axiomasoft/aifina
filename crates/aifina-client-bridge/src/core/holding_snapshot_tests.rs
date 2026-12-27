//! B52b: Real SQLite3MC tests for local `holding.consolidated` reader (restart, Z141..Z143, Z155).

use std::sync::Arc;
use std::time::Instant;

use aifina_analytics::consolidation_snapshot::{ExcludedEntity, ExclusionReason};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId,
};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        holding::{IcmrPairRow, PerimeterRow, insert_icmr_pair, upsert_perimeter},
    },
    rusqlite::params,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use zeroize::Zeroizing;

use super::{SUPPORTED_SERVER_ENTRY, VIEW_KEY, read_holding_consolidated};

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DEK: [u8; 32] = [0x42; 32];

fn id(prefix: &str, n: u64) -> Check<PrefixedUlid> {
    Ok(PrefixedUlid::from_parts(prefix, 26, 0, n)?)
}

fn org(n: u64) -> OrgId {
    OrgId::from_parts(26, 0, n)
}

fn ctx_for(org_id: &OrgId, role: &str, epoch: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(26, 0, 1),
        org_id: org_id.clone(),
        actor_id: ActorId::from_parts(26, 0, 77),
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(26, 0, 88),
        active_role_id: role.to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: dirs.to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_host(db_path: &std::path::Path, bootstrap: &OrgId) -> Check<Arc<SqliteLifecycleHost>> {
    let dek = Zeroizing::new(DEK);
    let host = SqliteLifecycleHost::open(
        db_path,
        &dek,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?
    .with_bootstrap_org(bootstrap.clone());
    Ok(Arc::new(host))
}

async fn apply_schema_and_seed(
    host: &SqliteLifecycleHost,
) -> Check<(OrgId, OrgId, OrgId, OrgId, PrefixedUlid, PrefixedUlid)> {
    let (v, a, b, c) = (org(1), org(2), org(3), org(4));
    let (v_c, a_c, b_c, c_c) = (v.clone(), a.clone(), b.clone(), c.clone());
    let tx_guard = host.begin_immediate_write().await?;
    let (subtotal_entry, line_101) = {
        let tx = tx_guard.conn()?;
        apply_data_plane_migrations(tx)?;
        let ten = id("ten", 1)?;
        let jur = id("tax", 1)?;
        let pkg = id("reg", 1)?;
        let fu_a = id("tax", 10)?;
        let fu_b = id("tax", 11)?;
        let sha = "0".repeat(64);
        tx.execute(
            "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'XX','COUNTRY','J1','RUB','2026-01-01')",
            [jur.as_str()],
        )?;
        tx.execute(
            "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,1,'1.0','stable','tax',1,'{}',?2,'tax')",
            params![pkg.as_str(), &sha],
        )?;
        let ten_other = id("ten", 2)?;
        for (o, ten_row, kind, name, fu_opt) in [
            (&v_c, &ten, "VIRTUAL_ELIMINATION", "Group V", None),
            (&a_c, &ten, "LEGAL_ENTITY", "Company A", Some((&fu_a, 1u64))),
            (&b_c, &ten, "LEGAL_ENTITY", "Company B", Some((&fu_b, 2u64))),
            (&c_c, &ten_other, "LEGAL_ENTITY", "Excluded C", None),
        ] {
            tx.execute(
                "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,?3,'jur_01','RUB',?4,1,'ACTIVE','{}')",
                params![o.as_str(), ten_row.as_str(), name, kind],
            )?;
            if let Some((fu_id, idx)) = fu_opt {
                let inst = id("tax", 200 + idx)?;
                let reg = id("tax", 300 + idx)?;
                tx.execute(
                    "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs) VALUES(?1,?2,?3,'PACK',?4,'1.0.0',?5,'sig','ACTIVE',1,?6,'{}','{}',X'00','{}')",
                    params![inst.as_str(), ten.as_str(), o.as_str(), jur.as_str(), &sha, pkg.as_str()],
                )?;
                tx.execute(
                    "INSERT INTO tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES(?1,1,'STD','{}','[]','[]',?2,?3,?4,'Std','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{}')",
                    params![reg.as_str(), o.as_str(), inst.as_str(), jur.as_str()],
                )?;
                tx.execute(
                    "INSERT INTO tax_filing_unit(id,tenant_id,org_id,parent_filing_unit_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES(?1,?2,?3,NULL,?4,?5,'RUB',2,'2026-01-01',1,'prof_default')",
                    params![fu_id.as_str(), ten.as_str(), o.as_str(), jur.as_str(), reg.as_str()],
                )?;
            }
        }

        let seed_acc = |o: &OrgId, n: u64, code: &str, ccy: &str| -> Check<PrefixedUlid> {
            let (acc, ver) = (id("acc", n)?, id("acc", 1_000 + n)?);
            tx.execute(
                "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on,book_scope) VALUES(?1,?2,1,?3,'active_passive',?4,'2026-01-01','SHARED')",
                params![acc.as_str(), o.as_str(), code, ccy],
            )?;
            tx.execute(
                "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) VALUES(?1,?2,1,?3,?4,'balance','active_passive',1,'{}','/','2026-01-01',1,0)",
                params![ver.as_str(), o.as_str(), acc.as_str(), code],
            )?;
            Ok(ver)
        };
        let (a_rev, a_off) = (
            seed_acc(&a_c, 1, "90.01", "RUB")?,
            seed_acc(&a_c, 2, "62.01", "RUB")?,
        );
        let (b_rev, b_off) = (
            seed_acc(&b_c, 3, "90.01", "RUB")?,
            seed_acc(&b_c, 4, "62.01", "RUB")?,
        );
        let (a_usd, a_usd_off) = (
            seed_acc(&a_c, 5, "90.02", "USD")?,
            seed_acc(&a_c, 6, "62.02", "USD")?,
        );
        let (v_el, v_off) = (
            seed_acc(&v_c, 7, "90.01", "RUB")?,
            seed_acc(&v_c, 8, "62.01", "RUB")?,
        );

        let eff = BusinessDate::new(2026, 1, 1)?;
        for (n, mem, par, el) in [
            (1u64, &v_c, None, true),
            (2, &a_c, None, false),
            (3, &b_c, Some(fu_a.clone()), false),
        ] {
            upsert_perimeter(
                tx,
                &PerimeterRow {
                    ids: (id("grp", n)?, v_c.clone(), mem.clone(), fu_a.clone()),
                    parent_filing_unit_id: par,
                    meta: (CurrencyCode::RUB, el, eff),
                },
            )?;
        }

        let mut seq_map: std::collections::BTreeMap<(String, String), i64> =
            std::collections::BTreeMap::new();
        let mut seed_line = |o: &OrgId,
                             eid: &PrefixedUlid,
                             lid: &PrefixedUlid,
                             off_lid: &PrefixedUlid,
                             book: &str,
                             av: &PrefixedUlid,
                             ov: &PrefixedUlid,
                             side: &str,
                             amt: i64,
                             ccy: &str|
         -> Check {
            let other = if side == "debit" { "credit" } else { "debit" };
            let seq = seq_map
                .entry((o.as_str().to_owned(), book.to_owned()))
                .and_modify(|s| *s += 1)
                .or_insert(1);
            let (bridge_code, exact_emissions) = if book == "MGMT_ELIM" {
                ("INTERCOMPANY_ELIMINATION", r#"["MGMT_ELIM"]"#)
            } else {
                ("SCOPE_MGMT_ONLY", r#"["MGMT"]"#)
            };
            let pg_id = PrefixedUlid::generate("jrn")?;
            let pair_ulid = PrefixedUlid::generate("jrn")?;
            let (d_no, c_no, d_ver, c_ver) = if side == "debit" {
                (1i64, 2i64, av.as_str(), ov.as_str())
            } else {
                (2i64, 1i64, ov.as_str(), av.as_str())
            };
            let zero_slice = "0".repeat(64);
            let amt_s = amt.to_string();
            let snapshot = json!({
                "id": pg_id.as_str(),
                "identities": [{
                    "id": eid.as_str(),
                    "lineIds": [lid.as_str(), off_lid.as_str()],
                    "pairIds": [pair_ulid.as_str()],
                    "analyticSlices": [&zero_slice, &zero_slice],
                    "reversal": null
                }],
                "posting": {
                    "documentId": null,
                    "functionalCurrency": ccy,
                    "reconBridgeCode": bridge_code,
                    "economicDate": "2026-03-10",
                    "docSignedOn": "2026-03-10",
                    "edoReceivedOn": null,
                    "taxPeriodNu": null,
                    "vatPeriod": null,
                    "vatSheetKind": null,
                    "entries": [{
                        "bookCode": book,
                        "occurredOn": "2026-03-10",
                        "lines": [
                            {
                                "leg": {
                                    "accountVersionId": av.as_str(),
                                    "side": side,
                                    "amount": {"currency": ccy, "minor": &amt_s},
                                    "baseAmount": {"currency": ccy, "minor": &amt_s},
                                    "hotSlots": {}
                                },
                                "nuAmount": {"currency": ccy, "minor": "0"},
                                "qtyMicro": "0"
                            },
                            {
                                "leg": {
                                    "accountVersionId": ov.as_str(),
                                    "side": other,
                                    "amount": {"currency": ccy, "minor": &amt_s},
                                    "baseAmount": {"currency": ccy, "minor": &amt_s},
                                    "hotSlots": {}
                                },
                                "nuAmount": {"currency": ccy, "minor": "0"},
                                "qtyMicro": "0"
                            }
                        ],
                        "pairs": [{
                            "debitLineNo": d_no,
                            "creditLineNo": c_no,
                            "baseAmount": {"currency": ccy, "minor": &amt_s},
                            "nuAmount": {"currency": ccy, "minor": "0"}
                        }]
                    }]
                }
            })
            .to_string();
            tx.execute(
                "INSERT INTO fin_posting_group(id,org_id,created_at,entry_id,sequence,effective_date,payload,recon_bridge_code,is_sensitive_entry) VALUES(?1,?2,1,?3,?4,'2026-03-10',?5,?6,0)",
                params![pg_id.as_str(), o.as_str(), eid.as_str(), *seq, snapshot, bridge_code],
            )?;
            tx.execute(
                "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,posting_group_id,book_code,sequence,occurred_on,economic_date,doc_signed_on,posting_period,posted_at,description,entry_kind,is_red_storno,is_sensitive_entry,posted_by,functional_currency,recon_bridge_code,request_hash,group_count,exact_emissions) VALUES(?1,?2,1,?1,?3,?4,?5,'2026-03-10','2026-03-10','2026-03-10','2026-03',1,'seed','regular',0,0,'usr_01',?6,?7,?8,1,?9)",
                params![eid.as_str(), o.as_str(), pg_id.as_str(), book, *seq, ccy, bridge_code, &zero_slice, exact_emissions],
            )?;
            tx.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3) VALUES(?1,?2,1,?3,?4,1,?5,?6,?7,?8,?7,0,0,0,0,?9,?10)",
                params![lid.as_str(), o.as_str(), eid.as_str(), book, side, av.as_str(), amt, ccy, bridge_code, &zero_slice],
            )?;
            tx.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code,analytic_slice_blake3) VALUES(?1,?2,1,?3,?4,2,?5,?6,?7,?8,?7,0,0,0,0,?9,?10)",
                params![off_lid.as_str(), o.as_str(), eid.as_str(), book, other, ov.as_str(), amt, ccy, bridge_code, &zero_slice],
            )?;
            tx.execute(
                "INSERT INTO fin_journal_corr_pair(id,org_id,entry_id,book_code,debit_line_no,credit_line_no,debit_account_ver_id,credit_account_ver_id,base_amount_minor,nu_amount_minor,is_sensitive_entry) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,0,0)",
                params![pair_ulid.as_str(), o.as_str(), eid.as_str(), book, d_no, c_no, d_ver, c_ver, amt],
            )?;
            tx.execute(
                "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')",
                params![o.as_str(), eid.as_str()],
            )?;
            Ok(())
        };

        for i in 1..=100u64 {
            let (o, av, ov) = if i <= 50 {
                (&a_c, &a_rev, &a_off)
            } else {
                (&b_c, &b_rev, &b_off)
            };
            seed_line(
                o,
                &id("jrn", i)?,
                &id("jrn", 10_000 + i)?,
                &id("jrn", 20_000 + i)?,
                "MGMT",
                av,
                ov,
                "debit",
                1_000,
                "RUB",
            )?;
        }
        let line_101 = id("jrn", 10_101)?;
        seed_line(
            &b_c,
            &id("jrn", 101)?,
            &line_101,
            &id("jrn", 20_101)?,
            "MGMT",
            &b_rev,
            &b_off,
            "debit",
            5_000,
            "RUB",
        )?;
        let subtotal_entry = id("jrn", 102)?;
        seed_line(
            &a_c,
            &subtotal_entry,
            &id("jrn", 10_102)?,
            &id("jrn", 20_102)?,
            "MGMT",
            &a_rev,
            &a_off,
            "debit",
            100_000,
            "RUB",
        )?;
        let pair_id = id("grp", 50)?;
        let elim_entry = id("jrn", 200)?;
        seed_line(
            &v_c,
            &elim_entry,
            &id("jrn", 10_200)?,
            &id("jrn", 20_200)?,
            "MGMT_ELIM",
            &v_el,
            &v_off,
            "credit",
            3_000,
            "RUB",
        )?;
        insert_icmr_pair(
            tx,
            &IcmrPairRow {
                ids: (pair_id.clone(), v_c.clone(), id("icm", 1)?, None),
                keys: (
                    "2026-03".into(),
                    "TURNOVER_AND_TAX".into(),
                    "MATCHED_EXACT".into(),
                ),
                orgs: ((a_c.clone(), b_c.clone()), (fu_a.clone(), fu_b)),
                currency: CurrencyCode::RUB,
                amounts: [3_000, 0, 3_000, 0, 0, 0, 0],
            },
        )?;
        tx.execute(
            "INSERT INTO grp_vgo_elimination(id,org_id,snapshot_id,prior_snapshot_reversal_id,ic_pair_id,posting_period,vgo_class,book_code,eliminated_entry_id,payload_sha256_hex,auto_reverse_on,created_at_ms) VALUES(?1,?2,?3,NULL,?4,'2026-03','TURNOVER_AND_TAX','MGMT_ELIM',?5,?6,NULL,100)",
            params![id("grp", 60)?.as_str(), v_c.as_str(), id("grp", 61)?.as_str(), pair_id.as_str(), elim_entry.as_str(), "0".repeat(64)],
        )?;
        seed_line(
            &a_c,
            &id("jrn", 103)?,
            &id("jrn", 10_103)?,
            &id("jrn", 20_103)?,
            "MGMT",
            &a_usd,
            &a_usd_off,
            "debit",
            700,
            "USD",
        )?;
        (subtotal_entry, line_101)
    };
    tx_guard.commit()?;
    Ok((v, a, b, c, subtotal_entry, line_101))
}

#[tokio::test]
async fn b52b_local_holding_restart_revocation_compat_and_standalone_refusal() -> Check {
    let dir = TempDir::new()?;
    let db_path = dir.path().join("holding.sqlite");
    let host = open_host(&db_path, &org(1))?;
    let (v, a, b, c, subtotal_entry, line_101) = apply_schema_and_seed(&host).await?;
    let cfo_p7 = ctx_for(&v, "cfo", 7, "*");

    // 1. Cross-org read on V-bootstrapped host is denied with 403; standalone org C without
    // perimeter on its own bootstrapped host must refuse with 501 (never empty 200 report).
    let cross_org_err = read_holding_consolidated(
        &host,
        &ctx_for(&c, "standalone_owner", 1, "*"),
        &json!({"postingPeriod": "2026-03", "virtualOrgId": c.as_str(), "clientVersion": "1.0"})
            .to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 403 cross-org denial")?;
    assert_eq!(cross_org_err.status, 403);
    drop(host);

    let host_c = open_host(&db_path, &c)?;
    let mut ctx_c = ctx_for(&c, "standalone_owner", 1, "*");
    ctx_c.tenant_id = TenantId::from_parts(26, 0, 2);
    let no_perim_err = read_holding_consolidated(
        &host_c,
        &ctx_c,
        &json!({"postingPeriod": "2026-03", "virtualOrgId": c.as_str(), "clientVersion": "1.0"})
            .to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected perimeter_unavailable error")?;
    drop(host_c);
    let host = open_host(&db_path, &v)?;
    assert_eq!(no_perim_err.status, 501);
    assert_eq!(no_perim_err.code, "aifina.holding.perimeter_unavailable");
    assert!(
        no_perim_err
            .hint
            .as_deref()
            .is_some_and(|h| h.contains(SUPPORTED_SERVER_ENTRY))
    );

    // 2. Unauthorized role is rejected with 403 before opening.
    let denied_role = read_holding_consolidated(
        &host,
        &ctx_for(&v, "assistant", 7, "*"),
        &json!({"postingPeriod": "2026-03", "virtualOrgId": v.as_str(), "clientVersion": "1.0"})
            .to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 403 for assistant")?;
    assert_eq!(
        (denied_role.status, denied_role.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );

    // 3. Z141 + Z142: read page 1, restart host completely, continue with HMAC cursor to line 101.
    let base_filters = |page_size: u32, cursor: Option<String>| {
        json!({
            "postingPeriod": "2026-03",
            "virtualOrgId": v.as_str(),
            "snapshotId": "snap_b52b_z141",
            "attemptKey": "local_z141_attempt",
            "lastConfirmedVersion": "v1",
            "clientVersion": "1.0",
            "subtotalEntryIds": [subtotal_entry.as_str()],
            "accountCodes": ["90.01", "90.02"],
            "excludedEntities": [ExcludedEntity { org_id: c.clone(), reason: ExclusionReason::OutsideConsolidationPerimeter, basis: "board_policy".into() }],
            "pageSize": page_size,
            "cursor": cursor
        })
        .to_string()
    };
    let page1_raw =
        read_holding_consolidated(&host, &cfo_p7, &base_filters(100, None), &DEK).await?;
    let page1: Value = serde_json::from_str(&page1_raw)?;
    assert_eq!(page1["scope"]["complete"], json!(true), "page1={page1:#}");
    assert_eq!(page1["ignoredSubtotalCount"], json!(1));
    assert_eq!(
        page1["currencies"]["RUB"]["preElimTotal"],
        json!({"minor": "105000", "currency": "RUB"})
    );
    assert_eq!(
        page1["currencies"]["RUB"]["elimTotal"],
        json!({"minor": "-3000", "currency": "RUB"})
    );
    assert_eq!(
        page1["currencies"]["RUB"]["consolidatedTotal"],
        json!({"minor": "102000", "currency": "RUB"})
    );
    assert_eq!(
        page1["currencies"]["USD"]["consolidatedTotal"],
        json!({"minor": "700", "currency": "USD"})
    );
    let cursor = page1["scope"]["cursor"]
        .as_str()
        .ok_or("missing cursor on page 1")?
        .to_owned();
    let digest_p1 = page1["reconciliationDigest"].clone();

    // Real bridge restart between pages!
    drop(host);
    let restarted = open_host(&db_path, &v)?;
    let started = Instant::now();
    let page2_raw = read_holding_consolidated(
        &restarted,
        &cfo_p7,
        &base_filters(100, Some(cursor.clone())),
        &DEK,
    )
    .await?;
    let recovery_secs = started.elapsed().as_secs_f64();
    eprintln!("B52B_RESTART_RECOVERY_SECS={recovery_secs:.6}");
    let page2: Value = serde_json::from_str(&page2_raw)?;
    assert_eq!(page2["reconciliationDigest"], digest_p1);
    assert_eq!(
        page2["currencies"]["RUB"]["consolidatedTotal"],
        json!({"minor": "102000", "currency": "RUB"})
    );
    assert_eq!(
        page2["currencies"]["USD"]["consolidatedTotal"],
        json!({"minor": "700", "currency": "USD"})
    );

    // Page size 50 yields identical grand totals and digest.
    let ps50: Value = serde_json::from_str(
        &read_holding_consolidated(&restarted, &cfo_p7, &base_filters(50, None), &DEK).await?,
    )?;
    assert_eq!(ps50["reconciliationDigest"], digest_p1);

    // 4. Z142 negative cases: unknown currency, incomplete read, multi-currency opt-out.
    let unknown_ccy: Value = serde_json::from_str(
        &read_holding_consolidated(
            &restarted,
            &cfo_p7,
            &json!({
                "postingPeriod": "2026-03",
                "virtualOrgId": v.as_str(),
                "clientVersion": "1.0",
                "subtotalEntryIds": [subtotal_entry.as_str()],
                "unknownCurrencyLineIds": [line_101.as_str()]
            })
            .to_string(),
            &DEK,
        )
        .await?,
    )?;
    assert_eq!(unknown_ccy["scope"]["complete"], json!(false));
    assert_eq!(unknown_ccy["scope"]["reason"], json!("unknown_currency"));
    assert_eq!(
        unknown_ccy["currencies"]["RUB"]["consolidatedTotal"],
        Value::Null
    );

    let incomplete: Value = serde_json::from_str(
        &read_holding_consolidated(
            &restarted,
            &cfo_p7,
            &json!({
                "postingPeriod": "2026-03",
                "virtualOrgId": v.as_str(),
                "clientVersion": "1.0",
                "subtotalEntryIds": [subtotal_entry.as_str()],
                "forceIncompleteRead": true
            })
            .to_string(),
            &DEK,
        )
        .await?,
    )?;
    assert_eq!(incomplete["scope"]["complete"], json!(false));
    assert_eq!(incomplete["scope"]["reason"], json!("incomplete_read"));
    assert!(incomplete["hint"].as_str().is_some());

    let mc_err = read_holding_consolidated(
        &restarted,
        &cfo_p7,
        &json!({"postingPeriod": "2026-03", "virtualOrgId": v.as_str(), "clientVersion": "1.0", "supportsMultiCurrency": false}).to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 426 for multicurrency opt-out")?;
    assert_eq!(
        (mc_err.status, mc_err.code.as_str()),
        (426, "aifina.holding.multicurrency_unsupported")
    );

    // 5. Z143: policy epoch revocation invalidates cursor; restricted scope hides B and MGMT_ELIM; rollback closes total.
    let epoch_err = read_holding_consolidated(
        &restarted,
        &ctx_for(&v, "cfo", 8, "*"),
        &base_filters(100, Some(cursor)),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 409 for stale epoch cursor")?;
    assert_eq!(
        (epoch_err.status, epoch_err.code.as_str()),
        (409, "ERR_CURSOR_EPOCH_CHANGED")
    );

    // Caller cannot expand authorizedOrgIds beyond grp_perimeter (foreign org C must fail 403).
    let foreign_err = read_holding_consolidated(
        &restarted,
        &ctx_for(&v, "cfo", 8, "*"),
        &json!({
            "postingPeriod": "2026-03",
            "virtualOrgId": v.as_str(),
            "clientVersion": "1.0",
            "authorizedOrgIds": [a.as_str(), c.as_str()]
        })
        .to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 403 for out-of-perimeter authorizedOrgIds")?;
    assert_eq!(
        (foreign_err.status, foreign_err.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );

    let restricted: Value = serde_json::from_str(
        &read_holding_consolidated(
            &restarted,
            &ctx_for(&v, "cfo", 8, "*"),
            &json!({
                "postingPeriod": "2026-03",
                "virtualOrgId": v.as_str(),
                "clientVersion": "1.0",
                "subtotalEntryIds": [subtotal_entry.as_str()],
                "authorizedOrgIds": [a.as_str(), v.as_str()]
            })
            .to_string(),
            &DEK,
        )
        .await?,
    )?;
    assert_eq!(restricted["scope"]["restrictedScope"], json!(true));
    assert_eq!(restricted["scope"]["complete"], json!(false));
    assert_eq!(
        restricted["currencies"]["RUB"]["consolidatedTotal"],
        Value::Null
    );
    // B52B-DEP-01: zero MGMT_ELIM (-3000) or revoked org B leak in rows or pairs!
    let rows_text = restricted["rows"].to_string();
    let pairs_text = restricted["pairs"].to_string();
    assert!(
        !rows_text.contains("MGMT_ELIM")
            && !rows_text.contains("-3000")
            && !rows_text.contains(b.as_str()),
        "revoked B / MGMT_ELIM leaked in rows: {rows_text}"
    );
    assert!(
        !pairs_text.contains(b.as_str()) && !pairs_text.contains("-3000"),
        "revoked B pair leaked in pairs: {pairs_text}"
    );

    let rolled_back: Value = serde_json::from_str(
        &read_holding_consolidated(
            &restarted,
            &cfo_p7,
            &json!({
                "postingPeriod": "2026-03",
                "virtualOrgId": v.as_str(),
                "clientVersion": "1.0",
                "subtotalEntryIds": [subtotal_entry.as_str()],
                "unconfirmedRoute": true
            })
            .to_string(),
            &DEK,
        )
        .await?,
    )?;
    assert_eq!(rolled_back["scope"]["complete"], json!(false));
    assert_eq!(rolled_back["scope"]["reason"], json!("grand_total_closed"));
    assert_eq!(
        rolled_back["currencies"]["RUB"]["consolidatedTotal"],
        Value::Null
    );

    // 6. Z155: incompatible clients (0.9, 0.1-legacy, missing completeness, omitted version) rejected with 426.
    for bad_ver in ["0.9", "0.1-legacy"] {
        let old_err = read_holding_consolidated(
            &restarted,
            &cfo_p7,
            &json!({"postingPeriod": "2026-03", "virtualOrgId": v.as_str(), "clientVersion": bad_ver}).to_string(),
            &DEK,
        )
        .await
        .err()
        .ok_or("expected 426 for legacy client")?;
        assert_eq!(
            (old_err.status, old_err.code.as_str()),
            (426, "aifina.contract.incompatible_version")
        );
    }

    let omitted_err = read_holding_consolidated(
        &restarted,
        &cfo_p7,
        &json!({"postingPeriod": "2026-03", "virtualOrgId": v.as_str()}).to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 426 when both clientVersion and supportsCompleteness omitted")?;
    assert_eq!(
        (omitted_err.status, omitted_err.code.as_str()),
        (426, "aifina.holding.client_missing_completeness")
    );

    let no_comp_err = read_holding_consolidated(
        &restarted,
        &cfo_p7,
        &json!({"postingPeriod": "2026-03", "virtualOrgId": v.as_str(), "supportsCompleteness": false}).to_string(),
        &DEK,
    )
    .await
    .err()
    .ok_or("expected 426 for completeness-blind client")?;
    assert_eq!(
        (no_comp_err.status, no_comp_err.code.as_str()),
        (426, "aifina.holding.client_missing_completeness")
    );
    Ok(())
}

#[tokio::test]
async fn b52b_read_metadata_entrypoint_routes_holding_and_page_variant() -> Check {
    let dir = TempDir::new()?;
    let data_dir = dir.path().join("data");
    let seal_dir = dir.path().join("seal");
    let org_id = org(9);
    let init = super::super::LocalCoreEngine::initialize(
        data_dir.to_str().ok_or("data_dir utf8")?,
        org_id.as_str(),
        "in_memory_test",
        Zeroizing::new("StrongPassphrase!2026".to_owned()),
        seal_dir.to_str().ok_or("seal_dir utf8")?,
    )
    .await
    .map_err(|e| format!("init failed: {}", e.code))?;
    let engine = init.engine;
    for key in [VIEW_KEY, super::PAGE_VIEW_KEY] {
        // Omitted clientVersion/supportsCompleteness fails closed with 426 through read_metadata.
        let err_426 = engine
            .read_metadata(
                key.to_owned(),
                &json!({"postingPeriod": "2026-03"}).to_string(),
            )
            .await
            .err()
            .ok_or("expected 426 through read_metadata")?;
        assert_eq!(err_426.status, 426);
        // Valid v1 client on standalone org without perimeter fails closed with 501 (not empty 200).
        let err_501 = engine
            .read_metadata(
                key.to_owned(),
                &json!({"postingPeriod": "2026-03", "clientVersion": "1.0"}).to_string(),
            )
            .await
            .err()
            .ok_or("expected 501 through read_metadata")?;
        assert_eq!(err_501.status, 501);
        assert_eq!(err_501.code, "aifina.holding.perimeter_unavailable");
    }
    Ok(())
}
