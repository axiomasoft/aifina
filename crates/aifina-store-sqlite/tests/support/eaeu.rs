//! Shared SQLite STRICT fixture for seller compliance filings.
use super::store::adapters::{journal, tax};
use super::store::engines::tks::approval::ABILITY;
use aifina_authz::TrustedMfaEvidence;
use aifina_config_marketplaces::report::fingerprint;
use aifina_config_marketplaces::{invalid, report::ReportLine};
use aifina_core::*;
use aifina_ports::HumanActorProof;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
#[path = "../../../aifina-api/tests/export_compliance_restart/signed.rs"]
mod signed;

type Result<T> = std::result::Result<T, ProblemDetails>;
pub(super) type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const DAY: &str = "2026-05-18";
const NOW: i64 = 1_780_000_100_000;

pub(super) struct Fx {
    pub(super) db: Connection,
    pub(super) ctx: TenantCtx,
    pub(super) cab: PrefixedUlid,
    pub(super) ctr: PrefixedUlid,
}
impl Fx {
    pub(super) fn new() -> Test<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let base_sql =
            include_str!("../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql");
        db.execute_batch(base_sql)?;
        db.execute_batch(include_str!("../../sql/sys_outbox.sql"))?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        journal::apply_journal_migration(&db)?;
        let ctx_v = json!({"orgId":OrgId::generate(),"tenantId":TenantId::generate(),"actorId":ActorId::generate(),"actorKind":"human","sessionId":SessionId::generate(),"activeRoleId":"standalone_owner","visibleDirectionIds":"*","readSensitive":true,"correlationId":CommandReceiptId::generate(),"policyEpoch":1,"staffEpoch":1});
        let ctx: TenantCtx = serde_json::from_value(ctx_v)?;
        let (org, ten) = (ctx.org_id.as_str(), ctx.tenant_id.as_str());
        let (cab, ctr) = (
            PrefixedUlid::generate("cab")?,
            PrefixedUlid::generate("ctr")?,
        );
        let (party, jur) = (PartyId::generate(), TaxId::generate());
        let (pkg, pid) = (PrefixedUlid::generate("pkg")?, TaxId::generate());
        let src = PrefixedUlid::generate("law")?;
        // The expiry command reopens the signed ZIP. The default filing has
        // recalculated VAT but no outstanding principal on the first day.
        let mut schedule = signed::schedule();
        schedule["segments"][0]["outstanding"] = json!({"minor":"0","currency":"RUB"});
        let pack = signed::release(Some(schedule))?;
        db.execute_batch(&format!(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{ten}',1,'OOO EAEU Seller','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}');
             INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{org}','{party}',1,'org','MP','mp','{{}}',1,0,'/');
             INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active) VALUES('{org}','{ctr}',1,'{party}','MP-1','2026-01-01','RUB',1);
             INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier) VALUES('{org}','{cab}','WB','c1','vault:c','vk','{ctr}','7707083893');
             INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','RU','COUNTRY','RU','RUB','2020-01-01');"
        ))?;
        db.execute(
            "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
             VALUES(?1,1,'2026.10.0','stable','ru',2,?2,?3,'federal_base')",
            params![pkg.as_str(),pack.publisher,pack.digest],
        )?;
        db.execute(
            "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,activated_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs,module_bytes)
             VALUES(?1,?2,?3,'pack.ru.vat.2026',?4,'2026.10.0',?5,?6,'ACTIVE',1,1,?7,?8,?9,?10,'{}',?11)",
            params![pid.as_str(), ten, org, jur.as_str(), pack.digest, pack.signature, pkg.as_str(),pack.manifest, pack.data, pack.bytes, pack.module],
        )?;
        let csql = "INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES(?1,?2,1,'2026-01-01',1,?3,?4,2026,?5)";
        let src_s = src.as_str();
        for day in 1..=30i8 {
            let k = match day {
                6 | 7 | 12 | 13 | 14 | 20 | 21 | 27 | 28 => "HOLIDAY",
                11 => "SHORTENED",
                _ => "WORKING",
            };
            let cid = PrefixedUlid::generate("cal")?;
            let cd = BusinessDate::new(2026, 6, day)?.to_string();
            db.execute(csql, params![cid.as_str(), jur.as_str(), cd, k, src_s])?;
        }
        db.execute_batch("COMMIT")?;
        Ok(Self { db, ctx, cab, ctr })
    }
    pub(super) fn seed(&mut self, ext: &str, items: &[(&str, &str, i64, &str, Value)]) -> Test {
        let org = self.ctx.org_id.as_str();
        let ctrl: i64 = items.iter().map(|x| x.2).sum();
        let (doc, rpt) = (DocumentId::generate(), PrefixedUlid::generate("rpt")?);
        let (d_s, r_s, c_s) = (doc.as_str(), rpt.as_str(), self.cab.as_str());
        let dsql = "INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1,'SELLER_REPORT',1,?3,?4,'DRAFT','RUB',?5,0,'IMPORT','{}',1)";
        self.db
            .execute(dsql, params![org, d_s, DAY, self.ctr.as_str(), ctrl])?;
        let rsql = "INSERT INTO mkt_seller_report(org_id,id,seller_cabinet_id,external_report_id,document_id,period_start,period_end,payout_due_on,currency,control_for_pay_minor,bank_payout_minor,calculated_lines_net_minor,reconciliation_delta_minor,posting_status,custody_ref,page_cursor,batch_index,page_acknowledged,complete) VALUES(?1,?2,?3,?4,?5,?6,?6,?6,'RUB',?7,?7,?7,0,'INGESTED','vault://sha256/0','p1',0,1,1)";
        self.db
            .execute(rsql, params![org, r_s, c_s, ext, d_s, DAY, ctrl])?;
        let lsql = "INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,op_kind,qty_micro,net_for_pay_minor,buyer_segment,economic_date,economic_facts_jcs) VALUES(?1,?2,?3,?4,?5,'SALE',1000000,?6,?7,?8,?9)";
        for (id, seg, net, eco, extra) in items {
            let fp = fingerprint(&self.ctx.org_id, "WB", &[id])?;
            let mut o = json!({"fingerprint":fp,"operation":"SALE","buyerSegment":seg,"qtyMicro":"1000000","netForPay":WireMoney::new(*net,CurrencyCode::RUB),"economicDate":eco});
            if let Some(m) = extra.as_object() {
                for (k, v) in m {
                    o[k] = v.clone();
                }
            }
            let facts = canonicalize_jcs_string(&serde_json::from_value::<ReportLine>(o)?)?;
            let lid = PrefixedUlid::generate("lin")?;
            let ls = lid.as_str();
            self.db
                .execute(lsql, params![org, ls, c_s, r_s, fp, net, seg, eco, facts])?;
        }
        Ok(())
    }
    pub(super) fn cmd(&mut self, key: &str, payload: Value) -> Result<Value> {
        let mut c = self.ctx.clone();
        c.correlation_id = CommandReceiptId::generate();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(invalid)?;
        let raw = tax::command(&tx, &c, key, &payload, c.correlation_id.as_str(), NOW)?;
        tx.commit().map_err(invalid)?;
        serde_json::from_str(&raw).map_err(invalid)
    }
    pub(super) fn get(&self, ext: &str) -> Test<Value> {
        let f = json!({"cabinetId":self.cab,"externalReportId":ext});
        Ok(tax::query(&self.db, &self.ctx, "sellers.report.get", &f, NOW)?.data)
    }
    pub(super) fn count(&self, tbl: &str) -> Test<i64> {
        let sql = format!("SELECT COUNT(*) FROM {tbl} WHERE org_id=?1");
        Ok(self
            .db
            .query_row(&sql, [self.ctx.org_id.as_str()], |r| r.get(0))?)
    }
    pub(super) fn outbox(&self, topic: &str) -> Test<Vec<String>> {
        let mut s = self
            .db
            .prepare("SELECT payload_jcs FROM sys_outbox WHERE org_id=?1 AND topic=?2")?;
        let it = s.query_map(params![self.ctx.org_id.as_str(), topic], |r| r.get(0))?;
        Ok(it.collect::<std::result::Result<_, _>>()?)
    }
    pub(super) fn approval(&self) -> Test<(HumanActorProof, TrustedMfaEvidence)> {
        let s = NOW / 1_000 - 30;
        let p_v = json!({"actorUserId":self.ctx.actor_id,"sessionId":self.ctx.session_id,"proofToken":"sig","issuedAtEpochSeconds":s,"maxAgeSeconds":120});
        let e_v = json!({"actorUserId":self.ctx.actor_id,"sessionId":self.ctx.session_id,"factorKind":"webauthn_passkey","verified":true,"issuedAtEpochSeconds":s,"boundOperation":ABILITY});
        Ok((serde_json::from_value(p_v)?, serde_json::from_value(e_v)?))
    }
}
