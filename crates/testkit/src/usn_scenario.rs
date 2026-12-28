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

type R<T = ()> = Result<T, String>;
/// Hardening documents and shared lot identifiers.
pub struct HardeningSources {
    /// Shared lot root ID.
    pub root: TaxId,
    /// Shared item variant ID.
    pub item: PrefixedUlid,
    /// Hardening posted documents.
    pub docs: [Source; 10],
}
const FX: &str = include_str!("usn_scenario_fixtures.json");
fn s_err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn fx() -> R<Value> {
    serde_json::from_str(FX).map_err(s_err)
}
/// Reads a named string list from the USN scenario fixture JSON.
pub fn list(k: &str) -> R<Vec<String>> {
    let f = |v: &Value| v.as_str().map(str::to_owned).ok_or_else(|| k.into());
    fx()?[k].as_array().ok_or(k)?.iter().map(f).collect()
}
/// Reads a named SQL template from the USN scenario fixture JSON.
pub fn sql_tpl(k: &str) -> R<String> {
    Ok(fx()?["sql"][k].as_str().ok_or(k)?.into())
}
fn sub(k: &str, vs: &[&str]) -> R<String> {
    let f = |s: String, (i, v): (usize, &&str)| s.replace(&format!("{{{i}}}"), v);
    Ok(vs.iter().enumerate().fold(sql_tpl(k)?, f))
}
/// Builds a `tax.commit` payload for one source document.
pub fn commit_payload(u: &str, d: &DocumentId) -> Value {
    json!({"filingUnitId":u,"sourceDocId":d})
}
/// Builds a `tax.usn.record_lot_event` payload for one source line.
pub fn lot_payload(u: &str, s: &Source, ev: &str) -> Value {
    json!({"filingUnitId":u,"sourceEntryId":s.entry,"sourceLineId":s.line,"taxEventId":ev})
}
fn push_docs(org: &OrgId, sql: &mut String, item: &str, a: &Value, k: &str) -> R<Vec<Source>> {
    let mut out = Vec::new();
    for r in fx()?[k].as_array().ok_or(k)? {
        let s = |i| r[i].as_str().ok_or("s");
        let (kt, dt, q) = (s(0)?, s(1)?, s(4)?);
        let (amt, vat) = (r[2].as_i64().ok_or("a")?, r[3].as_i64().ok_or("v")?);
        let (doc, entry) = (DocumentId::generate(), JournalEntryId::generate());
        let line = PrefixedUlid::generate("lin").map_err(s_err)?;
        let _ = write!(
            sql,
            "INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES ('{doc}','{org}',1000,'{kt}',1000,'{dt}','DRAFT','RUB',{amt},{vat},'manual','{{}}',1);\nINSERT INTO doc_line(id,org_id,created_at,document_id,line_no,qty_scaled11,product_ref,price_minor,amount_minor,tax_amount_minor,ext) VALUES ('{line}','{org}',1000,'{doc}',1,'{q}','{item}',{amt},{amt},{vat},'{a}');\nUPDATE doc_header SET number='{doc}',posted_at=1000,posted_by='operator',status='POSTED' WHERE org_id='{org}' AND id='{doc}';"
        );
        let (dr, cr) = [
            (CASH_VERSION, RECEIVABLE_VERSION),
            (RECEIVABLE_VERSION, CASH_VERSION),
        ][usize::from(amt < 0)];
        let mut jf = JournalFixture::new(org.as_str(), "operator", entry.as_str(), dt, dr, cr);
        (jf.statutory, jf.document, jf.amount) = (true, Some(doc.clone()), amt.abs());
        sql.push_str(&jf.sql()?.complete());
        out.push(Source { doc, line, entry });
    }
    Ok(out)
}
/// Seeds base USN sources plus the 10 hardening scenario documents.
pub fn seed_with_hardening(org: &OrgId) -> R<(String, Vec<Source>, HardeningSources)> {
    let (mut sql, sources) = seed(org)?;
    let g = |k| sql.split(k).nth(1)?.split('"').next();
    let root = TaxId::parse(g("\"rootCostLotId\":\"").ok_or("r")?).map_err(s_err)?;
    let item = PrefixedUlid::parse(g("\"itemVariantId\":\"").ok_or("i")?).map_err(s_err)?;
    let a = json!({"rootCostLotId":root,"itemVariantId":item,"expenseCategory":"GOODS_RESALE"});
    let v = push_docs(org, &mut sql, item.as_str(), &a, "hardening_docs")?;
    let docs = v.try_into().map_err(|_| "10")?;
    Ok((sql, sources, HardeningSources { root, item, docs }))
}
/// Seeds an org for backdated reassessment and same-day opening-boundary tests.
pub fn seed_backdated(org: &OrgId) -> R<(String, String, [Source; 7])> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"USN_VAT_5","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    let _ = write!(
        sql,
        "UPDATE core_organization SET settings='{st}' WHERE id='{org}';"
    );
    let (it, e) = (PrefixedUlid::generate("stk").map_err(s_err)?, json!({}));
    let mut all = push_docs(org, &mut sql, it.as_str(), &e, "backdated_init")?;
    let mut late = String::new();
    let v = push_docs(org, &mut late, it.as_str(), &e, "backdated_late")?;
    all.extend(v);
    Ok((sql, late, all.try_into().map_err(|_| "7")?))
}
/// Generates PG license seed SQL for an org and tenant.
pub fn pg_license_sql(org: &OrgId, ten: &aifina_core::TenantId) -> R<String> {
    let raw = crate::license::signed_license(&crate::license::test_signing_key())?;
    let v: Value = serde_json::from_str(&raw).map_err(s_err)?;
    let env = aifina_core::canonicalize_jcs_string(&v["envelope"]).map_err(s_err)?;
    let id = PrefixedUlid::generate("lic").map_err(s_err)?;
    let b = PrefixedUlid::generate("lob").map_err(s_err)?;
    let (sc, sha) = (format!("scope:{org}"), "c".repeat(64));
    let (i, bi, o, t) = (id.as_str(), b.as_str(), org.as_str(), ten.as_str());
    sub("pg_lic", &[i, bi, o, t, &sc, &sha, &env])
}
/// Generates SQL preparing a Q2 window and GENERAL_22 election for exit testing.
pub fn q2_exit_prep_sql(org: &OrgId, u2: &str) -> R<String> {
    let (l, t) = (TaxId::generate(), TaxId::generate());
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"GENERAL_22","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}}).to_string();
    sub("q2_exit", &[l.as_str(), t.as_str(), org.as_str(), u2, &st])
}
/// Returns fault-injection trigger SQL for SQLite or PostgreSQL.
pub fn fault_sql(pg: bool, drop: bool) -> R<String> {
    let ks = ["sqlite_create", "sqlite_drop", "pg_create", "pg_drop"];
    let k = ks[usize::from(pg) * 2 + usize::from(drop)];
    Ok(fx()?["fault"][k].as_str().ok_or(k)?.into())
}
/// Generates SQL seeding a signed `regc_package` overlay release.
pub fn regc_package_sql(rel: &crate::tax_bundle::Release) -> R<String> {
    let j = json!({"trustedRootJcs": rel.root});
    let m = aifina_core::canonicalize_jcs_string(&j).map_err(s_err)?;
    let m = m.replace('\'', "''");
    let id = TaxId::generate();
    sub("regc", &[id.as_str(), &rel.version, &m, &rel.digest])
}
/// Verifies required OSNO catch-up ISF outbox payload fields.
pub fn assert_catchup_outbox(payload_jcs: &str, osno_ev: &str) -> R {
    let ob: Value = serde_json::from_str(payload_jcs).map_err(s_err)?;
    assert!(ob["effectiveFrom"] == "2026-04-01" && ob["triggerTaxEventId"] == osno_ev);
    let ks = ["supersededByUnitId", "packSha256", "ruleSnapshotHash"];
    assert!(ks.iter().all(|k| ob[k].is_string()));
    Ok(())
}
/// Transport-agnostic runner for USN hardening sequences.
pub struct UsnRunner<W, Q>(pub W, pub Q);
impl<W: AsyncFnMut(Call) -> R<(String, bool)>, Q: AsyncFnMut(&str, Value) -> R<Value>>
    UsnRunner<W, Q>
{
    /// Captures canonical JCS snapshots of KUDIR and threshold queries.
    pub async fn snap_jcs(&mut self, u1: &str) -> R<[String; 3]> {
        let j = |v: Value| aifina_core::canonicalize_jcs_string(&v).map_err(s_err);
        let p0 = json!({"filingUnitId":u1,"period":"2026-Q1"});
        let p1 = json!({"asOfDate":"2026-02-05"});
        let p2 = json!({"asOfDate":"2026-03-04"});
        let a = j((self.1)("tax.usn.kudir", p0).await?)?;
        let b = j((self.1)("tax.evaluate_thresholds", p1).await?)?;
        Ok([a, b, j((self.1)("tax.evaluate_thresholds", p2).await?)?])
    }
    async fn th(&mut self, d: &str, g: &str, m: &str, s: &str) -> R<Value> {
        let rows = (self.1)("tax.evaluate_thresholds", json!({"asOfDate":d})).await?;
        let r = rows.as_array().and_then(|a| a.first()).ok_or(d)?;
        let gm = json!({"minor":g,"currency":"RUB"});
        assert!(r["gross"] == gm && r["vatMode"] == m, "{d}");
        assert!(s.is_empty() || r["status"] == s, "{d}");
        Ok(r.clone())
    }
    /// Executes a named declarative step sequence from the fixture JSON.
    pub async fn run_seq(&mut self, key: &str, u: &str, docs: &[Source]) -> R<String> {
        let mut last = String::new();
        for st in fx()?[key].as_array().ok_or(key)? {
            let s = |i| st[i].as_str().ok_or("s");
            let ix = |i| st[i].as_u64().map(|n| n as usize).ok_or("i");
            let cd = |k, i: usize| Call::new("tax.commit", k, commit_payload(u, &docs[i].doc));
            match s(0)? {
                "th" => drop(self.th(s(1)?, s(2)?, s(3)?, s(4)?).await?),
                op @ ("ok" | "ok_idem") => {
                    let c = cd(s(1)?, ix(2)?);
                    last = (self.0)(c.clone()).await?.0;
                    if op == "ok_idem" {
                        assert_eq!((self.0)(c).await?, (last.clone(), true));
                    }
                }
                "err" => match (self.0)(cd(s(1)?, ix(2)?)).await {
                    Err(e) => assert!(e.contains(s(3)?)),
                    Ok(v) => return Err(format!("expected err, got {v:?}")),
                },
                op @ ("lock_ok" | "lock_err") => {
                    let (d, q) = (&docs[ix(2)?].doc, st[3].as_i64().ok_or("q")?);
                    let b = json!({"filingUnitId":u,"sourceDocId":d,"completedSpecialQuarters":q,"firstSpecialElection":true,"exitWindowUsed":false});
                    let res = (self.0)(Call::new("tax.commit", s(1)?, b)).await;
                    match (op, res) {
                        ("lock_ok", Ok((id, _))) => last = id,
                        ("lock_err", Err(e)) => assert!(e.contains(s(4)?)),
                        (_, other) => return Err(format!("unexpected {op}: {other:?}")),
                    }
                }
                "storno" => {
                    let p = json!({"filingUnitId":u,"period":s(1)?});
                    let k = (self.1)("tax.usn.kudir", p).await?;
                    let dt = s(2)?;
                    let ok = |r: &Value| {
                        r["operationDate"] == dt
                            && r["category"] == "REFUND_INCOME_STORNO"
                            && r["incomeGr4"]["minor"] == "-10000"
                    };
                    assert!(k.as_array().ok_or("arr")?.iter().any(ok), "{dt}");
                }
                op => return Err(op.into()),
            }
        }
        Ok(last)
    }
    /// Runs the supersession and refund-storno sequence returning `(u1, u2, ref_ev)`.
    pub async fn l27_refund(&mut self, h: &HardeningSources) -> R<(String, String, String)> {
        let f = self
            .th("2026-02-28", "28400010000", "USN_VAT_5", "")
            .await?;
        let m = self
            .th("2026-03-01", "28400010000", "USN_VAT_7", "")
            .await?;
        let u1 = f["filingUnitId"].as_str().ok_or("u1")?;
        let u2 = m["filingUnitId"].as_str().ok_or("u2")?;
        assert_ne!(u1, u2);
        let ev = self.run_seq("seq_l27_refund", u1, &h.docs).await?;
        Ok((u1.into(), u2.into(), ev))
    }
    /// Provisions an exempt unit and runs the initial backdated-reassessment steps.
    pub async fn backdated_start(&mut self, bdocs: &[Source; 7]) -> R<(String, String)> {
        let bp = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_exempt","period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"});
        let (bu, _) = (self.0)(Call::new("tax.provision_filing_unit", "b-u", bp)).await?;
        let be1 = self.run_seq("seq_bd_start", &bu, bdocs).await?;
        Ok((bu, be1))
    }
}

/// Sign the later-effective RU pack with a July rule and TUF revision 2.
#[cfg(feature = "ru-harness")]
pub fn build_ru_vat_later_pack(at: i64) -> R<crate::tax_bundle::Release> {
    let base = aifina_pack_ru_pack_builder::release_candidate::classified_rules().map_err(s_err)?;
    let mut rules: Vec<Value> = serde_json::from_slice(&base).map_err(s_err)?;
    let r = json!({"rule_code":"ru.vat.22.h2_overlay","valid_from":"2026-07-01","valid_to":null,"rate_num":10,"rate_den":100,"rounding_mode":"HALF_UP","condition_cel":"doc_type == 'vat_h2_overlay' && base_minor != 0","minimum":null,"maximum":null,"repartition":{"RU:VAT:S3:L010:TAX":1},"entry_kind":"TAX_OUTPUT","gl_role":"vat_payable","legal_source_ref":"NK_RF:art164:h2_overlay"});
    rules.push(r);
    let bytes = aifina_core::canonicalize_jcs_bytes(&rules).map_err(s_err)?;
    crate::vat_scenario::fixtures::sign_release(at, &[], Some(bytes), "2026.9.2-test.2", 2)
}
