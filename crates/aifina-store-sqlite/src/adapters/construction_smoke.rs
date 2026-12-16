use super::construction::{
    ContractSetup, apply_ks_package, apply_m15_report, register_contract_and_revision,
    run_progress_close,
};
use super::{schema_upgrade, tax::transaction::Transaction};
use aifina_bridges::construction::{KS_PACKAGE_SCHEMA, M15_REPORT_SCHEMA};
use aifina_config_construction::RuConstructionPolicy;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx,
    TenantId,
};
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_schema_gen::DualDbDdlCompiler;
use rusqlite::Connection;

const ORG: &str = "org_01J00000000000000000000001";
const TEN: &str = "ten_01J00000000000000000000001";
const CTR: &str = "doc_01J00000000000000000000003";
const PTY: &str = "pty_01J00000000000000000000001";
const U7: &str = "0195a000-0000-7000-8000-000000000003";

fn setup_db() -> Result<Connection, Box<dyn std::error::Error>> {
    let mut db = Connection::open_in_memory()?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    for name in ["core_organization", "cat_contract", "ext_identity_link"] {
        let spec = aifina_schema_gen::baseline_table_specs()
            .into_iter()
            .find(|s| s.name == name)
            .ok_or(name)?;
        tx.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    schema_upgrade::migration_ingest(&tx)?;
    tx.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'StroyInvest','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        [ORG],
    )?;
    tx.execute(
        "INSERT INTO cat_contract(id,org_id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES(?1,?2,1,?3,'CST-PBU2-003','2026-01-10','RUB',1)",
        [CTR, ORG, PTY],
    )?;
    tx.commit()?;
    Ok(db)
}

#[tokio::test]
async fn sqlite_cst_pbu2_003_and_check_guards() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = setup_db()?;
    let (_, pack_data) = prepare_release("2026.10.0", vec![])?.parse()?;
    let pol = RuConstructionPolicy::from_pack(&pack_data, BusinessDate::parse("2026-06-25")?)?;
    let digest = "ab".repeat(32);
    let ctx = TenantCtx {
        tenant_id: TenantId::parse(TEN)?,
        org_id: OrgId::parse(ORG)?,
        actor_id: ActorId::from_parts(1_700_000_000_000, 0, 1),
        actor_kind: ActorKind::Service,
        session_id: SessionId::from_parts(1_700_000_000_000, 0, 1),
        active_role_id: "wire_seam:cns".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };

    let pbu2_id = {
        let tx = db.transaction()?;
        let mut s = Transaction(&tx);
        let id = register_contract_and_revision(
            &mut s,
            ORG,
            &ContractSetup {
                contract_id: PrefixedUlid::parse(CTR)?,
                external_uuid: Some(U7.into()),
                external_system: "CONSTRUCT".into(),
                contractor_role: "GENERAL_CONTRACTOR".into(),
                effective_period: "2026-01".into(),
                contract_price_net_minor: 1_000_000_000,
                expected_total_cost_minor: 800_000_000,
                retainage_rate_bps: 500,
                smeta421_digest: digest.clone(),
            },
            1_770_000_000_000,
        )
        .await?;
        let q1 = run_progress_close(&mut s, &pol, ORG, id.as_str(), 480_000_000, &digest).await?;
        assert_eq!(
            (q1.completion_bps, q1.balances, q1.sales_book_count),
            (
                6000,
                [732_000_000, 132_000_000, 150_000_000, 120_000_000],
                0
            )
        );
        let m15_in = format!(
            r#"{{"schema":"{M15_REPORT_SCHEMA}","contractUuid":"{U7}","role":"GENERAL_CONTRACTOR","operation":"RECEIPT_M15","reportedOn":"2026-05-04","smeta421Digest":"{digest}","itemCode":"STEEL-01","qtyMicro":"10000000","amount":{{"currency":"RUB","minor":"200000000"}},"m15DocRef":"M15-001"}}"#
        );
        assert!(
            !apply_m15_report(
                &mut s,
                &pol,
                &ctx,
                "CONSTRUCT",
                "m15-in-1",
                m15_in.as_bytes(),
                1_770_100_000_000
            )
            .await?
            .idempotency_replayed
        );

        let ks_raw = format!(
            r#"{{"schema":"{KS_PACKAGE_SCHEMA}","contractUuid":"{U7}","role":"GENERAL_CONTRACTOR","stageNumber":1,"acceptedOn":"2026-06-25","smeta421Digest":"{digest}","ks2TotalGross":{{"currency":"RUB","minor":"1220000000"}},"ks2Vat":{{"currency":"RUB","minor":"220000000"}},"retainageGuarantee":{{"currency":"RUB","minor":"61000000"}},"retainageReleaseDate":"2028-06-25","edoEnvelopeRef":"edo-003"}}"#
        );
        let ks1 = apply_ks_package(
            &mut s,
            &pol,
            &ctx,
            "CONSTRUCT",
            "ks-003-stage-1",
            ks_raw.as_bytes(),
            320_000_000,
            &digest,
            1_770_200_000_000,
        )
        .await?;
        let ks2 = apply_ks_package(
            &mut s,
            &pol,
            &ctx,
            "CONSTRUCT",
            "ks-003-stage-1",
            ks_raw.as_bytes(),
            320_000_000,
            &digest,
            1_770_200_000_001,
        )
        .await?;
        assert!(!ks1.idempotency_replayed && ks2.idempotency_replayed && ks1.data == ks2.data);

        let m15_out = format!(
            r#"{{"schema":"{M15_REPORT_SCHEMA}","contractUuid":"{U7}","role":"GENERAL_CONTRACTOR","operation":"USAGE_REPORT_APPROVED","reportedOn":"2026-06-25","smeta421Digest":"{digest}","itemCode":"STEEL-01","qtyMicro":"10000000","amount":{{"currency":"RUB","minor":"200000000"}},"m15DocRef":"M15-001"}}"#
        );
        let _ = apply_m15_report(
            &mut s,
            &pol,
            &ctx,
            "CONSTRUCT",
            "m15-out-1",
            m15_out.as_bytes(),
            1_770_300_000_000,
        )
        .await?;
        tx.commit()?;
        id
    };

    let bals: (i64, i64, i64, i64, i64, String) = db.query_row(
        "SELECT unbilled_asset_minor,overbilled_liab_minor,deferred_vat_minor,loss_provision_minor,tax_wip_minor,status FROM cns_contract_pbu2 WHERE org_id=?1 AND id=?2",
        [ORG, pbu2_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    )?;
    assert_eq!(bals, (0, 0, 0, 0, 0, "COMPLETED_CLOSED".into()));
    let counts: (i64, i64, i64) = db.query_row(
        "SELECT (SELECT count(*) FROM cns_ks2_act),(SELECT open_retained_minor FROM cns_retentions WHERE org_id=?1),(SELECT transferred_qty_micro-consumed_qty_micro-returned_qty_micro-bought_out_qty_micro FROM cns_davalsky_m15 WHERE org_id=?1)",
        [ORG],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(counts, (1, 61_000_000, 0));

    // CHECK guards: expected_total_cost <= 0, PRICE_REDUCTION_UKD without ukd_doc_id, M-15 overrun.
    assert!(db.execute("INSERT INTO cns_contract_estimate_rev(id,org_id,pbu2_contract_id,contract_id,rev_no,effective_period,contract_price_net_minor,expected_total_cost_minor,smeta421_digest,created_at) VALUES('rev_01J00000000000000000000099',?1,?2,?3,2,'2026-02',1000,0,?4,1)", [ORG, pbu2_id.as_str(), CTR, digest.as_str()]).is_err());
    assert!(db.execute("UPDATE cns_retentions SET status='PRICE_REDUCTION_UKD',ukd_doc_id=NULL WHERE org_id=?1", [ORG]).is_err());
    assert!(db.execute("UPDATE cns_davalsky_m15 SET consumed_qty_micro=transferred_qty_micro+1 WHERE org_id=?1", [ORG]).is_err());
    Ok(())
}
