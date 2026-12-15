use super::*;
use crate::adapters::payroll::calendar_smoke::{Error, fixture, hire, repo};
use aifina_config_payroll::{
    adapters::payroll_command_ability, application::hr::HireEmploymentReceipt,
};
use aifina_core::PrefixedUlid;
use aifina_licensing::versioned::axlic_issuer::sign_payload_value_as_axlic;
use aifina_ports::ports::payroll::{
    DynSyncPayrollRepo, PayCalcRegisterRecord, PayrollRepoAnswer, PayrollRepoMutation,
    PayrollRepoQuery,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000;
const KEY: &str = "axioma-lic-ed25519-2026-q4";

fn insert_row(
    db: &Connection,
    ctx: &aifina_core::TenantCtx,
    employee: &HireEmploymentReceipt,
    id: &PrefixedUlid,
    amount_minor: i64,
    retro: bool,
) -> Result<(), Error> {
    let month = if retro { "2026-03" } else { "2026-04" };
    let row = PayCalcRegisterRecord {
        id: id.clone(),
        person_id: employee.person_id.clone(),
        employment_id: employee.employment_id.clone(),
        direction_id: None,
        in_period_month: "2026-04".into(),
        for_period_month: month.into(),
        for_start_date: format!("{month}-01").parse()?,
        for_end_date: format!("{month}-30").parse()?,
        component_class: "LUMP_SUM".into(),
        component_code: "BONUS".into(),
        priority_band: 1,
        pit_income_code: "2000".into(),
        pit_base_group: "RES_MAIN_5STEP".into(),
        is_retro_delta: retro,
        retro_reason: None,
        is_superseded: false,
        displaces_entry_id: None,
        worked_days_milli: 0,
        amount_minor,
        is_sensitive_entry: true,
        source_import_key: None,
        source_import_digest: None,
        posted_entry_id: None,
    };
    repo(db, ctx).mutate(PayrollRepoMutation::InsertPayRegisterRow(row), 42)?;
    Ok(())
}

#[tokio::test]
async fn slot_switch_preserves_register() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let org = ctx.org_id.as_str();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    apply_sqlite_licensing_migrations(db)?;
    let employee = hire(db, &ctx, "2026-03-06")?;
    let historical = PrefixedUlid::generate("pcr")?;
    let normal = PrefixedUlid::generate("pcr")?;
    let delta = PrefixedUlid::generate("pcr")?;
    insert_row(db, &ctx, &employee, &historical, 15_001, false)?;
    // A cached Full setting and a client-supplied mode must not grant an unlicensed write.
    db.execute("INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at)
        VALUES(?1,?2,1,'payroll.engine_mode',?3,'json',1,1)",(PrefixedUlid::generate("set")?.as_str(),org,r#"{"mode":"ZUP_FULL"}"#))?;
    let schema =
        |db: &Connection| db.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0));
    let version = schema(db)?;
    let key = test_signing_key();
    let mut keys = TrustedKeyRing::empty();
    keys.insert(KEY, key.verifying_key());
    let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys.clone(),
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let request = json!({"engineMode":"ZUP_FULL"});
    assert!(
        store
            .enforce_command_on_conn(db, org, "payroll.run.post", &request, NOW)
            .is_err()
    );
    tx.commit()?;

    let mut keys = aifina_licensing::versioned::TrustedKeyRing::empty();
    keys.insert(KEY, key.verifying_key());
    let template: Value = serde_json::from_str(&signed_license(&key)?)?;
    for (seq, full) in [(1, false), (2, true), (3, false)] {
        let tx = host.begin_immediate_write().await?;
        let mut payload = template["envelope"]["payload"].clone();
        payload["envelopeSeq"] = json!(seq);
        payload["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(seq);
        payload["planeCTariffler"]["activeSlots"] = if full {
            json!(["conf:payroll_zup"])
        } else {
            json!(["app:accounting"])
        };
        let signed = sign_payload_value_as_axlic(KEY, &key, &payload, &keys)?;
        store
            .activate_axlic_on_conn(tx.conn()?, &ctx, &signed.envelope_jcs, NOW)
            .map_err(|e| format!("{e:?}"))?;
        tx.commit()?;

        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        assert_eq!(
            store
                .check_slot_on_conn(db, org, "conf:payroll_zup", NOW)
                .map_err(|e| format!("{e:?}"))?,
            full
        );
        for key in [
            "hr.staffing_slot.create",
            "hr.order.hire",
            "hr.order.terminate",
            "payroll.run.calculate",
            "payroll.run.post",
            "payroll.npd.confirm_receipt",
            "payroll.zup.import_reflection",
        ] {
            assert!(payroll_command_ability(key).is_some());
            assert_eq!(
                store
                    .enforce_command_on_conn(db, org, key, &request, NOW)
                    .map_err(|e| format!("{e:?}"))?,
                Some(seq)
            );
        }
        for extended in ["payroll.run.post.extended", "hr.efs1.submit_signed"] {
            assert_eq!(
                store
                    .enforce_command_on_conn(db, org, extended, &request, NOW)
                    .is_ok(),
                full
            );
        }
        let PayrollRepoAnswer::EngineMode(mode) =
            repo(db, &ctx).query(PayrollRepoQuery::LoadEngineMode)?
        else {
            return Err("missing engine mode".into());
        };
        assert_eq!(mode, if full { "ZUP_FULL" } else { "M1_LITE" });
        if seq == 1 {
            insert_row(db, &ctx, &employee, &normal, 2_500, false)?;
        }
        if full {
            insert_row(db, &ctx, &employee, &delta, -701, true)?;
        } else {
            let err = insert_row(
                db,
                &ctx,
                &employee,
                &PrefixedUlid::generate("pcr")?,
                -702,
                true,
            )
            .expect_err("Lite rejects delta");
            assert!(err.to_string().contains("ERR_PAY_M1_RETRO_FORBIDDEN"));
        }
        tx.commit()?;
        let tx = host.begin_immediate_write().await?;
        let mut stmt = tx.conn()?.prepare(
            "SELECT id,amount_minor FROM pay_calc_register WHERE org_id=?1 ORDER BY rowid",
        )?;
        let rows: Vec<(String, i64)> = stmt
            .query_map([org], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut expected = vec![
            (historical.to_string(), 15_001),
            (normal.to_string(), 2_500),
        ];
        if seq >= 2 {
            expected.push((delta.to_string(), -701));
        }
        assert_eq!(rows, expected);
        assert_eq!(schema(tx.conn()?)?, version);
    }
    Ok(())
}
