//! Exercise the native entry points and inspect the sealed statutory journal in the same store.
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{AccountId, AssetId, PrefixedUlid, canonicalize_jcs_string};
use aifina_testkit::document_scenario::Call;
use serde_json::{Value, json};

#[tokio::test]
async fn lease_native_recognize_accrue_replay_and_read() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    for code in [
        "01.03", "76.07", "91.02", "26", "02.03", "60", "19", "91.01",
    ] {
        let account = AccountId::generate();
        db.execute(
            "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
            VALUES(?1,?2,1,?3,'SHARED','active','RUB','2026-01-01')",
            [org.as_str(), account.as_str(), code],
        )?;
        db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_tax_tracked_nu)
            VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1,?4 IN ('26','60'))",
            [org.as_str(),PrefixedUlid::generate("acv")?.as_str(),account.as_str(),code])?;
    }
    tx.commit()?;
    let write = async |call: Call| -> Result<(String, bool), String> {
        (callbacks!(dispatch, init.core, org))(call).await
    };
    let money = |n: i64| json!({"minor":n.to_string(),"currency":"RUB"});
    let asset = AssetId::generate();
    let contract = PrefixedUlid::generate("lse")?;
    let installments:Vec<_>=(1..=36).map(|m|json!({"until":format!("{}-{:02}-01",2026+m/12,m%12+1),"net":money(10_000_000),"vat":money(2_200_000)})).collect();
    let mut terms = json!({"start":"2026-01-01","mode":"DISCOUNTED","timing":"ARREARS","rounding":"HALF_UP",
        "discount":{"method":"MONTHLY_NOMINAL","value":{"num":18,"den":100}},"installments":installments});
    let recognition =
        json!({"assetId":asset,"contractId":contract,"effectiveOn":"2026-01-01","terms":terms});
    assert_eq!(
        write(Call::new(
            "leases.recognize",
            "lease-recognition-01",
            recognition
        ))
        .await?,
        (contract.to_string(), false)
    );
    let accrue = || {
        Call::new(
            "leases.accrue",
            "lease-installment-01",
            json!({"contractId":contract,"effectiveOn":"2026-01-31"}),
        )
    };
    assert_eq!(write(accrue()).await?, (contract.to_string(), false));
    assert_eq!(write(accrue()).await?, (contract.to_string(), true));
    let read = async || -> Result<Value, String> {
        (callbacks!(query, init.core))("leases.list", json!({"contractId":contract})).await
    };
    let row = read().await?;
    assert_eq!(row["version"], 2);
    assert_eq!(row["postedPeriods"], 1);
    assert_eq!(row["liability"], money(270_755_946));
    assert_eq!(row["rou"], money(268_923_320));
    let first = &row["schedule"][0];
    assert_eq!(first["opening"]["liability"], money(276_606_843));
    assert_eq!(first["principal"], money(5_850_897));
    assert_eq!(first["interest"], money(4_149_103));
    assert_eq!(first["depreciation"], money(7_683_523));
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let actual=db.prepare("SELECT d.code,c.code,p.base_amount_minor,p.nu_amount_minor FROM fin_journal_corr_pair p
        JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
        JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
        JOIN fin_entry_seal s ON s.org_id=p.org_id AND s.entry_id=p.entry_id
        WHERE p.org_id=?1 AND p.book_code='RSBU' ORDER BY d.code,c.code")?.query_map([org.as_str()],|r|
        Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?)))?.collect::<Result<Vec<_>,_>>()?;
    let expected = [
        ("01.03", "76.07", 276_606_843, 0),
        ("19", "60", 2_200_000, 0),
        ("26", "02.03", 7_683_523, 0),
        ("26", "60", 0, 10_000_000),
        ("76.07", "60", 10_000_000, 0),
        ("91.02", "76.07", 4_149_103, 0),
    ];
    assert_eq!(
        actual,
        expected.map(|(d, c, b, n)| (d.to_owned(), c.to_owned(), b, n))
    );
    let stored:(i64,i64,i64)=db.query_row("SELECT COUNT(*),MAX(CASE WHEN period_no=1 THEN interest_minor END),MAX(CASE WHEN period_no=1 THEN closing_liability_minor END)
        FROM fa_lease_schedule WHERE org_id=?1 AND lease_contract_id=?2 AND revision_seq=1",[org.as_str(),contract.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(stored, (36, 4_149_103, 270_755_946));
    tx.commit()?;
    terms["start"] = json!("2026-02-01");
    terms["installments"] = json!([installments[1]]);
    write(Call::new(
        "leases.modify",
        "lease-modification-02",
        json!({"contractId":contract,"effectiveOn":"2026-02-01","expectedVersion":2,"terms":terms}),
    ))
    .await?;
    assert_eq!(read().await?["revision"], 2);
    write(Call::new(
        "leases.terminate",
        "lease-termination-02",
        json!({"contractId":contract,"effectiveOn":"2026-02-01","expectedVersion":3}),
    ))
    .await?;
    let closed = read().await?;
    assert_eq!(closed["rou"], money(0));
    assert_eq!(closed["liability"], money(0));
    assert_eq!(closed["terminated"], true);
    Ok(())
}
