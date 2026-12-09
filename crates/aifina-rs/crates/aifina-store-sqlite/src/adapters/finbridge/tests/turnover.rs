//! Exercise the GL ceiling and ordinary ownership on the installed encrypted store.
use super::*;
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION};

#[tokio::test]
async fn capture_turnover_and_separate_ordinary_group_ownership() -> TestResult {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("turnover.db"),
        &Zeroizing::new([67; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let owner = ctx();
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(db)?;
    organization(db, &owner)?;
    let accounts = cash_and_receivable_accounts(owner.org_id.as_str(), "RUB");
    db.execute_batch(&accounts.replace("'62'", "'62.02'"))?;
    db.execute_batch(
        &accounts
            .replace("000051", "000076")
            .replace("000062", "000068")
            .replace("'51'", "'76.АВ'")
            .replace("'62'", "'68.02'"),
    )?;
    tx.commit()?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let entry = JournalEntryId::generate();
    let mut cash = JournalFixture::new(
        owner.org_id.as_str(),
        owner.actor_id.as_str(),
        entry.as_str(),
        "2026-04-02",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    cash.statutory = true;
    cash.amount = MAX_GL_MINOR;
    let vat_debit = CASH_VERSION.replace("000051", "000076");
    let vat_credit = RECEIVABLE_VERSION.replace("000062", "000068");
    let mut vat = JournalFixture::new(
        owner.org_id.as_str(),
        owner.actor_id.as_str(),
        entry.as_str(),
        "2026-04-02",
        &vat_debit,
        &vat_credit,
    );
    vat.amount = 180_327_868_852_459;
    vat.statutory = true;
    let mut combined = cash.posting()?;
    for (book, vat_book) in combined.entries.iter_mut().zip(vat.posting()?.entries) {
        book.lines.extend(vat_book.lines);
        for mut pair in vat_book.pairs {
            pair.debit_line_no += 2;
            pair.credit_line_no += 2;
            book.pairs.push(pair);
        }
    }
    use crate::adapters::journal::commit_document;
    let error = commit_document(db, &owner, combined, "combined", 1_800_000_000_000)
        .await
        .unwrap_err();
    assert_eq!(error.code, "aifina.ledger.amount_overflow", "{error}");
    commit_document(db, &owner, cash.posting()?, "cash", 1_800_000_000_000).await?;
    commit_document(db, &owner, vat.posting()?, "vat", 1_800_000_000_000).await?;
    let sealed_line = |key| -> rusqlite::Result<(String, String, String)> {
        db.query_row("SELECT e.posting_group_id,e.id,l.id FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id WHERE e.org_id=?1 AND e.idempotency_key=?2 AND e.book_code='RSBU' AND l.line_no=1", [owner.org_id.as_str(),key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
    };
    let (cash_group, cash_entry, cash_line) = sealed_line("cash")?;
    let (_, vat_entry, vat_line) = sealed_line("vat")?;
    let party = PartyId::generate();
    let contract = PrefixedUlid::generate("cnt")?;
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES (?1,?2,0,'org','Buyer','buyer','{}',1,0,'/')",[owner.org_id.as_str(),party.as_str()])?;
    db.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES (?1,?2,0,?3,'1','2026-04-02','RUB',1)",[owner.org_id.as_str(),contract.as_str(),party.as_str()])?;
    db.execute("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
        source_entry_id,vat_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,
        orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,orig_vat_minor,open_vat_minor,
        vat_subaccount_code,status,created_at,updated_at)
        VALUES (?1,?2,'RSBU','AR_ADVANCE',?3,?4,?5,?6,?7,'2026-04-02','RUB','NONE',?8,?8,?8,?8,?8,?8,?9,?9,'76.АВ','OPEN',0,0)",
        params![PrefixedUlid::generate("oit")?.as_str(), owner.org_id.as_str(),party.as_str(),contract.as_str(),DocumentId::generate().as_str(),cash_entry,vat_entry,cash.amount,vat.amount])?;
    let (_, _, raw) = signed_fact(&owner, 0)?;
    let mut wire: serde_json::Value = serde_json::from_str(raw)?;
    wire["money"]["amount"] = serde_json::json!("9999999999999.99");
    wire.as_object_mut().unwrap().remove("digest");
    wire["digest"] = serde_json::json!(format!("sha256:{}", jcs_sha256_hex(&wire)?));
    let bytes = canonicalize_jcs_bytes(&wire)?;
    let capture = aifina_bridges::finbridge::FactValidator::new()?.validate(
        &donor(&owner), &bytes, "ed25519;kid=billing;sig=TmEOc8X57uyF5No2Ej4i-jdFSM2i6OOQmvgYqEuRMPem3B7kfjWiPvwjScZYxLzKE0DId-N3cEpfyMksuP_2Dw")?;
    assert_eq!(capture.details().ledger_money()?.minor, MAX_GL_MINOR);
    let receipt = AppliedReceipt {
        economic_digest: capture.economic_content_sha256().into(),
        advance_vat_hints: BTreeMap::new(),
        vat_rule: VatRule {
            hint_codes: vec!["VAT_22_122".into()],
            pinned: PinnedTaxRate {
                rule_version_id: PrefixedUlid::generate("tax")?,
                rate: RationalRate::new(22, 122)?,
                rounding: RoundingMode::HalfUp,
                pack_sha256: "a".repeat(64),
                rule_snapshot_hash: "b".repeat(64),
            },
        },
    };
    let mut store = storage(&tx, &owner).await?;
    let stream = store.subscription(&binding()).await?;
    store
        .insert_receipt(&stream, &capture, &receipt, &cash_group, 1_800_000_000_000)
        .await?;
    let facts = capture.details();
    store
        .record_line(
            &facts.source_fact_ref,
            &cash_line,
            None,
            facts.cursor_seq,
            1,
        )
        .await?;
    let refusal = store
        .record_line(&facts.source_fact_ref, &vat_line, None, facts.cursor_seq, 1)
        .await
        .unwrap_err();
    assert_eq!(refusal.code, "aifina.finbridge.storage");
    drop(store);
    drop(tx);
    drop(host);
    let reopened = SqliteLifecycleHost::open(
        dir.path().join("turnover.db"),
        &Zeroizing::new([67; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = reopened.begin_immediate_write().await?;
    for table in [
        "fin_open_item",
        "fin_posting_group",
        "fin_journal_line",
        "finbridge_inbox_fact",
        "finbridge_posting_provenance",
        "finbridge_stream",
    ] {
        let n: i64 = tx
            .conn()?
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(n, 0, "partial writes persisted in {table}");
    }
    Ok(())
}
