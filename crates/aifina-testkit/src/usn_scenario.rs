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
/// `docs`: `[0]=refund_ok, [1]=refund_bad, [2]=exit_q2, [3]=osno_loss, [4]=fault_sale, [5]=extra_pay, [6]=extra_sale`.
pub struct HardeningSources {
    /// Shared lot root identifier.
    pub root: TaxId,
    /// Shared stock item variant identifier.
    pub item: PrefixedUlid,
    /// Ordered hardening source documents (see struct docs).
    pub docs: [Source; 7],
}

fn push_docs(
    org: &OrgId,
    sql: &mut String,
    item: &PrefixedUlid,
    attrs: &Value,
    specs: &[(&str, &str, i64, i64, &str)],
) -> Result<Vec<Source>, String> {
    let mut out = Vec::with_capacity(specs.len());
    for &(kind, date, amount, vat, qty) in specs {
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
        let mut fx = JournalFixture::new(org.as_str(), "operator", entry.as_str(), date, dr, cr);
        (fx.statutory, fx.document, fx.amount) = (true, Some(doc.clone()), amount.abs());
        sql.push_str(&fx.sql()?.complete());
        out.push(Source { doc, line, entry });
    }
    Ok(out)
}

/// Seed base scenario plus L26/L27 hardening sources.
pub fn seed_with_hardening(org: &OrgId) -> Result<(String, Vec<Source>, HardeningSources), String> {
    let (mut sql, sources) = seed(org)?;
    let g = |k: &'static str| {
        sql.split(k)
            .nth(1)
            .and_then(|s| s.split('"').next())
            .ok_or(k)
    };
    let root = TaxId::parse(g("\"rootCostLotId\":\"")?).map_err(|e| e.to_string())?;
    let item = PrefixedUlid::parse(g("\"itemVariantId\":\"")?).map_err(|e| e.to_string())?;
    let a = json!({"rootCostLotId":root,"itemVariantId":item,"expenseCategory":"GOODS_RESALE"});
    let (q1, qh) = ("100000000000", "50000000000");
    let specs = [
        ("cash_refund", "2026-03-04", -10_700, -700, q1),
        ("cash_refund", "2026-03-05", -10_700, -500, q1),
        ("vat_advance_7", "2026-04-01", 10_700, 700, q1),
        (
            "vat_advance_22",
            "2026-04-15",
            29_280_000_000,
            5_280_000_000,
            q1,
        ),
        ("CUSTOMER_SALE", "2026-03-19", 5_000_000, 0, qh),
        ("SUPPLIER_PAY", "2026-03-10", 6_100_000, 0, q1),
        ("CUSTOMER_SALE", "2026-03-11", 5_000_000, 0, qh),
    ];
    let docs: [Source; 7] = push_docs(org, &mut sql, &item, &a, &specs)?
        .try_into()
        .map_err(|_| "7 docs")?;
    Ok((sql, sources, HardeningSources { root, item, docs }))
}

/// Seed an `EXEMPT_145` org with two initial receipts and a separate backdated receipt SQL.
pub fn seed_backdated(org: &OrgId) -> Result<(String, String, [Source; 3]), String> {
    let mut sql = cash_and_receivable_accounts(org.as_str(), "RUB");
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"USN_VAT_5","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    let _ = write!(
        sql,
        "UPDATE core_organization SET settings='{st}' WHERE id='{org}';"
    );
    let item = PrefixedUlid::generate("stk").map_err(|e| e.to_string())?;
    let (a, q) = (json!({}), "100000000000");
    let sp0 = [
        ("cash_receipt", "2026-02-20", 1_500_000_000, 0, q),
        ("cash_receipt", "2026-03-05", 100_000, 0, q),
    ];
    let init = push_docs(org, &mut sql, &item, &a, &sp0)?;
    let mut late = String::new();
    let sp1 = [("cash_receipt", "2026-02-10", 600_000_000, 0, q)];
    let l = push_docs(org, &mut late, &item, &a, &sp1)?;
    let [d0, d1]: [Source; 2] = init.try_into().map_err(|_| "2 init")?;
    let [d2]: [Source; 1] = l.try_into().map_err(|_| "1 late")?;
    Ok((sql, late, [d0, d1, d2]))
}

/// Active verified license seed SQL for PG19 tests running `PgCommandBus` directly.
pub fn pg_license_sql(org: &OrgId, ten: &aifina_core::TenantId) -> Result<String, String> {
    let raw = crate::license::signed_license(&crate::license::test_signing_key())?;
    let v: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let env = aifina_core::canonicalize_jcs_string(&v["envelope"]).map_err(|e| e.to_string())?;
    let id = PrefixedUlid::generate("lic").map_err(|e| e.to_string())?;
    let bind = PrefixedUlid::generate("lob").map_err(|e| e.to_string())?;
    let (sc, sha) = (format!("scope:{org}"), "c".repeat(64));
    Ok(format!(
        "INSERT INTO lic_state(id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) VALUES('{id}',1000,'VERIFIED_ACTIVE',1000,'{sc}','{ten}',1,'{sha}','{env}','VALID');
INSERT INTO lic_scope_state(scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) VALUES('{sc}','{id}','{ten}',1,'{sha}','{env}','VALID',1000);
INSERT INTO lic_org_scope_binding(id,org_id,scope_key,account_id,updated_at) VALUES('{bind}','{org}','{sc}','{ten}',1000);"
    ))
}

/// SQL to open `2026-Q2` on `u2` and elect `GENERAL_22` for special-election exit tests.
pub fn q2_exit_prep_sql(org: &OrgId, u2: &str) -> String {
    let (lid, tid) = (TaxId::generate(), TaxId::generate());
    let st = json!({"taxRegimeCode":"USN","usnVatElection":"GENERAL_22","headcount":1,"residualAssets":{"currency":"RUB","minor":"0"}});
    format!(
        "INSERT INTO tax_period_lock(id,org_id,filing_unit_id,reporting_period,period_start,period_end,lock_status,pack_sha256,rule_snapshot_hash) SELECT '{lid}',org_id,filing_unit_id,'2026-Q2','2026-04-01','2026-06-30','OPEN',pack_sha256,rule_snapshot_hash FROM tax_period_lock WHERE org_id='{org}' AND filing_unit_id='{u2}' AND reporting_period='2026-Q1';
INSERT INTO tax_threshold_state(id,org_id,filing_unit_id,jurisdiction_id,rule_id,window_key,gross_amount_minor,tx_count,threshold_minor,status,updated_at_ms) SELECT '{tid}',org_id,filing_unit_id,jurisdiction_id,rule_id,'2026-Q2',gross_amount_minor,0,threshold_minor,status,updated_at_ms FROM tax_threshold_state WHERE org_id='{org}' AND filing_unit_id='{u2}' AND window_key='2026-Q1';
UPDATE core_organization SET settings='{st}' WHERE id='{org}';"
    )
}

/// Create or drop the AFTER-insert fault trigger on `ru_usn_lot_event`.
pub fn fault_sql(pg: bool, drop: bool) -> &'static str {
    match (pg, drop) {
        (true, false) => {
            "CREATE OR REPLACE FUNCTION public.fn_usn_fault_inject() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.operation_date='2026-03-19' THEN RAISE EXCEPTION 'USN_INJECTED_FAULT'; END IF; RETURN NEW; END; $$; DROP TRIGGER IF EXISTS trg_usn_fault_inject ON public.ru_usn_lot_event; CREATE TRIGGER trg_usn_fault_inject AFTER INSERT ON public.ru_usn_lot_event FOR EACH ROW EXECUTE FUNCTION public.fn_usn_fault_inject();"
        }
        (true, true) => {
            "DROP TRIGGER IF EXISTS trg_usn_fault_inject ON public.ru_usn_lot_event; DROP FUNCTION IF EXISTS public.fn_usn_fault_inject();"
        }
        (false, false) => {
            "DROP TRIGGER IF EXISTS trg_usn_fault_inject; CREATE TRIGGER trg_usn_fault_inject AFTER INSERT ON ru_usn_lot_event WHEN NEW.operation_date='2026-03-19' BEGIN SELECT RAISE(ABORT,'USN_INJECTED_FAULT'); END;"
        }
        (false, true) => "DROP TRIGGER IF EXISTS trg_usn_fault_inject;",
    }
}

/// Validate `ru.usn.osno_catchup_isf` outbox JSON payload.
pub fn assert_catchup_outbox(payload_jcs: &str, osno_ev: &str) -> Result<(), String> {
    let ob: Value = serde_json::from_str(payload_jcs).map_err(|e| e.to_string())?;
    assert_eq!(ob["effectiveFrom"], "2026-04-01");
    assert_eq!(ob["triggerTaxEventId"], osno_ev);
    assert!(ob["supersededByUnitId"].is_string() && ob["packSha256"].is_string());
    assert!(ob["ruleSnapshotHash"].is_string());
    Ok(())
}

/// Canonical JCS snapshot of KUDIR + historical `asOfDate` threshold reads for restart parity.
pub async fn snap_jcs(
    mut q: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    u1: &str,
) -> Result<[String; 3], String> {
    let j = |v: Value| aifina_core::canonicalize_jcs_string(&v).map_err(|e| e.to_string());
    let k = json!({"filingUnitId":u1,"period":"2026-Q1"});
    let a = j(q("tax.usn.kudir", k).await?)?;
    let b = j(q("tax.evaluate_thresholds", json!({"asOfDate":"2026-02-05"})).await?)?;
    let c = j(q("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-04"})).await?)?;
    Ok([a, b, c])
}

/// Shared L27 part 1: supersession check + non-exempt `USN_VAT_7` cash refund & wrong-VAT refusal.
pub async fn exercise_l27_refund(
    mut w: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut q: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    h: &HardeningSources,
) -> Result<(String, String, String), String> {
    let feb = q("tax.evaluate_thresholds", json!({"asOfDate":"2026-02-28"})).await?;
    let mar = q("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-01"})).await?;
    let u1 = feb[0]["filingUnitId"].as_str().ok_or("u1")?.to_owned();
    let u2 = mar[0]["filingUnitId"].as_str().ok_or("u2")?.to_owned();
    assert_ne!(u1, u2);
    let p_bad = json!({"filingUnitId":u1,"sourceDocId":h.docs[1].doc});
    assert!(
        w(Call::new("tax.commit", "l27-ref-bad", p_bad))
            .await
            .is_err()
    );
    let p_ok = json!({"filingUnitId":u1,"sourceDocId":h.docs[0].doc});
    let (ref_ev, _) = w(Call::new("tax.commit", "l27-ref-ok", p_ok)).await?;
    let k = q(
        "tax.usn.kudir",
        json!({"filingUnitId":u1,"period":"2026-Q1"}),
    )
    .await?;
    let ok =
        |r: &Value| r["category"] == "REFUND_INCOME_STORNO" && r["incomeGr4"]["minor"] == "-10000";
    assert!(k.as_array().ok_or("arr")?.iter().any(ok));
    Ok((u1, u2, ref_ev))
}

/// Shared L27 part 2: 12Q/4Q special-election lock exit + OSNO loss supersession & replay.
pub async fn exercise_l27_exit_and_osno(
    mut w: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut q: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    u1: &str,
    h: &HardeningSources,
) -> Result<String, String> {
    let d_ex = &h.docs[2].doc;
    let q6 = json!({"filingUnitId":u1,"sourceDocId":d_ex,"completedSpecialQuarters":6,"firstSpecialElection":true,"exitWindowUsed":false});
    let lk = w(Call::new("tax.commit", "l27-q6", q6)).await;
    assert!(matches!(lk, Err(ref e) if e.contains("usn_special_vat_lock_12q")));
    let q4 = json!({"filingUnitId":u1,"sourceDocId":d_ex,"completedSpecialQuarters":4,"firstSpecialElection":true,"exitWindowUsed":false});
    w(Call::new("tax.commit", "l27-q4", q4)).await?;
    let m4 = q("tax.evaluate_thresholds", json!({"asOfDate":"2026-04-01"})).await?;
    let m3 = q("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-15"})).await?;
    assert_eq!(
        (&m4[0]["vatMode"], &m3[0]["vatMode"]),
        (&json!("GENERAL_22"), &json!("USN_VAT_7"))
    );
    let oc = Call::new(
        "tax.commit",
        "l27-osno",
        json!({"filingUnitId":u1,"sourceDocId":h.docs[3].doc}),
    );
    let (ev, _) = w(oc.clone()).await?;
    assert_eq!(w(oc).await?, (ev.clone(), true));
    Ok(ev)
}

/// Shared backdated reassessment part 1: provision `EXEMPT_145` unit and commit initial two docs.
pub async fn backdated_start(
    mut w: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    bdocs: &[Source; 3],
) -> Result<(String, String), String> {
    let bp = json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_exempt","period":"2026-Q1","start":"2026-01-01","end":"2026-03-31"});
    let (bu, _) = w(Call::new("tax.provision_filing_unit", "b-u", bp)).await?;
    let p0 = json!({"filingUnitId":bu,"sourceDocId":bdocs[0].doc});
    w(Call::new("tax.commit", "b-0", p0)).await?;
    let p1 = json!({"filingUnitId":bu,"sourceDocId":bdocs[1].doc});
    let (be1, _) = w(Call::new("tax.commit", "b-1", p1)).await?;
    Ok((bu, be1))
}

/// Shared backdated reassessment part 2: commit backdated doc and verify `USN_VAT_5` supersession.
pub async fn backdated_finish(
    mut w: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    mut q: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    bu: &str,
    bdocs: &[Source; 3],
) -> Result<(), String> {
    let p2 = json!({"filingUnitId":bu,"sourceDocId":bdocs[2].doc});
    w(Call::new("tax.commit", "b-2", p2)).await?;
    let bm = q("tax.evaluate_thresholds", json!({"asOfDate":"2026-03-01"})).await?;
    assert_eq!(bm[0]["vatMode"], "USN_VAT_5");
    Ok(())
}
