//! Identical signed deliveries, expected accounting rows and cutoff reads on the two buses.
use super::{
    Arc, INGEST, Service, SigningKey, Value, canonicalize_jcs_string, inputs::*, jcs_sha256_hex,
    json,
};
use aifina_core::{ActorKind, CommandReceiptId, DocumentId, PrefixedUlid, TenantCtx};
use aifina_ports::{CommandBus, CommandEnvelope, SemanticQuery};
use aifina_store_sqlite::adapters::finbridge::service::{RECOGNIZE, REPLAY};
use aifina_testkit::vat_scenario::fixtures::*;
#[path = "finbridge_matrix_checkpoint.rs"]
mod checkpoint;
#[path = "finbridge_matrix_credit.rs"]
mod credit;
#[path = "finbridge_matrix_evidence.rs"]
mod evidence;
#[path = "finbridge_matrix_facts.rs"]
mod facts;
pub(super) type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) trait Database {
    const PG: bool;
    async fn execute(&self, sql: &str) -> Result;
    async fn rows(&self, sql: &str) -> Result<Vec<String>>;
    async fn snapshot(&self, table: &str) -> Result<Vec<String>>;
    async fn expect(&self, sql: &str, values: &[&str]) -> Result {
        assert_eq!(self.rows(sql).await?, values, "{sql}");
        Ok(())
    }
}

struct Matrix<'a, D> {
    db: &'a D,
    bus: &'a dyn CommandBus,
    read: &'a dyn SemanticQuery,
    ctx: TenantCtx,
    owner: TenantCtx,
    svc: Arc<Service>,
    key: SigningKey,
    after: i64,
    version: i64,
}

async fn owner(bus: &dyn CommandBus, ctx: &TenantCtx, op: &str, payload: Value) -> Result<Value> {
    let mut ctx = ctx.clone();
    ctx.correlation_id = CommandReceiptId::generate();
    let command = CommandEnvelope {
        command_key: op.into(),
        idempotency_key: jcs_sha256_hex(&(op, &payload))?,
        payload,
    };
    Ok(bus.dispatch(&ctx, command).await?.data)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Case {
    Osno,
    Usn,
    ClosedQuarter,
    Checkpoint,
}

/// The discrepancy scenario leaves an April bank gap, so its books must stay open.
pub(super) const OSNO_CASES: [Case; 2] = [Case::Osno, Case::ClosedQuarter];

pub(super) async fn seed<D: Database>(
    db: &D,
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    case: Case,
    signed_at: i64,
) -> Result<String> {
    let org = &ctx.org_id;
    let mut release = build_ru_vat_release(signed_at)?;
    if case == Case::ClosedQuarter {
        super::release::configure(&mut release, "HALF_EVEN", 1)?;
    }
    db.execute(&seed_ru_vat_sql(org, &release, D::PG)?).await?;
    if case == Case::Checkpoint {
        let mut v2: Value =
            serde_json::from_str(aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS)?;
        v2["profileVersion"] = json!(2);
        v2["accounts"].as_array_mut().unwrap().retain(|a| {
            !matches!(
                a["code"].as_str(),
                Some("M.CASH_IN_TRANSIT" | "M.DEFERRED_REV")
            )
        });
        configure_chart(bus, ctx, &canonicalize_jcs_string(&v2)?).await?;
    } else {
        configure(bus, ctx).await?;
    }
    if case == Case::Usn {
        db.execute(&aifina_testkit::usn_scenario::seed(org)?.0)
            .await?;
    }
    let mut links = vec![
        (
            "counterparty",
            "party_01963a80_7c10_7000_8000_001122334455",
            BUYER_PARTY.to_owned(),
        ),
        (
            "contract",
            "contract_saas_2026_0042",
            BUYER_CONTRACT.to_owned(),
        ),
    ];
    let mut docs = documents(true);
    for terms in serde_json::from_str::<Vec<_>>(include_str!("finbridge_matrix_documents.json"))? {
        docs.push((DocumentId::generate(), terms));
    }
    for (doc, (kind, num, ext, day, total, vat)) in docs {
        let (total, vat) = if case == Case::Checkpoint {
            match ext {
                "9007199254741205" => (10_000_000, 1_803_279),
                "9007199254741299" => (12_000_000, 2_640_000),
                _ => (total, vat),
            }
        } else {
            (total, vat)
        };
        db.execute(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id)
            VALUES('{doc}','{org}',1,'{kind}','{num}',1,'{day}','POSTED','RUB',{total},{vat},'finbridge','{{\"articleId\":\"art_01J00000000000000000000002\"}}',1,'operator',1,'{BUYER_PARTY}','{BUYER_CONTRACT}','dir_01J00000000000000000000002')")).await?;
        links.push(("document", ext, doc.to_string()));
    }
    for (kind, external, id) in links {
        let link = PrefixedUlid::generate("ext")?;
        db.execute(&format!("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES('{link}','{org}','BILLIUM','{kind}','{external}','{id}',1)")).await?;
    }
    let months: &[&str] = match case {
        Case::Osno | Case::Checkpoint => &["2025-12", "2026-04"],
        Case::Usn => &["2025-12", "2026-04", "2026-05", "2026-06"],
        Case::ClosedQuarter => &["2026-04", "2026-05", "2026-06", "2026-07"],
    };
    for month in months {
        db.execute(&format!("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES('{org}','RSBU','{month}','OPEN',1,'books',1)")).await?;
    }
    if case != Case::ClosedQuarter {
        db.execute(&format!(
            include_str!("finbridge_capture_bank.sql"),
            org = org,
            digest = "b".repeat(64),
            gross = if case == Case::Checkpoint {
                10_000_000
            } else {
                1
            }
        ))
        .await?;
        db.execute(include_str!("finbridge_matrix_bank.sql"))
            .await?;
        let accounts = [("007","off_balance","off_balance"),("76.19","balance","active_passive")].map(|(code,class,kind)|json!({"code":code,"bookScope":"SHARED","accountClass":class,"accountKind":kind,"nameI18n":{"en":code},"parentCode":null,"isPostable":true,"disallowNegativeBalance":false,"isTaxTracked":false,"fxRevalMode":"none","deferredTaxCategory":"excluded","subkontoSchema":{"requiredDims":[],"turnoversOnly":false},"reportingRole":"none"}));
        let profile = canonicalize_jcs_string(
            &json!({"profileId":"finbridge_observation","profileVersion":1,"defaultBookScope":"SHARED","accounts":accounts}),
        )?;
        owner(
            bus,
            ctx,
            "coa.profile.bootstrap",
            json!({"profileJcs":profile,"effectiveOn":"2026-01-01","currency":"RUB"}),
        )
        .await?;
    }
    owner(bus, ctx, "tax.install_pack", release.request).await?;
    let preset = if case == Case::Usn {
        "ru_usn_vat_general"
    } else {
        "ru_osno_vat_22"
    };
    for (period, start, end) in [
        ("2026-Q2", "2026-04-01", "2026-06-30"),
        ("2025-Q4", "2025-10-01", "2025-12-31"),
    ] {
        if case != Case::Osno && period == "2025-Q4" {
            continue;
        }
        owner(bus,ctx,"tax.provision_filing_unit",json!({"packCode":"pack.ru.vat.2026","preset":preset,"period":period,"start":start,"end":end})).await?;
    }
    Ok(release.digest)
}

pub(super) async fn exercise<D: Database>(
    db: &D,
    bus: &dyn CommandBus,
    read: &dyn SemanticQuery,
    mut ctx: TenantCtx,
    case: Case,
) -> Result {
    let signed_at = jiff::Timestamp::now().as_second();
    let original_pack = seed(db, bus, &ctx, case, signed_at).await?;
    let owner = ctx.clone();
    ctx.actor_kind = ActorKind::Service;
    ctx.active_role_id = "chief_accountant".into();
    let key = SigningKey::from_bytes(&[13; 32]);
    let mut svc = service(&ctx, &key);
    Arc::get_mut(&mut svc).unwrap().simplified_tax = case == Case::Usn;
    let mut m = Matrix {
        db,
        bus,
        read,
        ctx,
        owner,
        key,
        svc,
        after: 0,
        version: 0,
    };
    if case == Case::Checkpoint {
        return m.checkpoint_close().await;
    }
    if case == Case::ClosedQuarter {
        return m.closed_quarter(signed_at, &original_pack).await;
    }
    m.admission().await?;
    m.settlements().await?;
    m.conflicts().await?;
    m.maximum().await?;
    if case == Case::Usn {
        m.partial_recognition(signed_at, &original_pack).await?;
    } else {
        m.historical().await?;
    }
    m.confirm_processed_prefix().await
}

impl<D: Database> Matrix<'_, D> {
    fn fact(&self, index: usize, edit: impl FnOnce(&mut Value)) -> Value {
        signed_fact(&self.key, self.after, index, |f| {
            f["cursorSeq"] = json!((self.after + 1).to_string());
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            edit(f);
        })
    }
    async fn command(
        &self,
        op: &str,
        payload: Value,
    ) -> std::result::Result<aifina_ports::CommandReceipt, aifina_core::ProblemDetails> {
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        self.svc.dispatch(self.bus, &ctx, op, payload).await
    }
    async fn inspect(&self, filters: Value) -> Result<Value> {
        Ok(self.svc.inspect(self.read, &self.ctx, filters).await?.data)
    }
    async fn confirm_processed_prefix(&self) -> Result {
        use aifina_store_sqlite::adapters::finbridge::service::CONFIRM;
        let mut receipt = json!(
            self.svc
                .source
                .envelope("billium.accounting.ack_receipt.v1")
        );
        receipt["ackedCursorSeq"] = json!(self.after.to_string());
        let signed = signed_payload(&self.key, 0, &receipt);
        let proof =
            json!({"cursor":self.after,"body":signed["body"],"signature":signed["signature"]});
        let first = self.command(CONFIRM, proof.clone()).await?;
        assert_eq!(first.data["outcome"], "CONFIRMED");
        assert!(
            self.command(CONFIRM, proof.clone())
                .await?
                .idempotency_replayed
        );
        let (table, id) = if D::PG {
            ("cmd_receipt", "id")
        } else {
            ("local_cmd_receipt", "cmd_receipt_id")
        };
        let keys = self
            .db
            .rows(&format!(
                "SELECT idempotency_key FROM {table} WHERE {id}='{}' AND org_id='{}'",
                first.cmd_receipt_id, self.ctx.org_id
            ))
            .await?;
        let [key] = keys.as_slice() else {
            return Err("missing scoped ACK receipt".into());
        };
        let forged = CommandEnvelope {
            command_key: CONFIRM.into(),
            idempotency_key: key.clone(),
            payload: proof,
        };
        assert_eq!(
            self.bus
                .dispatch(&self.ctx, forged)
                .await
                .unwrap_err()
                .status,
            403
        );
        assert_eq!(
            self.svc.prefix(self.read, &self.ctx).await?.confirmed,
            self.after
        );
        Ok(())
    }
    async fn conflicts(&mut self) -> Result {
        let cash = self.fact(0, |f| f["money"]["amount"] = json!("0.02"));
        let original = source(&cash);
        self.deliver(&cash, "QUARANTINED").await?;
        self.lot(&original, 1, 0, 0, 0).await?;
        self.db.expect(&format!("SELECT quarantine_reason_code FROM finbridge_quarantine WHERE status='OPEN' AND source_fact_ref='{original}'"), &["PAYLOAD_CONFLICT_SAME_FACT_REF"]).await?;
        let opaque = self.fact(0, |f| f["specRevision"] = json!("2027-02"));
        let mut alternate = opaque.clone();
        alternate["body"] = json!(format!("{}\n", opaque["body"].as_str().unwrap()));
        let claims = tokio::join!(
            self.command(INGEST, opaque),
            self.command(INGEST, alternate)
        );
        let (winner, stale) = match claims {
            (Ok(r), Err(e)) | (Err(e), Ok(r)) => (r, e),
            results => panic!("expected exactly one accepted prefix: {results:?}"),
        };
        assert_eq!(winner.data["outcome"], "QUARANTINED");
        assert!(stale.detail.contains("stale delivered prefix"), "{stale:?}");
        self.after += 1;
        self.version += 1;
        let replay=self.command(REPLAY,json!({"opening":winner.data["aggregateId"],"attempt":CommandReceiptId::generate()})).await?;
        assert_eq!(replay.data["outcome"], "UNKNOWN_SCHEMA_VERSION");
        let mut other = service(&self.ctx, &self.key);
        Arc::get_mut(&mut other).unwrap().source.subscriber_ref = "another-subscriber".into();
        assert!(
            other
                .inspect(self.read, &self.ctx, json!({"sourceFactRef":original}))
                .await?
                .data
                .is_null()
        );
        Ok(())
    }
    async fn deliver(&mut self, payload: &Value, outcome: &str) -> Result<String> {
        let body: Value = serde_json::from_str(payload["body"].as_str().unwrap())?;
        let cursor = body["cursorSeq"].as_str().unwrap().parse()?;
        let receipt = self.command(INGEST, payload.clone()).await?;
        assert_eq!(receipt.data["outcome"], outcome, "{body}");
        assert!(!receipt.idempotency_replayed);
        let retry = self.command(INGEST, payload.clone()).await?;
        assert!(retry.idempotency_replayed);
        assert_eq!(retry.cmd_receipt_id, receipt.cmd_receipt_id);
        assert_eq!(retry.data["outcome"], receipt.data["outcome"]);
        assert_eq!(retry.data["aggregateId"], receipt.data["aggregateId"]);
        self.after = cursor;
        self.version += 1;
        let progress = self.inspect(json!({})).await?;
        assert_eq!(progress["processed"], self.after.to_string());
        assert_eq!(progress["pending"], progress["processed"]);
        assert_eq!(progress["confirmed"], "0");
        assert_eq!(progress["effectVersion"], self.version.to_string());
        let stored=self.db.rows(&format!("SELECT signature_evidence_jcs FROM finbridge_delivery WHERE cursor_seq={cursor} AND outcome='{outcome}' AND tenant_id='{}' AND org_id='{}'",self.ctx.tenant_id,self.ctx.org_id)).await?;
        assert_eq!(stored, [canonicalize_jcs_string(payload)?]);
        Ok(receipt.data["aggregateId"].as_str().unwrap().into())
    }

    async fn post(&mut self, payload: Value, pairs: &[(&str, &str, i64)]) -> Result<String> {
        let group = self.deliver(&payload, "POSTED").await?;
        let reference = source(&payload);
        self.db.expect(&format!("SELECT payload_jcs FROM finbridge_inbox_fact WHERE source_fact_ref='{reference}' AND processing_state='POSTED_GL' AND currency='RUB' AND cursor_seq={} AND posting_group_id='{group}'",self.after), &[payload["body"].as_str().unwrap()]).await?;
        self.postings(&reference, pairs).await?;
        Ok(reference)
    }
    async fn replay_split(&mut self, reference: &str, replay: Value) -> Result {
        assert_eq!(source(&replay), reference);
        let cursor = self.after;
        let version = self.version;
        let cutoff = json!({"sourceFactRef":reference, "cursor":cursor, "effectVersion":version});
        let before = self.inspect(cutoff.clone()).await?["lines"].clone();
        let membership = format!(
            "SELECT m.posting_group_id FROM finbridge_inbox_fact f
            JOIN finbridge_fact_posting_group m USING (tenant_id,org_id,source_fact_ref)
            WHERE f.tenant_id='{}' AND f.org_id='{}' AND f.source_fact_ref='{reference}'
            AND f.cursor_seq={cursor} ORDER BY m.posting_group_id",
            self.ctx.tenant_id, self.ctx.org_id
        );
        let groups = self.db.rows(&membership).await?;
        assert_eq!(groups.len(), 2);
        assert_ne!(groups[0], groups[1]);
        let primary_sql = format!(
            "SELECT posting_group_id FROM finbridge_inbox_fact
            WHERE source_fact_ref='{reference}' AND cursor_seq={cursor}"
        );
        let primary = self.db.rows(&primary_sql).await?;
        assert_eq!(primary.len(), 1);
        assert!(groups.contains(&primary[0]));
        let mut visible: Vec<_> = before
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["posting_group_id"].as_str().unwrap())
            .collect();
        visible.sort_unstable();
        visible.dedup();
        assert_eq!(visible, groups);
        let accounting = self.accounting_state().await?;
        self.deliver(&replay, "DUPLICATE").await?;
        assert_eq!((self.after, self.version), (cursor + 1, version + 1));
        assert_eq!(self.accounting_state().await?, accounting);
        assert_eq!(self.db.rows(&primary_sql).await?, primary);
        assert_eq!(self.db.rows(&membership).await?, groups);
        assert_eq!(self.inspect(cutoff).await?["lines"], before);
        Ok(())
    }

    async fn postings(&self, reference: &str, pairs: &[(&str, &str, i64)]) -> Result {
        let sql =
            include_str!("finbridge_exposure_pairs.sql").replace("?1", &format!("'{reference}'"));
        let mut expected = Vec::new();
        for &(dr, cr, minor) in pairs {
            for (book, debit, credit) in
                [("RSBU", dr, cr), ("MGMT", management(dr), management(cr))]
            {
                expected.push(format!("{book}/{debit}/{credit}/{minor}"));
            }
        }
        expected.sort();
        let actual=self.db.rows(&format!("WITH pairs(book,dr,cr,n) AS ({sql}) SELECT book||'/'||dr||'/'||cr||'/'||n FROM pairs ORDER BY 1")).await?;
        assert_eq!(actual, expected, "journal of {reference}");
        let query = |cursor, version| json!({"sourceFactRef":reference,"cursor":cursor,"effectVersion":version});
        for (c, v) in [
            (self.after - 1, self.version),
            (self.after, self.version - 1),
        ] {
            assert_eq!(self.inspect(query(c, v)).await?["lines"], json!([]));
        }
        let page = self.inspect(query(self.after, self.version)).await?;
        let mut ids = Vec::new();
        for line in page["lines"].as_array().unwrap() {
            assert_eq!(line["cursor_seq"], self.after.to_string());
            ids.push(line["line_id"].as_str().unwrap().to_owned());
        }
        ids.sort();
        let journal=self.db.rows(&format!("SELECT l.id FROM finbridge_fact_posting_group m JOIN fin_journal_entry j ON j.org_id=m.org_id AND j.posting_group_id=m.posting_group_id JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id WHERE m.source_fact_ref='{reference}' ORDER BY l.id")).await?;
        assert_eq!(journal.len(), expected.len() * 2);
        assert_eq!(ids, journal);
        Ok(())
    }
}

fn management(account: &str) -> &str {
    match account {
        "51" => "M.CASH",
        "57.03" => "M.CASH_IN_TRANSIT",
        "62.01" | "76.02" => "M.AR",
        "62.02" => "M.ADV_IN",
        "76.09" => "M.AP",
        "76.АВ" => "M.VAT_REC",
        "68.02" => "M.VAT_PAY",
        "90.01.1" | "90.03" | "91.01" => "M.REV",
        "98.01" => "M.DEFERRED_REV",
        "91.02" => "M.OPEX",
        "007" | "000.OB" | "76.19" => account,
        _ => panic!("missing expected account {account}"),
    }
}
