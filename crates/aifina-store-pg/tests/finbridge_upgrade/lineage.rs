use super::*;
use aifina_testkit::journal_fixture::RECEIVABLE_VERSION;
use std::collections::BTreeMap;

async fn revaluation(
    tx: &mut TenantTx<'_>,
    party: &PartyId,
    contract: &PrefixedUlid,
    origin: &Posting,
    fx: &Posting,
) -> TestResult<String> {
    let item = PrefixedUlid::generate("itm")?;
    let id = PrefixedUlid::generate("fxr")?;
    let org = tx.org_id().to_owned();
    sqlx::query("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
         source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
         orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
         VALUES ($1,$2,'MGMT','AR_INVOICE',$3,$4,$5,$6,'2026-04-01','EUR','MONETARY_SPOT',1,1,1,1,1,1,'OPEN',0,0)")
         .bind(item.as_str()).bind(&org).bind(party.as_str()).bind(contract.as_str())
         .bind(DocumentId::generate().as_str()).bind(&origin.entry).execute(tx.conn()).await?;
    sqlx::query("INSERT INTO fin_fx_revaluation(id,org_id,book_code,reval_trigger,eval_date,source_id,account_version_id,
         open_item_id,rate_ref,rate_date,currency,functional_currency,foreign_amount_minor,prev_rate_nano,
         new_rate_nano,unit_scale,prev_bu_base_minor,new_bu_base_minor,delta_bu_minor,prev_nu_base_minor,
         new_nu_base_minor,delta_nu_base_minor,settled_nu_hist_minor,delta_nu_realized_minor,bu_entry_id,
         pack_sha256,rule_snapshot_hash,created_at_ms)
         VALUES ($1,$2,'MGMT','MONTH_END_STAGE2','2026-04-01',$1,$3,$4,'spot','2026-04-01','EUR','RUB',1,
         1000000000,2000000000,1,1,2,1,1,1,0,0,0,$5,$6,$6,1)")
         .bind(id.as_str()).bind(&org).bind(RECEIVABLE_VERSION).bind(item.as_str())
         .bind(&fx.entry).bind("a".repeat(64)).execute(tx.conn()).await?;
    Ok(id.to_string())
}

pub(super) async fn exercise(host: &Host) -> TestResult {
    let mut tx = host.write().await?;
    let ctx = &host.owner;
    let org = ctx.org_id.as_str();
    let party = PartyId::generate();
    let contract = PrefixedUlid::generate("cnt")?;
    sqlx::query("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
        VALUES ($1,$2,0,'org','Buyer','buyer','{}',true,false,'/')")
        .bind(org).bind(party.as_str()).execute(tx.conn()).await?;
    sqlx::query("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
        VALUES ($1,$2,0,$3,'1','2026-04-01','RUB',true)")
        .bind(org).bind(contract.as_str()).bind(party.as_str()).execute(tx.conn()).await?;
    let unrelated = posting(&mut tx, ctx, true).await?;
    let first = posting(&mut tx, ctx, true).await?;
    let second = posting(&mut tx, ctx, true).await?;
    let primary_fx = revaluation(&mut tx, &party, &contract, &host.primary, &first).await?;
    let secondary_fx = revaluation(&mut tx, &party, &contract, &host.secondary, &second).await?;
    let wrong_item = revaluation(&mut tx, &party, &contract, &host.peer, &first).await?;
    let mut store = storage(&mut tx, ctx).await?;
    let day = BusinessDate::parse("2026-04-01")?;
    let unit = Money::new(1, CurrencyCode::RUB)?;
    let schedule = Schedule {
        invoice: INVOICE,
        buyer: &party,
        contract: &contract,
        service: DateRange::new(day, day)?,
        total: unit,
    };
    store
        .insert_schedule(&schedule, &BTreeMap::from([(day, unit)]))
        .await?;
    // Even exact ordinary membership cannot override a conflicting recognition book.
    store
        .record_recognition(INVOICE, day, "NU", &host.secondary.group, unit)
        .await?;
    drop(store);
    tx.commit().await?;

    let before = rows(&host.admin).await?;
    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, ctx).await?;
    for (reference, line, fx) in [
        (INVOICE, &unrelated.line, None),
        (PAYMENT, &host.primary.credit, None),
        (INVOICE, &host.secondary.credit, None),
        (INVOICE, &first.line, None),
        (INVOICE, &first.line, Some(&secondary_fx)),
        (INVOICE, &first.line, Some(&wrong_item)),
        (INVOICE, &host.primary.credit, Some(&primary_fx)),
        (PAYMENT, &first.line, Some(&primary_fx)),
        (PAYMENT, &second.line, Some(&secondary_fx)),
    ] {
        rejected(
            store
                .record_line(reference, line, fx.map(String::as_str), 10404, 5)
                .await,
        );
    }
    drop(store);
    tx.commit().await?;
    assert_eq!(rows(&host.admin).await?, before);

    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, ctx).await?;
    store
        .record_recognition(INVOICE, day, "MGMT", &host.peer.group, unit)
        .await?;
    rejected(
        store
            .record_line(PAYMENT, &host.peer.line, None, 10404, 5)
            .await,
    );
    store
        .record_line(INVOICE, &host.peer.line, None, 10404, 5)
        .await?;
    for (p, id) in [(&first, &primary_fx), (&second, &secondary_fx)] {
        store
            .record_line(INVOICE, &p.line, Some(id), 10404, 5)
            .await?;
    }
    drop(store);
    tx.commit().await?;
    let mut tx = host.write().await?;
    let mut store = storage(&mut tx, ctx).await?;
    assert_eq!(store.provenance(INVOICE, 10404, 4).await?.len(), 2);
    let links = store.provenance(INVOICE, 10404, 5).await?;
    assert_eq!(links.len(), 5);
    for (p, fx) in [
        (&host.peer, None),
        (&first, Some(&primary_fx)),
        (&second, Some(&secondary_fx)),
    ] {
        assert!(links.iter().any(|r| r["posting_group_id"] == p.group
            && r["entry_id"] == p.entry
            && r["line_id"] == p.line
            && r.get("fx_revaluation_id") == fx));
    }
    drop(store);
    tx.commit().await?;
    Ok(())
}
