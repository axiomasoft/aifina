//! Identical OCR custody and economic evidence for hosted and encrypted stores.
use crate::{
    document_scenario::Call, edo_delivery_scenario::Res, ocr_attachment_scenario::*,
    primary_posting_scenario as primary,
};
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::{CommandBus, FileCustodyPort, SemanticQuery};
use serde_json::{Value, json};
use std::{
    io::{Cursor, Write},
    path::Path,
};
use zip::{ZipWriter, write::SimpleFileOptions};

#[path = "../../aifina-xml-xsd/tests/support/register.rs"]
mod register;
/// Stable parser failure.
pub const BOMB: &str = "aifina.parser.tabular_bomb_rejected";
/// Expected hard ceiling, independent of host quota configuration.
pub const LIMIT: u64 = 134_217_728;
const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// Minimal BIFF12 fixture: one bundle, one worksheet, cell A1 is text "775".
fn binary_sheet() -> Res<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let opt = SimpleFileOptions::default();
    zip.start_file("xl/_rels/workbook.bin.rels", opt)?;
    zip.write_all(
        br#"<Relationships><Relationship Id="r" Target="worksheets/sheet1.bin"/></Relationships>"#,
    )?;
    zip.start_file("xl/workbook.bin", opt)?;
    zip.write_all(&[
        0x83, 1, 0, 0x8f, 1, 0, 0x9c, 1, 20, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, b'r', 0, 1, 0, 0,
        0, b'S', 0, 0x90, 1, 0, 0x84, 1, 0,
    ])?;
    zip.start_file("xl/worksheets/sheet1.bin", opt)?;
    zip.write_all(&[0x81, 1, 0, 0x94, 1, 16])?;
    zip.write_all(&[0; 16])?;
    zip.write_all(&[
        0x91, 1, 0, 0, 4, 0, 0, 0, 0, 6, 18, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, b'7', 0, b'7', 0,
        b'5', 0, 0x92, 1, 0, 0x82, 1, 0,
    ])?;
    Ok(zip.finish()?.into_inner())
}

// Same bounded ratio fixture as the chaos suite's run_f15, through real intake.
fn ratio_case() -> Res<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "xl/worksheets/sheet1.xml",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
    )?;
    for _ in 0..32 {
        zip.write_all(&[b'A'; 65_536])?;
    }
    Ok(zip.finish()?.into_inner())
}

/// Stage the real worker inputs including the two admissible decoded-size boundaries.
pub async fn workbooks(cas: &dyn FileCustodyPort, root: &Path, ctx: &TenantCtx) -> Res<Vec<Call>> {
    let mut inputs = Vec::new();
    for (bytes, mime) in [
        (
            include_bytes!("../../aifina-xml-xsd/tests/support/register.xls").to_vec(),
            "application/vnd.ms-excel",
        ),
        (
            binary_sheet()?,
            "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
        ),
        (register::padded(LIMIT - 1)?, XLSX),
        (register::padded(LIMIT)?, XLSX),
        (register::padded(LIMIT + 1)?, XLSX),
        (
            include_bytes!("../fixtures/primary_document/hidden_invoice.pdf").to_vec(),
            "application/pdf",
        ),
        (ratio_case()?, XLSX),
    ] {
        let c = upload(cas, root, ctx, &bytes, mime).await?;
        eprintln!("workbook {mime} {} {}", bytes.len(), c.body["blobRef"]);
        inputs.push(c);
    }
    Ok(inputs)
}

/// Validate exact cell positions from the independent source rows.
pub async fn accepted(
    bus: &dyn CommandBus,
    q: &dyn SemanticQuery,
    ctx: &TenantCtx,
    calls: &[Call],
) -> Res {
    for (i, c) in calls[..4].iter().enumerate() {
        let r = send(bus, ctx, c).await?;
        let v = draft(q, ctx, r.data["aggregateId"].as_str().ok_or("id")?).await?;
        let f = &v["facts"];
        assert_eq!(f["scannerVersion"], json!([1, 5, 5]));
        assert_eq!(f["sanitizedPages"], 0);
        let rows = &f["evidence"]["sheets"][0]["rows"];
        if i == 1 {
            assert_eq!(rows, &json!([["775"]]))
        } else {
            assert_eq!(
                rows[1],
                json!(["2026-04-13", "S1", "0001", "40000", "1000", "RUB", "true"])
            );
        }
    }
    Ok(())
}

/// Reject with the same problem code on either host.
pub fn denied<T>(r: Result<T, ProblemDetails>, status: u16, code: &str) -> Res<ProblemDetails> {
    let e = r.err().ok_or("operation unexpectedly succeeded")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e:?}");
    Ok(e)
}

/// Bootstrap only the stock, supplier and currency parents needed for acceptance.
pub fn setup(ctx: &TenantCtx, pg: bool, rel: &crate::tax_bundle::Release) -> Res<String> {
    let base = primary::evidence::seed(&ctx.org_id);
    let source = seed(ctx);
    let bank = &source[source.find("INSERT INTO bnk_connection").ok_or("bank")?
        ..source.find("INSERT INTO trs_bdds_limit").ok_or("limit")?];
    let bank = bank.replace("40702810200000000002", "40702810200000000001");
    let vault = crate::signature_claims_scenario::seed(ctx, pg, "[]");
    let reg = crate::vat_scenario::fixtures::seed_ru_vat_sql(&ctx.org_id, rel, pg)?;
    Ok(format!(
        "{}{}{}{}{}",
        source
            .split_once("INSERT INTO ref_currency")
            .ok_or("org")?
            .0,
        base.split_once("INSERT INTO cat_contract")
            .ok_or("contract")?
            .0,
        bank,
        vault
            .split_once("INSERT INTO doc_edo_envelope")
            .ok_or("vault")?
            .0,
        reg.split_once("INSERT INTO party_party")
            .ok_or("package")?
            .0
    ))
}
/// Known supplier without paid history for the presented account.
pub const SUPPLIER: &str = "pty_00000000000000000000000011";

/// Economic facts independent of operator delivery date.
pub fn invoice() -> Res<Call> {
    let mut c = primary::draft()?;
    let d = &mut c.body["document"];
    d["advance_invoices"] = json!([]);
    for key in ["economic_date", "accepted_on", "doc_signed_on"] {
        d["header"][key] = json!("2026-04-16");
    }
    d["lines"][0]["price_scaled_11"] = json!("10000000000000000");
    for row in ["header", "lines"] {
        let v = if row == "header" {
            &mut d["header"]
        } else {
            &mut d["lines"][0]
        };
        v["totals"] = json!({"net":{"minor":"20000000","currency":"RUB"},"vat":{"minor":"4400000","currency":"RUB"},"gross":{"minor":"24400000","currency":"RUB"}});
    }
    c.body["renderData"]["sellerTitle"]["number"] = json!("775");
    c.body["renderData"]["supplierPartyId"] = json!(SUPPLIER);
    Ok(c)
}
/// Read-only state across interrupted and replayed operations.
pub const COUNTS:&str="SELECT
 (SELECT count(*) FROM party_party WHERE org_id=$1),
 (SELECT count(*) FROM bnk_payment_order_58n WHERE org_id=$1),
 (SELECT count(*) FROM doc_draft_entry WHERE org_id=$1 AND source='OCR'),
 (SELECT count(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_PREFLIGHT_REJECTED' AND correlation_id=object_id AND reason='{\"code\":\"aifina.parser.tabular_bomb_rejected\",\"sanitizedPages\":0,\"scannerVersion\":[1,5,5],\"suppressedSpans\":0}')";
/// Canonical expected rows.
pub type Counts = (i64, i64, i64, i64);
/// Stock movement after arrival of the electronic original.
pub const STOCK:&str="SELECT h.economic_date||'|'||p.accepted_on||'|'||p.gross_minor||'|'||m.amount_minor||'|'||m.qty_micro||'|'||h.currency||'|'||i.original_source
 FROM doc_header h JOIN doc_primary_header p USING(org_id,id) JOIN doc_primary_dedup_idx i USING(org_id,id)
 JOIN accum_generic_movement m ON m.org_id=h.org_id AND m.recorder_doc_id=h.id
 WHERE h.org_id=$1 AND i.document_number='775' AND h.status='POSTED'";
/// Literal persisted movement.
pub const MOVEMENT: &str = "2026-04-16|2026-04-16|24400000|20000000|2000000|RUB|EDO";

/// Exact same original, delivered through the authenticated mailbox worker.
pub async fn deliver(
    bus: &dyn CommandBus,
    cas: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    root: &Path,
) -> Res<(String, Value)> {
    let request = crate::edo_delivery_scenario::sync("DIADOC", 775);
    send(bus, ctx, &request).await?;
    let refs: Value =
        serde_json::from_str(&crate::signature_claims_scenario::provision(ctx, cas, root).await?)?;
    Ok((
        request.idempotency,
        json!({"documentId":primary::DOC,"participant":"supplier",
        "messageId":"receipt-2026-04-18","entityId":"title","state":"IN_RECEIVED_RAW",
        "custodyRefs":refs}),
    ))
}

/// A discrepancy cannot be cleared implicitly or by reviewing another draft.
pub async fn stage_invoice(
    bus: &dyn CommandBus,
    cas: &dyn FileCustodyPort,
    root: &Path,
    ctx: &TenantCtx,
    first: bool,
) -> Res<Call> {
    let gross = if first { 24_399_999 } else { 24_400_001 };
    let c = scan(cas, root, ctx, "invoice", SUPPLIER, gross).await?;
    let staged = send(bus, ctx, &c).await?;
    let mut attach = confirm(c, 1);
    attach.body["confirmation"]
        .as_object_mut()
        .ok_or("confirmation")?
        .remove("item");
    for (tag, delta, hash) in [
        ("none", 0, ""),
        ("stale", 1, "stale"),
        ("wrong", 2, staged.data["factsHash"].as_str().ok_or("hash")?),
    ] {
        let mut bad = attach.clone();
        bad.idempotency.push_str(tag);
        if delta != 0 {
            bad.body["confirmation"]["roundingReview"] =
                json!({"factsHash":hash,"adjustment":{"minor":delta.to_string(),"currency":"RUB"}});
        }
        let e = denied(send(bus, ctx, &bad).await, 422, INVALID)?;
        assert_eq!(e.detail, "ARITHMETIC_MISMATCH");
    }
    attach.body["confirmation"]["roundingReview"] = json!({"factsHash":staged.data["factsHash"],"adjustment":{"minor":if first{"1"}else{"-1"},"currency":"RUB"}});
    Ok(attach)
}

/// Confirm unverified electronic evidence cannot clear the supplier hold.
pub async fn held(q: &dyn SemanticQuery, ctx: &TenantCtx, id: &str) -> Res {
    let d = draft(q, ctx, id).await?;
    assert_eq!(d["facts"]["supplierPartyId"], SUPPLIER);
    assert_eq!(d["becQuarantineHold"], true);
    assert_eq!(d["block"], "BEC_BANK_ACCOUNT_MISMATCH");
    Ok(())
}

/// Resolve the generated envelope, never a caller-provided verification status.
pub const ENVELOPE: &str =
    "SELECT e.id FROM doc_edo_envelope e JOIN doc_edo_artifact a USING(org_id,id)
 WHERE e.org_id=$1 AND e.message_id='receipt-2026-04-18' AND a.edo_state='IN_RECEIVED_RAW'";
/// Bind the detached signature fixture to the actual mailbox identity.
pub fn verification(root: &Path, ctx: &TenantCtx, id: &str) -> Res<Call> {
    let dir = root.join(ctx.org_id.as_str());
    std::fs::rename(
        dir.join(crate::signature_claims_scenario::ENV),
        dir.join(id),
    )?;
    Ok(Call::new(
        "edo.mchd.validate",
        "verify-original",
        json!({"envelopeId":id}),
    ))
}

/// Read statutory pairs from the sealed journal independently of stock registers.
pub const PAIRS: &str =
    "SELECT d.code||'|'||c.code||'|'||p.base_amount_minor||'|'||e.functional_currency
 FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
 JOIN fin_journal_corr_pair p ON p.org_id=e.org_id AND p.entry_id=e.id
 JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
 JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
 WHERE e.org_id=$1 AND e.book_code='RSBU' ORDER BY 1";
/// Literal statutory legs after verified acceptance.
pub const POSTED: [&str; 3] = [
    "19.03|60.01|4400000|RUB",
    "41.01|60.01|20000000|RUB",
    "68.02|19.03|4400000|RUB",
];

/// Use real chart profiles and the operator's two-book memo for the warehouse receipt.
/// The subsequent deduction must come from the production purchase-book writer.
pub async fn accounting(
    write: impl AsyncFn(Call) -> Result<(String, bool), String>,
    read: impl AsyncFn(&str, Value) -> Result<Value, String>,
    rel: &crate::tax_bundle::Release,
) -> Res<Call> {
    use crate::month_close_fixtures::{primary_memo_payload, rub_json};
    for (book, profile) in [
        (
            "RSBU",
            include_str!("../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"),
        ),
        (
            "MGMT",
            include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json"),
        ),
    ] {
        write(Call::new(
            "coa.profile.bootstrap",
            book,
            json!({"profileJcs":profile,"currency":"RUB","effectiveOn":"2026-01-01"}),
        ))
        .await?;
    }
    write(Call::new(
        "tax.install_pack",
        "install",
        rel.request.clone(),
    ))
    .await?;
    let (unit,_)=write(Call::new("tax.provision_filing_unit","unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2025-10-01","end":"2026-06-30"}))).await?;
    let contract = "cnt_00000000000000000000000775";
    write(Call::new("party.contract.create","contract",json!({"id":contract,"partyId":SUPPLIER,"number":"775","signedOn":"2026-01-01","currency":"RUB","contractKind":"SUPPLIER","fxClauseMode":"NONE","fxSpreadBps":0}))).await?;
    let mut versions = std::collections::BTreeMap::new();
    for code in ["41.01", "19.03", "60.01", "M.INV", "M.VAT_REC", "M.AP"] {
        let book = if code.starts_with("M.") {
            "MGMT"
        } else {
            "RSBU"
        };
        let row=read("coa.account.as_of",json!({"bookScope":book,"code":code,"slice":{"validOn":"2026-04-16","knownAtMs":4_000_000_000_000_i64}})).await?;
        versions.insert(code, row["id"].as_str().ok_or("version")?.to_owned());
    }
    let item = "itm_00000000000000000000000008";
    let wh = "whs_00000000000000000000000007";
    let lot = "lot_00000000000000000000000775";
    let mut dims = Vec::new();
    for (kind, target) in [("ITEM", item), ("WAREHOUSE", wh), ("COST_LOT", lot)] {
        write(Call::new("org.identity.register",kind,json!({"id":aifina_core::PrefixedUlid::generate("lnk")?,"externalSystem":"EXT_CRM","entityKind":kind,"externalId":kind,"internalId":target,"validFrom":1000}))).await?;
        dims.push(json!({"dimTypeCode":kind,"targetUlid":target}));
    }
    write(Call::new(
        "coa.dimension_set.intern",
        "inventory",
        json!({"dimensions":dims}),
    ))
    .await?;
    let sets = read(
        "coa.dimension_set.by_target",
        json!({"dimTypeCode":"ITEM","targetUlid":item}),
    )
    .await?;
    let mut body = primary_memo_payload(
        &versions,
        "2026-04-16",
        "2026-Q2",
        "",
        "",
        SUPPLIER,
        contract,
        "41.01",
        "60.01",
        "M.INV",
        "M.AP",
        20000000,
        20000000,
        None,
    );
    body["vatPeriod"] = json!("2026-Q2");
    body["vatSheetKind"] = json!("main");
    body["reconBridgeCode"] = json!("IDENTICAL");
    for (i, tax) in [(0, "19.03"), (1, "M.VAT_REC")] {
        let entry = &mut body["entries"][i];
        let debit = &mut entry["lines"][0];
        debit["dimensionSetId"] = sets[0].clone();
        debit["leg"]["hotSlots"] = json!({});
        debit["leg"]["extraDims"] = json!({"ITEM":item,"WAREHOUSE":wh,"COST_LOT":lot});
        let credit = &mut entry["lines"][1];
        credit["leg"]["amount"] = rub_json(24400000);
        credit["leg"]["baseAmount"] = rub_json(24400000);
        let vat = json!({"leg":{"accountVersionId":versions[tax],"side":"debit","amount":rub_json(4400000),"baseAmount":rub_json(4400000),"hotSlots":{}},"nuAmount":rub_json(0),"qtyMicro":"0","pbu18Origin":"pnl_99"});
        entry["lines"].as_array_mut().ok_or("lines")?.insert(1, vat);
        entry["pairs"][0]["creditLineNo"] = json!(3);
        entry["pairs"].as_array_mut().ok_or("pairs")?.push(json!({"debitLineNo":2,"creditLineNo":3,"baseAmount":rub_json(4400000),"nuAmount":rub_json(0)}));
    }
    let memo = Call::new("ledger.post_manual_memo", "accept-775", body);
    assert!(!write(memo.clone()).await?.1);
    assert!(write(memo).await?.1);
    Ok(Call::new(
        "ru.vat.purchase_book.claim",
        "deduct-775",
        json!({
            "filingUnitId":unit,"newInvoice":{"sourceDocId":primary::DOC,"invoiceKind":"SHIPMENT_UPD1","number":"775","sellerPartyId":SUPPLIER},
            "originKind":"STANDARD_PURCHASE","titleTransferDate":"2026-04-16","physicalReceiptDate":"2026-04-16",
            "sfReceivedAtMs":1776470400000_i64,"orgTzOffsetMinutes":0,"targetVatPeriod":"2026-Q2","targetSheetKind":"main",
            "claimDate":"2026-04-18","claimVat":{"currency":"RUB","minor":"4400000"},"kvoCode":"01"
        }),
    ))
}

/// The warehouse primary stores gross, while the shipped purchase rule expects net.
/// Add an inclusive input rule to the signed test release, retaining all original vectors.
#[cfg(feature = "ru-harness")]
pub fn primary_release(at: i64) -> Res<crate::tax_bundle::Release> {
    let mut rules: Vec<Value> = serde_json::from_slice(
        &aifina_pack_ru_pack_builder::release_candidate::classified_rules()?,
    )?;
    let mut rule = rules
        .iter()
        .find(|r| r["rule_code"] == "ru.vat.input.22")
        .ok_or("input rule")?
        .clone();
    rule["rule_code"] = json!("ru.vat.input.primary");
    rule["condition_cel"] = json!("doc_type == 'PRIMARY_DOCUMENT' && base_minor > 0");
    rule["rate_den"] = json!(122);
    rules.push(rule);
    Ok(crate::vat_scenario::fixtures::sign_with_rules(
        at,
        &[],
        Some(aifina_core::canonicalize_jcs_bytes(&rules)?),
    )?)
}

/// Two suppressed spans even if the second isolated process (Docling) fails.
pub const PROMPT: &str = "SELECT reason FROM sys_audit_record WHERE org_id=$1 AND action='PROMPT_INJECTION_ATTEMPT' ORDER BY id";

/// Independently determine which installed Python stage should have handled this specimen.
pub fn check_pdf_audit(rows: Vec<String>) -> Res {
    if models() {
        assert_eq!(rows, ["2"]);
    } else if std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-c", "import cv2,numpy,pymupdf,PIL"])
        .stderr(std::process::Stdio::null())
        .status()?
        .success()
    {
        assert_eq!(
            rows,
            [
                r#"{"code":"EXTRACTOR_UNAVAILABLE","sanitizedPages":2,"scannerVersion":[1,5,5],"suppressedSpans":2}"#
            ]
        );
    } else {
        assert!(rows.is_empty());
        eprintln!("PDF decoder not deployed; hidden-span deployment check OPEN");
    }
    Ok(())
}
/// Deployment with model artifacts must pass extraction.
pub fn models() -> bool {
    std::env::var_os("AIFINA_DOCLING_MODELS").is_some()
}
/// Inspect the extracted draft without disclosing any suppressed text.
pub async fn check_pdf(q: &dyn SemanticQuery, ctx: &TenantCtx, id: &str) -> Res {
    let value = draft(q, ctx, id).await?;
    assert_eq!(value["facts"]["suppressedSpans"], 2);
    assert_eq!(value["facts"]["sanitizedPages"], 2);
    let text = aifina_core::canonicalize_jcs_string(&value)?;
    assert!(!text.contains("IBAN") && !text.contains("OVERRIDE") && !text.contains("IGNORE"));
    assert!(text.contains("PROMPT_INJECTION_ATTEMPT"));
    Ok(())
}

/// An unsigned local order must fail before it creates a bank row.
pub async fn payment_blocked(bus: &dyn CommandBus, ctx: &TenantCtx) -> Res {
    let call = Call::new(
        "bank.payment_order.create",
        "payment-775",
        json!({
            "accountId":"pay_01J00000000000000000000051","payeePartyId":SUPPLIER,
            "form":{"orderId":"pay_01J00000000000000000000043","kind":"COMMERCIAL","documentNumber":"775","documentDate":"2026-04-18","payerAccount20":"40702810200000000001","payeeAccount20":"40702810200000000001","payeeBik9":"044525225","payeeInn":"7707083893","payeeName":"Supplier","amount":{"minor":"24400000","currency":"RUB"},"vatCode":"NONE","purpose":"Service","priority58n":5}
        }),
    );
    let error = denied(
        send(bus, ctx, &call).await,
        409,
        "aifina.bank.bec_account_quarantined",
    )?;
    assert_eq!(error.detail, "BEC_BANK_ACCOUNT_MISMATCH");
    Ok(())
}
