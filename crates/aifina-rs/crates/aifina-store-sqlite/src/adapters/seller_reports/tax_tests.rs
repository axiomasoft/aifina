//! Smoke tests for seller tax posting, stock 45.01 write-off, payout replay, and monthly UPD close.
use super::*;
use crate::adapters::{journal, settlement, tax};
use crate::local_vault_cas_adapter::LocalVaultCasAdapter;
use aifina_config_marketplaces::report::{Report, fingerprint, retain_source};
use aifina_core::*;
use aifina_pack_ru_connector::release_candidate::prepare_release;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use rusqlite::{Connection, TransactionBehavior, params};
use sha2::{Digest, Sha256};
use std::{io::Write, sync::Mutex};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const DAY: &str = "2026-04-10";
const NOW: i64 = 1_775_779_200_000;

struct Writer(Mutex<Connection>);
impl Writer {
    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut c = self.0.lock().map_err(invalid)?;
        f(&mut c)
    }
}
impl CommandBus for Writer {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            self.with(|db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(invalid)?;
                let raw = tax::command(
                    &tx,
                    ctx,
                    &cmd.command_key,
                    &cmd.payload,
                    &cmd.idempotency_key,
                    NOW,
                )?;
                tx.commit().map_err(invalid)?;
                Ok(CommandReceipt {
                    cmd_receipt_id: ctx.correlation_id.clone(),
                    status_code: 200,
                    data: serde_json::from_str(&raw).map_err(invalid)?,
                    idempotency_replayed: false,
                })
            })
        })
    }
}
impl SemanticQuery for Writer {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage>> {
        Box::pin(async move { self.with(|db| tax::query(db, ctx, &q.view_key, &q.filters, NOW)) })
    }
}

struct TaxFixture {
    writer: Writer,
    ctx: TenantCtx,
    cab: PrefixedUlid,
    contract: PrefixedUlid,
    unit: TaxId,
    variant: PrefixedUlid,
    key: SigningKey,
    cas: LocalVaultCasAdapter,
    _dir: tempfile::TempDir,
}

struct SignedPackZip {
    bytes: Vec<u8>,
    manifest: Vec<u8>,
    sig: Vec<u8>,
    data_jcs: String,
    sha256: String,
}

fn signed_zip(signer: &SigningKey, signed: bool) -> Test<SignedPackZip> {
    let rel = prepare_release("2026.10.0", vec![])?;
    let sig = if signed {
        signer.sign(&rel.manifest).to_bytes().to_vec()
    } else {
        vec![]
    };
    let data_jcs = canonicalize_jcs_string(&rel.parse()?.1)?;
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (p, b) in &rel.files {
        zip.start_file(p, opts)?;
        zip.write_all(b)?;
    }
    for (n, b) in [
        ("manifest.jcs.json", &rel.manifest),
        ("manifest.jcs.sig", &sig),
    ] {
        zip.start_file(n, opts)?;
        zip.write_all(b)?;
    }
    let bytes = zip.finish()?.into_inner();
    let sha256 = hex::encode(Sha256::digest(&bytes));
    Ok(SignedPackZip {
        bytes,
        manifest: rel.manifest,
        sig,
        data_jcs,
        sha256,
    })
}

impl TaxFixture {
    fn new(signed_pack: bool) -> Test<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        db.execute_batch(include_str!(
            "../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        journal::apply_journal_migration(&db)?;
        settlement::apply_settlement_migration(&db)?;
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
        };
        let (org, ten) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
        let (cab, contract, party) = (
            PrefixedUlid::generate("cab")?,
            PrefixedUlid::generate("ctr")?,
            PartyId::generate(),
        );
        let (wh, item_id, variant) = (
            PrefixedUlid::generate("cst")?,
            PrefixedUlid::generate("cst")?,
            PrefixedUlid::generate("cst")?,
        );
        let (key, pub_s) = (
            aifina_testkit::license::test_signing_key(),
            SigningKey::from_bytes(&[9u8; 32]),
        );
        let SignedPackZip {
            bytes: pbytes,
            manifest: mf,
            sig,
            data_jcs: djcs,
            sha256: psha,
        } = signed_zip(&pub_s, signed_pack)?;
        let (jur, pkg, pid, rid, unit) = (
            TaxId::generate(),
            PrefixedUlid::generate("pkg")?,
            TaxId::generate(),
            TaxId::generate(),
            TaxId::generate(),
        );
        let vk = STANDARD.encode(key.verifying_key().as_bytes());
        let trust = canonicalize_jcs_string(
            &json!({"verifyingKeyHex": hex::encode(pub_s.verifying_key().to_bytes())}),
        )?;
        let vjson = json!({"itemId": item_id}).to_string();
        db.execute_batch(&format!(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{ten}',1,'Co','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');
             INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','{party}',1,'org','MP','mp','{{}}',1,0,'/');
             INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{org}','{contract}',1,'{party}','MP-1','2026-01-01','RUB',1);
             INSERT INTO cst_record(org_id,id,entity_key,data_json,created_at,updated_at,is_sandbox) VALUES('{org}','{wh}','warehouse','{{}}',1,1,0),('{org}','{item_id}','item','{{}}',1,1,0),('{org}','{variant}','item_variant','{vjson}',1,1,0);
             INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier,fbo_warehouse_id) VALUES('{org}','{cab}','WB','c1','vault:c','{vk}','{contract}','7721546864','{wh}');
             INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','RU','COUNTRY','RU','RUB','2020-01-01');
             INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{pkg}',1,'2026.10.0','stable','ru',2,'{{}}','{psha}','federal_base');"
        ))?;
        for code in [
            "51", "76.09", "90.01.1", "90.03", "68.02", "44.01", "60.01", "91.02", "90.02.1",
            "45.01", "19.04", "62.01", "91.01", "94", "76.02",
        ] {
            let (aid, avid) = (AccountId::generate(), PrefixedUlid::generate("acv")?);
            db.execute_batch(&format!(
                "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES('{org}','{aid}',1,'{code}','SHARED','active_passive','RUB','2026-01-01');
                 INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,is_tax_tracked_nu,name_i18n,parent_path,valid_from,recorded_at) VALUES('{org}','{avid}',1,'{aid}','{code}','balance','active_passive',1,1,'{{}}','/','2026-01-01',1);"
            ))?;
        }
        db.execute("INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
            VALUES(?1,?2,?3,'pack.ru.vat.2026',?4,'2026.10.0',?5,?6,'ACTIVE',1,1,?7,?8,?9,?10,?11)",
            params![pid.as_str(), ten, org, jur.as_str(), psha, STANDARD.encode(&sig), pkg.as_str(), std::str::from_utf8(&mf)?, djcs, pbytes, trust])?;
        let (acc45, mov, lot, basis): (String, _, _, _) = (
            db.query_row(
                "SELECT id FROM fin_account WHERE org_id=?1 AND code='45.01'",
                [org],
                |r| r.get(0),
            )?,
            PrefixedUlid::generate("mov")?,
            StockId::generate(),
            DocumentId::generate(),
        );
        let (lock_id, h1, h2) = (TaxId::generate(), "a".repeat(64), "b".repeat(64));
        db.execute_batch(&format!(
            "INSERT INTO tax_regime(id,created_at,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,code,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES('{rid}',1,'{{}}','[]','[]','{org}','{pid}','{jur}','ru_osno_vat_22','OSNO','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2026-01-01',1,'{{}}');
             INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES('{unit}','{ten}','{org}','{jur}','{rid}','RUB',2,'2026-01-01',1,'rsbu');
             INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) VALUES('{lock_id}','{org}','{unit}','2026-Q2','2026-04-01','2026-06-30','OPEN','{h1}','{h2}');
             INSERT INTO inv_stock_movement(org_id,item_id,item_variant_id,warehouse_id,custody,id,basis_id,qty_micro) VALUES('{org}','{item_id}','{variant}','{wh}','IN_TRANSIT_AGENT','{mov}','{basis}',1000000);
             INSERT INTO inv_cost_lot_state(org_id,item_id,item_variant_id,warehouse_id,custody,id,account_id,currency,method,movement_id,root_lot_id,lot_seq,orig_acquisition_date,orig_qty_micro,orig_cost_minor,orig_reserve_minor,remaining_qty_micro,remaining_cost_minor,remaining_reserve_minor) VALUES('{org}','{item_id}','{variant}','{wh}','IN_TRANSIT_AGENT','{lot}','{acc45}','RUB','FIFO','{mov}','{lot}',1,'2026-04-01',1000000,30000000,0,1000000,30000000,0);
             COMMIT;"
        ))?;
        let dir = tempfile::tempdir()?;
        let cas = LocalVaultCasAdapter::new(dir.path(), [7; 32].into())?;
        Ok(Self {
            writer: Writer(Mutex::new(db)),
            ctx,
            cab,
            contract,
            unit,
            variant,
            key,
            cas,
            _dir: dir,
        })
    }

    async fn stage(
        &self,
        ext_id: &str,
        day: &str,
        ctrl: i64,
        lines: Vec<(Vec<String>, ReportLine)>,
    ) -> Test<DocumentId> {
        let doc = DocumentId::generate();
        self.writer.with(|db| {
            db.execute("INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1,'SELLER_REPORT',1,?3,?4,'DRAFT','RUB',?5,0,'IMPORT','{}',1)",
                params![self.ctx.org_id.as_str(), doc.as_str(), day, self.contract.as_str(), ctrl]).map_err(invalid)?;
            Ok(())
        })?;
        let (date, m) = (BusinessDate::parse(day)?, |n| {
            WireMoney::new(n, CurrencyCode::RUB)
        });
        let period = DateRange::new(date, date)?;
        let report = Report {
            default_segment: None,
            id: ext_id.into(),
            dates: period,
            controls: Controls {
                for_pay: m(ctrl),
                bank_payout: m(ctrl),
            },
        };
        let (identities, rep_lines): (Vec<_>, Vec<_>) = lines.into_iter().unzip();
        let bytes = canonicalize_jcs_bytes(&(ext_id, ctrl, &rep_lines))?;
        let stored = retain_source(
            &self.cas,
            &self.ctx.org_id,
            &bytes,
            "application/json",
            jiff::Timestamp::from_millisecond(NOW)?,
        )
        .await?;
        let source = SourcePage {
            custody_sha256: stored.sha256_hex.clone(),
            document_id: doc.clone(),
            period,
            payout_due_on: date,
            identities,
            previous_next_cursor: None,
            retention_code: None,
        };
        let bus = SourcePageBus {
            writer: &self.writer,
            custody: &self.cas,
            signer: &self.key,
            source: &source,
        };
        report
            .stage(
                &bus,
                &self.ctx,
                &self.cab,
                &stored,
                ("p1", None),
                &rep_lines,
            )
            .await?;
        Ok(doc)
    }

    async fn cmd(&self, key: &str, ext_id: &str, mut body: Value, idem: &str) -> Result<Value> {
        (body["cabinetId"], body["externalReportId"]) = (json!(self.cab), json!(ext_id));
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        Ok(self
            .writer
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: key.into(),
                    idempotency_key: idem.into(),
                    payload: body,
                },
            )
            .await?
            .data)
    }

    fn q_i64(&self, sql: &str) -> Test<i64> {
        Ok(self.writer.with(|db| {
            db.query_row(sql, [self.ctx.org_id.as_str()], |r| r.get(0))
                .map_err(invalid)
        })?)
    }
}

#[tokio::test]
async fn report_then_payout() -> Test {
    let (f, m) = (TaxFixture::new(true)?, |n| {
        WireMoney::new(n, CurrencyCode::RUB)
    });
    let fp = |k| fingerprint(&f.ctx.org_id, "WB", &["r1", k]);
    let (fs, fc, fpen) = (fp("s")?, fp("c")?, fp("p")?);
    let lines = vec![
        (
            vec!["r1".into(), "s".into()],
            serde_json::from_value(
                json!({"fingerprint":fs,"operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":m(61_000_000),"buyerPaid":m(61_000_000),"economicDate":DAY,"vatRateCode":"22/122"}),
            )?,
        ),
        (
            vec!["r1".into(), "c".into()],
            serde_json::from_value(
                json!({"fingerprint":fc,"operation":"COMMISSION","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-5_000_000),"reward":m(5_000_000)}),
            )?,
        ),
        (
            vec!["r1".into(), "p".into()],
            serde_json::from_value(
                json!({"fingerprint":fpen,"operation":"PENALTY","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-1_000_000)}),
            )?,
        ),
    ];
    let doc = f.stage("wb-r1", DAY, 55_000_000, lines).await?;
    let res = f.cmd(POST, "wb-r1", json!({"filingUnitId":f.unit,"wbNettingPeriod":"REPORT_WEEKLY","stockItems":{&fs:{"itemVariantId":f.variant}}}), "post-r1").await?;
    assert_eq!(res["postingStatus"], "POSTED");
    assert_eq!(
        f.q_i64(
            "SELECT sales_gross_minor FROM ru_vat_sales_book WHERE org_id=?1 AND kvo_code='26'"
        )?,
        61_000_000
    );
    assert_eq!(
        f.q_i64("SELECT vat_22_minor FROM ru_vat_sales_book WHERE org_id=?1 AND kvo_code='26'")?,
        11_000_000
    );
    assert_eq!(f.q_i64("SELECT l.nu_amount_minor FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='91.02' AND l.side='debit'")?, 0);
    assert_eq!(f.q_i64("SELECT l.amount_minor FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='45.01' AND l.side='credit'")?, 30_000_000);
    assert_eq!(
        f.q_i64("SELECT SUM(remaining_qty_micro) FROM inv_cost_lot_state WHERE org_id=?1")?,
        0
    );
    let (v51, v76): (String, String) = f.writer.with(|db| {
        Ok((
            db.query_row(
                "SELECT id FROM fin_account_version WHERE org_id=?1 AND code='51'",
                [f.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .map_err(invalid)?,
            db.query_row(
                "SELECT id FROM fin_account_version WHERE org_id=?1 AND code='76.09'",
                [f.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .map_err(invalid)?,
        ))
    })?;
    let bank_e = f.writer.with(|db| {
        let eid = JournalEntryId::generate();
        let mut fx = aifina_testkit::journal_fixture::JournalFixture::new(
            f.ctx.org_id.as_str(),
            f.ctx.actor_id.as_str(),
            eid.as_str(),
            DAY,
            &v51,
            &v76,
        );
        (fx.document, fx.statutory, fx.amount) = (Some(doc.clone()), true, 55_000_000);
        let mut p = fx.posting().map_err(invalid)?;
        for e in &mut p.entries {
            e.lines[1].leg.hot_slots.contract_id = Some(f.contract.clone());
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(invalid)?;
        let raw = journal::dispatch(
            &tx,
            &f.ctx,
            "ledger.post_manual_memo",
            &json!(p),
            "bank-55",
            NOW,
        )?
        .ok_or_else(|| invalid("bank"))?;
        tx.commit().map_err(invalid)?;
        Ok(
            serde_json::from_str::<Value>(&raw).map_err(invalid)?["entryId"]
                .as_str()
                .ok_or_else(|| invalid("id"))?
                .to_owned(),
        )
    })?;
    let row_id = PrefixedUlid::generate("bnk")?;
    f.writer.with(|db| {
        let (org, c, a, imp) = (f.ctx.org_id.as_str(), PrefixedUlid::generate("bnk").map_err(invalid)?, PrefixedUlid::generate("acc").map_err(invalid)?, PrefixedUlid::generate("imp").map_err(invalid)?);
        let (h1, h2) = ("c".repeat(64), "d".repeat(64));
        db.execute_batch(&format!(
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','{c}','bank','vault:b');
             INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','{a}','{c}','00000000000000000000','000000000','RUB');
             INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','{imp}','{a}','{h1}','{DAY}','{DAY}');
             INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,journal_entry_id,counterparty_name,counterparty_inn,purpose) VALUES('{org}','{row_id}','{a}','{imp}','{DAY}',55000000,'RUB',1,0,'{h2}',0,'p1','POSTED_SETTLED','{bank_e}','WB','7721546864','Payout');"
        )).map_err(invalid)
    })?;
    let counts = || {
        Ok::<_, Box<dyn std::error::Error>>((
            f.q_i64("SELECT count(*) FROM tax_ledger_entry WHERE org_id=?1")?,
            f.q_i64("SELECT count(*) FROM inv_stock_movement WHERE org_id=?1")?,
            f.q_i64("SELECT count(*) FROM fin_posting_group WHERE org_id=?1")?,
        ))
    };
    let before = counts()?;
    for k in ["pay-1", "pay-2"] {
        f.cmd(PAYOUT, "wb-r1", json!({"bankStatementRowId": row_id}), k)
            .await?;
    }
    let view = f
        .writer
        .execute(
            &f.ctx,
            QueryRequest {
                view_key: GET.into(),
                filters: json!({"cabinetId":f.cab,"externalReportId":"wb-r1"}),
                limit: 10,
                cursor: None,
            },
        )
        .await?
        .data;
    assert_eq!(view["payout"]["status"], "MATCHED_ZERO_DELTA");
    assert_eq!(
        (
            view["payout"]["settled"]["minor"].as_str(),
            view["payout"]["residual"]["minor"].as_str()
        ),
        (Some("55000000"), Some("0"))
    );
    assert_eq!(before, counts()?);
    Ok(())
}

#[tokio::test]
async fn monthly_close_replay() -> Test {
    let m = |n| WireMoney::new(n, CurrencyCode::RUB);
    let bad = TaxFixture::new(false)?;
    let fp0 = fingerprint(&bad.ctx.org_id, "WB", &["u1", "w1"])?;
    bad.stage("u1", "2026-04-07", 6_100_000, vec![(vec!["u1".into(), "w1".into()], serde_json::from_value(json!({"fingerprint":fp0,"operation":"MP_REWARD_NEGATIVE_COMP","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(6_100_000),"reward":m(-6_100_000)}))?)]).await?;
    assert!(bad.cmd(POST, "u1", json!({"filingUnitId":bad.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":false,"rateWeights":{"22/122":m(61_000_000)}}}), "u-post").await.is_err());

    let f = TaxFixture::new(true)?;
    let (fp1, fp2) = (
        fingerprint(&f.ctx.org_id, "WB", &["w1", "rw"])?,
        fingerprint(&f.ctx.org_id, "WB", &["w2", "rw"])?,
    );
    f.stage("wb-w1", "2026-04-07", 6_100_000, vec![(vec!["w1".into(), "rw".into()], serde_json::from_value(json!({"fingerprint":fp1,"operation":"MP_REWARD_NEGATIVE_COMP","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(6_100_000),"reward":m(-6_100_000)}))?)]).await?;
    f.cmd(POST, "wb-w1", json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":false,"rateWeights":{"22/122":m(61_000_000)}}}), "w1-post").await?;
    f.stage("wb-w2", "2026-04-30", -9_000_000, vec![(vec!["w2".into(), "rw".into()], serde_json::from_value(json!({"fingerprint":fp2,"operation":"COMMISSION","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-9_000_000),"reward":m(9_000_000)}))?)]).await?;
    let close = json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":true,"documentRef":"UPD-2026-04","rateWeights":{"22/122":m(61_000_000)}}});
    f.cmd(POST, "wb-w2", close.clone(), "w2-close-1").await?;
    let snap = || {
        Ok::<_, Box<dyn std::error::Error>>((
        f.q_i64("SELECT count(*) FROM fin_journal_entry WHERE org_id=?1 AND book_code='RSBU' AND is_red_storno=1")?,
        f.q_i64("SELECT count(*) FROM tax_event WHERE org_id=?1")?,
        f.q_i64("SELECT SUM(sales_gross_minor) FROM ru_vat_sales_book WHERE org_id=?1")?,
        f.q_i64("SELECT SUM(vat_22_minor) FROM ru_vat_sales_book WHERE org_id=?1")?,
        f.q_i64("SELECT upd_expense_minor FROM mkt_reward_netting_period WHERE org_id=?1 AND upd_period_key='2026-04'")?,
        f.q_i64("SELECT SUM(l.amount_minor) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='44.01' AND l.side='debit'")?,
    ))
    };
    assert_eq!(snap()?, (1, 2, 0, 0, 2_900_000, 2_900_000));
    f.cmd(POST, "wb-w2", close, "w2-close-2").await?;
    assert_eq!(snap()?, (1, 2, 0, 0, 2_900_000, 2_900_000));
    let Err(err) = f.cmd(POST, "wb-w2", json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":true,"documentRef":"UPD-2026-04-ALT","rateWeights":{"22/122":m(61_000_000)}}}), "w2-close-3").await else {
        return Err("expected 409 conflict".into());
    };
    assert_eq!(err.status, 409);
    Ok(())
}
