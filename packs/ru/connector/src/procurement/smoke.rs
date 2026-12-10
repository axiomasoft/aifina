use super::*;
use aifina_core::money::apply_rational_rate;
use aifina_ledger::domain::{
    coa::{LegSide, OffBalanceBridge},
    settlement::TelescopicVatAllocator,
};

#[test]
fn procurement_posting_with_advance() -> Result<(), Box<dyn std::error::Error>> {
    let (_, pack) = crate::release_candidate::prepare_release("2026.10.0", vec![])?.parse()?;
    let rules = &pack.catalog_attrs["procurement_year"]["2026"];
    let role = posting::Purpose::Security(Security::Issued).roles();
    assert_eq!(rules[role[0]], "009");
    assert_eq!(rules[role[1]], "000.OB");
    let rub = |n| Money::new(n, CurrencyCode::RUB);
    let account = PrefixedUlid::generate("acv")?;
    let bridge = PrefixedUlid::generate("acv")?;
    let guarantee = rub(122000000)?;
    let build = OffBalanceBridge::build_single_off_balance_legs;
    let [dr, cr] = build(account.clone(), bridge.clone(), LegSide::Debit, guarantee)?;
    assert_eq!(dr.account_version_id, account);
    assert_eq!(cr.account_version_id, bridge);
    assert_eq!([dr.side, cr.side], [LegSide::Debit, LegSide::Credit]);
    assert_eq!([dr.amount, cr.amount], [guarantee; 2]);
    let rate = advance_rate(&pack, "2026-03-01".parse()?, &rules["advance_rule"])?;
    let rounding = RoundingMode::HalfUp;
    let advance = rub(366000000)?;
    let original = rub(apply_rational_rate(advance.minor, rate, rounding)?)?;
    assert_eq!(original.minor, 66000000);
    assert_eq!(apply_rational_rate(1220000000, rate, rounding)?, 220000000);
    let alloc = TelescopicVatAllocator::allocate_vat_slice;
    assert_eq!(alloc(advance, advance, original, rounding)?, original);
    assert_eq!(1220000000 - advance.minor, 854000000);
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE fin_journal_line(org_id,entry_id,account_version_id,side,amount_minor,nu_amount_minor,dimension_set_id,currency);
        CREATE TABLE fin_account_version(org_id,id,code);CREATE TABLE fin_journal_entry(org_id,id,book_code,occurred_on,sequence);
        CREATE TABLE fin_entry_seal(org_id,entry_id);CREATE TABLE fin_dimension_set_entry(org_id,dimension_set_id,dim_type_code,target_ulid);
        INSERT INTO fin_account_version VALUES('org',1,'20.01');INSERT INTO fin_entry_seal VALUES('org',1);
        INSERT INTO fin_journal_entry VALUES('org',1,'RSBU','2026-03-01',1);
        INSERT INTO fin_dimension_set_entry VALUES('org',1,'IGK_REF','first'),('org',2,'IGK_REF','second');
        INSERT INTO fin_journal_line VALUES('org',1,1,'debit',750000000,750000000,1,'RUB'),('org',1,1,'debit',123,123,2,'RUB');")?;
    let keys = rusqlite::named_params! {"$1":"org","$2":"first","$3":"20.01","$4":"2026-04-15"};
    let mut statement = db.prepare(posting::COST)?;
    let read = |r: &rusqlite::Row| {
        let field = |key: &str| Ok((key.to_owned(), r.get(key)?));
        ["day", "bu", "nu"].map(field).into_iter().collect()
    };
    let costs = statement
        .query_map(keys, read)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let cost = posting::cost_basis("2026-04-15".parse()?, &costs)?;
    assert_eq!(cost.minor, 750000000);
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../crates/aifina-rs/crates/aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    let mut title: SellerTitle =
        serde_json::from_value(fixture["renderData"]["sellerTitle"].clone())?;
    let doc = serde_json::from_value(fixture["document"].clone())?;
    let (host, _schemas) = xml::offline_validator()?;
    title.igk = Some("00000000000000000001".into());
    let result = xml::upd(&doc, &title, &host)?;
    let (text, errors) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&result.bytes);
    assert!(!errors && text.contains(r#"<ДопСвФХЖ1 ИдГосКон="00000000000000000001"><СопрДокФХЖ РеквНаимДок="АСЧФ" РеквНомерДок="А-7""#));
    Ok(())
}
