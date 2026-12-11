//! Exercise the real native CommandBus and SemanticQuery on a commissioned purchase.
use super::journal_host::{envelope, initialize};
use crate::api::{dispatch_command, query_metadata};
use aifina_core::{AssetId, PrefixedUlid, canonicalize_jcs_string};
use aifina_testkit::{document_scenario::Call, vat_scenario::fixtures};
use serde_json::{Value, json};

#[tokio::test]
async fn asset_wiring_smoke_native_purchase_vat() -> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let tx = init.core.engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    db.execute_batch(&fixtures::seed_ru_vat_sql(&org, &release, false)?)?;
    let document = aifina_core::DocumentId::generate();
    let line = PrefixedUlid::generate("lin")?;
    db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1000,'vat_purchase_22',NULL,1000,'2026-03-31','DRAFT','RUB',10000000,2200000,'manual','{}',1)",[document.as_str(),org.as_str()])?;
    db.execute("INSERT INTO doc_line(id,org_id,created_at,document_id,line_no,qty_scaled11,price_minor,amount_minor,tax_amount_minor,ext) VALUES(?1,?2,1000,?3,1,'100000000000',10000000,10000000,2200000,'{}')",[line.as_str(),org.as_str(),document.as_str()])?;
    db.execute("UPDATE doc_header SET status='POSTED',number='CAPEX',posted_at=1000,posted_by='operator' WHERE org_id=?1 AND id=?2",[org.as_str(),document.as_str()])?;
    for book in ["RSBU", "MGMT"] {
        for code in ["04", "08.05", "19.03"] {
            let acc = aifina_core::AccountId::generate();
            db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB','2026-01-01')",[org.as_str(),acc.as_str(),code,book])?;
            db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active',TRUE,'{}','/','2026-01-01',1)",[org.as_str(),PrefixedUlid::generate("acv")?.as_str(),acc.as_str(),code])?;
        }
    }
    tx.commit()?;
    let write = async |c: Call| -> Result<(String, bool), String> {
        (callbacks!(dispatch, init.core, org))(c).await
    };
    write(Call::new("tax.install_pack", "asset-pack", release.request)).await?;
    let (fu,_)=write(Call::new("tax.provision_filing_unit","asset-unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"}))).await?;
    let asset = AssetId::generate();
    let zero = json!({"minor":"0","currency":"RUB"});
    let input = json!({"assetId":asset,"sourceLineIds":[line],"assetClass":"INTANGIBLE","effectiveOn":"2026-03-31","estimate":{"salvage":zero,"lifeMonths":12,"method":"LINEAR"},"lowValueLimit":zero,"nuLifeMonths":12,"nuAmortBonusBps":0});
    let cmd = || Call::new("assets.commission", "commission-native", input.clone());
    assert_eq!(write(cmd()).await?, (asset.to_string(), false));
    assert!(write(cmd()).await?.1);
    let q: Value = (callbacks!(query, init.core))("assets.card", json!({"assetId":asset})).await?;
    assert_eq!(q["opening"], json!({"minor":"10000000","currency":"RUB"}));
    let claim = json!({"filingUnitId":fu,"newInvoice":{"sourceDocId":document,"invoiceKind":"SHIPMENT_UPD1","number":"CAPEX","sellerPartyId":fixtures::SELLER_PARTY,"noPartialSplit":false},"originKind":"STANDARD_PURCHASE","titleTransferDate":"2026-03-31","physicalReceiptDate":"2026-03-31","sfReceivedAtMs":1774915200000_i64,"orgTzOffsetMinutes":0,"targetVatPeriod":"2026-Q1","targetSheetKind":"main","claimDate":"2026-03-31","claimVat":{"currency":"RUB","minor":"1100000"},"kvoCode":"01"});
    let err = dispatch_command(
        &init.core,
        envelope(
            &org,
            Call::new("ru.vat.purchase_book.claim", "asset-half-vat", claim),
        )?,
    )
    .await
    .err()
    .ok_or("half of commissioned input VAT was accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.tax.vat_os_partial_deduction_forbidden"),
        "{}",
        err.detail
    );
    Ok(())
}
