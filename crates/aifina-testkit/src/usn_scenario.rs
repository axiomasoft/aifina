//! Posted source documents and shared assertions for the simplified-tax transports.
use crate::{
    document_scenario::Call,
    journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    },
};
use aifina_core::{DocumentId, JournalEntryId, OrgId, PrefixedUlid, TaxId};
use serde_json::{Value, json};
use std::fmt::Write;

/// One document line and its own sealed statutory posting.
#[derive(Clone, Debug)]
pub struct Source {
    /// Posted `doc_header.id`.
    pub doc: DocumentId,
    /// Posted `doc_line.id`.
    pub line: PrefixedUlid,
    /// Sealed statutory `fin_journal_entry.id`.
    pub entry: JournalEntryId,
}
/// Confirmed income above the exemption plus a half-paid, fully sold lot.
pub fn seed(org: &OrgId) -> Result<(String, Vec<Source>), String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let settings = json!({"taxRegimeCode":"USN","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    write!(
        sql,
        "UPDATE core_organization SET settings='{settings}' WHERE id='{org}';"
    )
    .map_err(|e| e.to_string())?;
    let root = TaxId::generate();
    let item = PrefixedUlid::generate("stk").map_err(|e| e.to_string())?;
    let attrs = json!({"rootCostLotId":root,"itemVariantId":item,"expenseCategory":"GOODS_RESALE"});
    let mut sources = Vec::new();
    for (kind, date, amount, vat) in [
        ("cash_receipt", "2026-01-05", 2_400_000_000, 0),
        ("RECEIPT", "2026-02-02", 10_000_000, 2_200_000),
        ("SUPPLIER_PAY", "2026-02-03", 6_100_000, 0),
        ("CUSTOMER_SALE", "2026-02-04", 10_000_000, 0),
        ("vat_advance_5", "2026-02-05", 10_500, 500),
        ("vat_advance_5", "2026-02-20", 27_300_000_000, 1_300_000_000),
        ("vat_advance_7", "2026-03-02", 10_700, 700),
        ("CUSTOMER_RETURN", "2026-03-03", 10_000_000, 0),
    ] {
        let doc = DocumentId::generate();
        let line = PrefixedUlid::generate("lin").map_err(|e| e.to_string())?;
        let entry = JournalEntryId::generate();
        write!(sql,"INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES ('{doc}','{org}',1000,'{kind}',1000,'{date}','DRAFT','RUB',{amount},{vat},'manual','{{}}',1);
INSERT INTO doc_line(id,org_id,created_at,document_id,line_no,qty_scaled11,product_ref,price_minor,amount_minor,tax_amount_minor,ext) VALUES ('{line}','{org}',1000,'{doc}',1,'100000000000','{item}',{amount},{amount},{vat},'{attrs}');
UPDATE doc_header SET number='{doc}',posted_at=1000,posted_by='operator',status='POSTED' WHERE org_id='{org}' AND id='{doc}';").map_err(|e|e.to_string())?;
        let mut fixture = JournalFixture::new(
            org.as_str(),
            "operator",
            entry.as_str(),
            date,
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        fixture.statutory = true;
        fixture.document = Some(doc.clone());
        fixture.amount = amount;
        sql.push_str(&fixture.sql()?.complete());
        sources.push(Source { doc, line, entry });
    }
    Ok((sql, sources))
}
/// Exercise the existing provisioning/commit commands and the new book command/view.
pub async fn exercise(
    mut write: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    sources: &[Source],
) -> Result<(), String> {
    let provision = |start| json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_5","period":"2026-Q1","start":start,"end":"2026-03-31"});
    let refused = write(Call::new(
        "tax.provision_filing_unit",
        "under-cap",
        provision("2026-01-01"),
    ))
    .await;
    assert!(
        matches!(refused,Err(ref e) if e.contains("usn_vat_exemption_automatic_below_threshold")),
        "{refused:?}"
    );
    let (unit, _) = write(Call::new(
        "tax.provision_filing_unit",
        "above-cap",
        provision("2026-02-01"),
    ))
    .await?;
    for (i, s) in sources.iter().enumerate().skip(1) {
        let (event, _) = write(Call::new(
            "tax.commit",
            &format!("usn-doc-{i}"),
            json!({"filingUnitId":unit,"sourceDocId":s.doc}),
        ))
        .await?;
        if (4..=6).contains(&i) {
            continue;
        }
        let record = Call::new(
            "tax.usn.record_lot_event",
            &format!("usn-lot-{i}"),
            json!({"filingUnitId":unit,"sourceEntryId":s.entry,"sourceLineId":s.line,"taxEventId":event}),
        );
        let (id, _) = write(record.clone()).await?;
        assert_eq!(write(record).await?, (id, true));
    }
    let rows = query(
        "tax.usn.kudir",
        json!({"filingUnitId":unit,"period":"2026-Q1"}),
    )
    .await?;
    let rows = rows.as_array().ok_or("expected book rows")?;
    assert_eq!(rows.len(), 7);
    for (cat, key, n) in [
        ("GOODS_COST_PP23", "expenseGr5", "5000000"),
        ("INPUT_VAT_PP8", "expenseGr5", "1100000"),
        ("CASH_INCOME", "incomeGr4", "10000"),
    ] {
        let row = rows.iter().find(|r| r["category"] == cat).ok_or(cat)?;
        assert_eq!(row[key], json!({"minor":n,"currency":"RUB"}));
    }
    for (category, amount) in [
        ("GOODS_COST_PP23", "-5000000"),
        ("INPUT_VAT_PP8", "-1100000"),
    ] {
        let storno = rows
            .iter()
            .find(|r| r["operationDate"] == "2026-03-03" && r["category"] == category)
            .ok_or("missing return line")?;
        assert_eq!(
            storno["expenseGr5"],
            json!({"minor":amount,"currency":"RUB"})
        );
    }
    let state = query("tax.evaluate_thresholds", json!({"asOfDate":"2026-02-05"})).await?;
    let threshold = state
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["filingUnitId"] == unit))
        .ok_or("missing cash threshold")?;
    assert_eq!(
        threshold["gross"],
        json!({"minor":"2400010000","currency":"RUB"})
    );
    assert_eq!(threshold["txCount"], 1);
    assert_eq!(threshold["vatMode"], "USN_VAT_5");
    for (date, vat_mode) in [("2026-02-28", "USN_VAT_5"), ("2026-03-01", "USN_VAT_7")] {
        let history = query("tax.evaluate_thresholds", json!({"asOfDate":date})).await?;
        assert_eq!(history[0]["vatMode"], vat_mode);
        assert_eq!(
            history[0]["gross"],
            json!({"minor":"28400010000","currency":"RUB"})
        );
    }
    let march = rows
        .iter()
        .find(|r| r["operationDate"] == "2026-03-02")
        .ok_or("missing March receipt")?;
    assert_eq!(
        march["incomeGr4"],
        json!({"minor":"10000","currency":"RUB"})
    );
    Ok(())
}

/// Additional posted sources for L26/L27 hardening.
/// `docs`: `[0]=ref7_ok, [1]=ref7_bad, [2]=exit_q2, [3]=ref22_ok, [4]=ref22_bad, [5]=osno_loss, [6]=fault_sale, [7]=extra_pay, [8]=extra_sale`.
pub struct HardeningSources {
    /// Shared lot root identifier.
    pub root: TaxId,
    /// Shared stock item variant identifier.
    pub item: PrefixedUlid,
    /// Ordered hardening source documents (see struct docs).
    pub docs: [Source; 9],
}
const FX: &str = include_str!("usn_scenario_fixtures.json");
fn fx() -> Result<Value, String> {
    serde_json::from_str(FX).map_err(|e| e.to_string())
}
/// Commit payload for `tax.commit`.
pub fn commit_payload(u: &str, d: &DocumentId) -> Value {
    json!({"filingUnitId":u,"sourceDocId":d})
}
/// Lot-event payload for `tax.usn.record_lot_event`.
pub fn lot_payload(u: &str, s: &Source, ev: &str) -> Value {
    json!({"filingUnitId":u,"sourceEntryId":s.entry,"sourceLineId":s.line,"taxEventId":ev})
}
fn c_doc(id: &str, u: &str, d: &DocumentId) -> Call {
    Call::new("tax.commit", id, commit_payload(u, d))
}
fn push_docs(
    org: &OrgId,
    sql: &mut String,
    item: &PrefixedUlid,
    attrs: &Value,
    key: &str,
) -> Result<Vec<Source>, String> {
    let data = fx()?;
    let rows = data[key].as_array().ok_or(key)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let (kind, date) = (r[0].as_str().ok_or("k")?, r[1].as_str().ok_or("d")?);
        let (amount, vat, qty) = (
            r[2].as_i64().ok_or("a")?,
            r[3].as_i64().ok_or("v")?,
            r[4].as_str().ok_or("q")?,
        );
        let (doc, entry) = (DocumentId::generate(), JournalEntryId::generate());
        let line = PrefixedUlid::generate("lin").map_err(|e| e.to_string())?;
        let _ = write!(
            sql,
            "INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES ('{doc}','{org}',1000,'{kind}',1000,'{date}','DRAFT','RUB',{amount},{vat},'manual','{{}}',1);
INSERT INTO doc_line(id,org_id,created_at,document_id,line_no,qty_scaled11,product_ref,price_minor,amount_minor,tax_amount_minor,ext) VALUES ('{line}','{org}',1000,'{doc}',1,'{qty}','{item}',{amount},{amount},{vat},'{attrs}');
UPDATE doc_header SET number='{doc}',posted_at=1000,posted_by='operator',status='POSTED' WHERE org_id='{org}' AND id='{doc}';"
        );
        let (dr, cr) = if amount < 0 {
            (RECEIVABLE_VERSION, CASH_VERSION)
        } else {
            (CASH_VERSION, RECEIVABLE_VERSION)
        };
        let mut jf = JournalFixture::new(org.as_str(), "operator", entry.as_str(), date, dr, cr);
        (jf.statutory, jf.document, jf.amount) = (true, Some(doc.clone()), amount.abs());
        sql.push_str(&jf.sql()?.complete());
        out.push(Source { doc, line, entry });
    }
    Ok(out)
}
/// Seed base scenario plus L26/L27 hardening sources.
pub fn seed_with_hardening(org: &OrgId) -> Result<(String, Vec<Source>, HardeningSources), String> {
    let (mut sql, sources) = seed(org)?;
    let g = |k| {
        sql.split(k)
            .nth(1)
            .and_then(|s| s.split('"').next())
            .ok_or(k)
    };
    let root = TaxId::parse(g("\"rootCostLotId\":\"")?).map_err(|e| e.to_string())?;
    let item = PrefixedUlid::parse(g("\"itemVariantId\":\"")?).map_err(|e| e.to_string())?;
    let a = json!({"rootCostLotId":root,"itemVariantId":item,"expenseCategory":"GOODS_RESALE"});
    let docs: [Source; 9] = push_docs(org, &mut sql, &item, &a, "hardening_docs")?
        .try_into()
        .map_err(|_| "9")?;
    Ok((sql, sources, HardeningSources { root, item, docs }))
}
/// Seed an `EXEMPT_145` org with initial receipts and separate late backdated + `USN_VAT_5` refund docs.
pub fn seed_backdated(org: &OrgId) -> Result<(String, String, [Source; 6]), String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"USN_VAT_5","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    let _ = write!(
        sql,
        "UPDATE core_organization SET settings='{st}' WHERE id='{org}';"
    );
    let item = PrefixedUlid::generate("stk").map_err(|e| e.to_string())?;
    let a = json!({});
    let mut all = push_docs(org, &mut sql, &item, &a, "backdated_init")?;
    let mut late = String::new();
    all.extend(push_docs(org, &mut late, &item, &a, "backdated_late")?);
    Ok((sql, late, all.try_into().map_err(|_| "6")?))
}
/// Active verified license seed SQL for PG19 tests running `PgCommandBus` directly.
pub fn pg_license_sql(org: &OrgId, ten: &aifina_core::TenantId) -> Result<String, String> {
    let raw = crate::license::signed_license(&crate::license::test_signing_key())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let env = aifina_core::canonicalize_jcs_string(&v["envelope"]).map_err(|e| e.to_string())?;
    let id = PrefixedUlid::generate("lic").map_err(|e| e.to_string())?;
    let bind = PrefixedUlid::generate("lob").map_err(|e| e.to_string())?;
    let (sc, sha) = (format!("scope:{org}"), "c".repeat(64));
    Ok(format!("INSERT INTO lic_state(id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) VALUES('{id}',1000,'VERIFIED_ACTIVE',1000,'{sc}','{ten}',1,'{sha}','{env}','VALID');
INSERT INTO lic_scope_state(scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) VALUES('{sc}','{id}','{ten}',1,'{sha}','{env}','VALID',1000);
INSERT INTO lic_org_scope_binding(id,org_id,scope_key,account_id,updated_at) VALUES('{bind}','{org}','{sc}','{ten}',1000);"))
}
/// SQL to open `2026-Q2` on `u2` and elect `GENERAL_22` for special-election exit tests.
pub fn q2_exit_prep_sql(org: &OrgId, u2: &str) -> String {
    let (lid, tid) = (TaxId::generate(), TaxId::generate());
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"GENERAL_22","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    format!("INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) SELECT '{lid}',org_id,filing_unit_id,'2026-Q2','2026-04-01','2026-06-30','OPEN',pack_sha256,rule_snapshot_hash FROM tax_period_lock WHERE org_id='{org}' AND filing_unit_id='{u2}' AND reporting_period='2026-Q1';
INSERT INTO tax_threshold_state(id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,gross_amount_minor,tx_count,threshold_minor,status,updated_at_ms) SELECT '{tid}',org_id,filing_unit_id,jurisdiction_id,rule_id,'2026-Q2',gross_amount_minor,0,threshold_minor,status,updated_at_ms FROM tax_threshold_state WHERE org_id='{org}' AND filing_unit_id='{u2}' AND window_key='2026-Q1';
UPDATE core_organization SET settings='{st}' WHERE id='{org}';")
}
/// Create or drop the AFTER-insert fault trigger on `ru_usn_lot_event`.
pub fn fault_sql(pg: bool, drop: bool) -> Result<String, String> {
    let key = match (pg, drop) {
        (true, false) => "pg_create",
        (true, true) => "pg_drop",
        (false, false) => "sqlite_create",
        (false, true) => "sqlite_drop",
    };
    Ok(fx()?["fault"][key].as_str().ok_or(key)?.to_owned())
}
/// Idempotent `regc_package` registration SQL for an additional signed RU pack release.
pub fn regc_package_sql(rel: &crate::tax_bundle::Release) -> Result<String, String> {
    let raw = aifina_core::canonicalize_jcs_string(&json!({"trustedRootJcs": rel.root}))
        .map_err(|e| e.to_string())?;
    let (m, id, v, d) = (
        raw.replace('\'', "''"),
        TaxId::generate(),
        &rel.version,
        &rel.digest,
    );
    Ok(format!(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) SELECT '{id}',1000,'{v}','stable','global',2,'{m}','{d}','federal_base' WHERE NOT EXISTS (SELECT 1 FROM regc_package WHERE manifest_hash='{d}');"
    ))
}
/// Validate `ru.usn.osno_catchup_isf` outbox JSON payload.
pub fn assert_catchup_outbox(payload_jcs: &str, osno_ev: &str) -> Result<(), String> {
    let ob: Value = serde_json::from_str(payload_jcs).map_err(|e| e.to_string())?;
    assert_eq!(ob["effectiveFrom"], "2026-04-01");
    assert_eq!(ob["triggerTaxEventId"], osno_ev);
    let ok = ob["supersededByUnitId"].is_string() && ob["packSha256"].is_string();
    assert!(ok && ob["ruleSnapshotHash"].is_string());
    Ok(())
}
/// Shared Dual-DB L27/backdated scenario runner over a command-write + query callback pair.
pub struct UsnRunner<W, Q>(pub W, pub Q);
impl<W, Q> UsnRunner<W, Q>
where
    W: AsyncFnMut(Call) -> Result<(String, bool), String>,
    Q: AsyncFnMut(&str, Value) -> Result<Value, String>,
{
    /// Canonical JCS snapshot of KUDIR + historical `asOfDate` threshold reads.
    pub async fn snap_jcs(&mut self, u1: &str) -> Result<[String; 3], String> {
        let j = |v: Value| aifina_core::canonicalize_jcs_string(&v).map_err(|e| e.to_string());
        let a = j((self.1)(
            "tax.usn.kudir",
            json!({"filingUnitId":u1,"period":"2026-Q1"}),
        )
        .await?)?;
        let b = j((self.1)("tax.evaluate_thresholds", json!({"asOfDate":"2026-02-05"})).await?)?;
        let c = j((self.1)("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-04"})).await?)?;
        Ok([a, b, c])
    }
    async fn th(&mut self, d: &str, g: &str, m: &str, s: &str) -> Result<Value, String> {
        let rows = (self.1)("tax.evaluate_thresholds", json!({"asOfDate":d})).await?;
        let r = rows.as_array().and_then(|a| a.first()).ok_or(d)?;
        assert_eq!(r["gross"], json!({"minor":g,"currency":"RUB"}), "{d}");
        assert_eq!(r["vatMode"], m, "{d}");
        if !s.is_empty() {
            assert_eq!(r["status"], s, "{d}");
        }
        Ok(r.clone())
    }
    async fn th_list(&mut self, key: &str) -> Result<(), String> {
        let data = fx()?;
        for r in data[key].as_array().ok_or(key)? {
            let s = |i| r[i].as_str().ok_or("s");
            self.th(s(0)?, s(1)?, s(2)?, s(3)?).await?;
        }
        Ok(())
    }
    async fn storno(&mut self, u: &str, per: &str, dt: &str) -> Result<(), String> {
        let k = (self.1)("tax.usn.kudir", json!({"filingUnitId":u,"period":per})).await?;
        let hit = |r: &Value| {
            r["operationDate"] == dt
                && r["category"] == "REFUND_INCOME_STORNO"
                && r["incomeGr4"]["minor"] == "-10000"
        };
        assert!(k.as_array().ok_or("arr")?.iter().any(hit), "{dt}");
        Ok(())
    }
    /// Shared L27 part 1: supersession + `USN_VAT_7` cash refund & wrong-VAT refusal.
    pub async fn l27_refund(
        &mut self,
        h: &HardeningSources,
    ) -> Result<(String, String, String), String> {
        let feb = self
            .th("2026-02-28", "28400010000", "USN_VAT_5", "")
            .await?;
        let mar = self
            .th("2026-03-01", "28400010000", "USN_VAT_7", "")
            .await?;
        let u1 = feb["filingUnitId"].as_str().ok_or("u1")?.to_owned();
        let u2 = mar["filingUnitId"].as_str().ok_or("u2")?.to_owned();
        assert_ne!(u1, u2);
        assert!(
            (self.0)(c_doc("l27-ref7-bad", &u1, &h.docs[1].doc))
                .await
                .is_err()
        );
        let (ref_ev, _) = (self.0)(c_doc("l27-ref7-ok", &u1, &h.docs[0].doc)).await?;
        self.storno(&u1, "2026-Q1", "2026-03-04").await?;
        self.th("2026-03-04", "28400010000", "USN_VAT_7", "")
            .await?;
        Ok((u1, u2, ref_ev))
    }
    /// Shared L27 part 2: 12Q/4Q lock exit + `GENERAL_22` refund & wrong-VAT refusal + OSNO loss.
    pub async fn l27_exit_osno(
        &mut self,
        u1: &str,
        h: &HardeningSources,
    ) -> Result<String, String> {
        let d_ex = &h.docs[2].doc;
        let q6 = json!({"filingUnitId":u1,"sourceDocId":d_ex,"completedSpecialQuarters":6,"firstSpecialElection":true,"exitWindowUsed":false});
        assert!(
            matches!((self.0)(Call::new("tax.commit", "l27-q6", q6)).await, Err(ref e) if e.contains("usn_special_vat_lock_12q"))
        );
        let q4 = json!({"filingUnitId":u1,"sourceDocId":d_ex,"completedSpecialQuarters":4,"firstSpecialElection":true,"exitWindowUsed":false});
        (self.0)(Call::new("tax.commit", "l27-q4", q4)).await?;
        self.th("2026-04-01", "28400020000", "GENERAL_22", "")
            .await?;
        self.th("2026-03-15", "28400010000", "USN_VAT_7", "")
            .await?;
        assert!(
            (self.0)(c_doc("l27-ref22-bad", u1, &h.docs[4].doc))
                .await
                .is_err()
        );
        (self.0)(c_doc("l27-ref22-ok", u1, &h.docs[3].doc)).await?;
        self.storno(u1, "2026-Q2", "2026-04-02").await?;
        self.th("2026-04-02", "28400010000", "GENERAL_22", "")
            .await?;
        let oc = c_doc("l27-osno", u1, &h.docs[5].doc);
        let (ev, _) = (self.0)(oc.clone()).await?;
        assert_eq!((self.0)(oc).await?, (ev.clone(), true));
        Ok(ev)
    }
    /// Shared backdated part 1: provision `EXEMPT_145` unit and commit initial two docs.
    pub async fn backdated_start(
        &mut self,
        bdocs: &[Source; 6],
    ) -> Result<(String, String), String> {
        let bp = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_exempt","period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"});
        let (bu, _) = (self.0)(Call::new("tax.provision_filing_unit", "b-u", bp)).await?;
        (self.0)(c_doc("b-0", &bu, &bdocs[0].doc)).await?;
        let (be1, _) = (self.0)(c_doc("b-1", &bu, &bdocs[1].doc)).await?;
        Ok((bu, be1))
    }
    /// Shared backdated part 2: backdated crossing, 2nd post-supersession commit, historical income, `USN_VAT_5` refund.
    pub async fn backdated_finish(&mut self, bu: &str, bdocs: &[Source; 6]) -> Result<(), String> {
        (self.0)(c_doc("b-2", bu, &bdocs[2].doc)).await?;
        self.th_list("backdated_checks_1").await?;
        (self.0)(c_doc("b-3", bu, &bdocs[3].doc)).await?;
        self.th_list("backdated_checks_2").await?;
        assert!(
            (self.0)(c_doc("b-ref5-bad", bu, &bdocs[5].doc))
                .await
                .is_err()
        );
        (self.0)(c_doc("b-ref5-ok", bu, &bdocs[4].doc)).await?;
        self.storno(bu, "2026-Q1", "2026-03-06").await?;
        self.th("2026-03-06", "2150090000", "USN_VAT_5", "BELOW")
            .await?;
        Ok(())
    }
}
