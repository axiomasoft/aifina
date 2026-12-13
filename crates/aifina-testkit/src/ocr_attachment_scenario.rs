//! Primary graph, custody inputs and independent attachment expectations for both hosts.
use crate::{document_scenario::Call, edo_delivery_scenario::Res};
use aifina_core::{
    CommandReceiptId, DocumentId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, FileCustodyPort, QueryRequest, SemanticQuery,
};
use serde_json::{Value, json};
use std::{fmt::Write, path::Path};

/// Fixed receiving organization for portable fingerprint assertions.
pub const ORG: &str = "org_01J00000000000000000000001";
/// Active party with paid history.
pub const PAID: &str = "pty_01J00000000000000000000001";
/// Active party without paid history.
pub const OTHER: &str = "pty_01J00000000000000000000002";
/// Disabled party.
pub const INACTIVE: &str = "pty_01J00000000000000000000003";
/// SHA-256 of the fixed JCS deal (not a blob or draft digest).
pub const HASH: &str = "b769f40e00e7a7b247c967ad01c77bda7dd171cf30f79387d9e67cb13eb5fd62";
/// Validation failure on either adapter.
pub const INVALID: &str = "aifina.validation.invalid_payload";
/// Operator review on a matching economic identity.
pub const DUP: &str = "aifina.ocr.possible_duplicate";

/// Organization-owned primary and alias parents before attaching an original.
pub fn seed(ctx: &TenantCtx) -> String {
    let org = &ctx.org_id;
    let tenant = &ctx.tenant_id;
    format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES('{org}','{tenant}',0,'Fixture','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}') ON CONFLICT(id) DO NOTHING;
    INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES
    ('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',0),
    ('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
    INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES
    ('{org}','{PAID}',0,'LEGAL_ENTITY','Paid','paid','{{}}',TRUE,FALSE,'/'),
    ('{org}','{OTHER}',0,'LEGAL_ENTITY','Other','other','{{}}',TRUE,FALSE,'/'),
    ('{org}','{INACTIVE}',0,'LEGAL_ENTITY','Old','old','{{}}',FALSE,FALSE,'/');
    INSERT INTO doc_supplier_item_map(org_id,id,supplier_party_id,item_id,supplier_sku,raw_name,raw_name_blake3_hex,okei_group_code) VALUES
    ('{org}','map_01J00000000000000000000001','{PAID}','sku_01J00000000000000000000001','X','abc','6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85','COUNT'),
    ('{org}','map_01J00000000000000000000002','{OTHER}','sku_01J00000000000000000000002','X','abc','6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85','COUNT');
    INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,expires_at_ms)
    VALUES('{org}','pay_01J00000000000000000000052','tochka','sec_01J00000000000000000000001',4000000000000);
    INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
    VALUES('{org}','pay_01J00000000000000000000051','pay_01J00000000000000000000052','40702810200000000002','044525225','RUB');
    INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy)
    VALUES('{org}','lim_01J00000000000000000000001','RUB',200,0,100,'SIGNAL');
    INSERT INTO trs_payment_request(org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,paid_minor,state)
    VALUES('{org}','pay_01J00000000000000000000042','lim_01J00000000000000000000001','pay_01J00000000000000000000051','{PAID}','usr_01J00000000000000000000001','40702810200000000001','RUB','2026-04-14',5,0,100,100,'PAID');
    INSERT INTO bnk_payment_order_58n(org_id,id,account_id,payee_party_id,order_kind,document_number,document_date,amount_minor,currency_code,state,purpose_24,payee_account,payee_bic,order_jcs)
    VALUES('{org}','pay_01J00000000000000000000042','pay_01J00000000000000000000051','{PAID}','COMMERCIAL','42','2026-04-14',100,'RUB','DRAFT','test','40702810200000000001','044525225','{{}}');")
}

/// Independent cases: day, gross minor, incoming line count, expected disposition.
pub const EXPECT: &[(u8, i64, u8, bool)] = &[
    (16, 24400000, 1, false),
    (13, 24400000, 1, false),
    (19, 24400000, 1, false),
    (12, 24400000, 1, true),
    (20, 24400000, 1, true),
    (16, 24399999, 0, false),
    (16, 24400001, 0, false),
    (16, 24399998, 1, true),
    (16, 24400002, 1, true),
    (16, 24399997, 3, false),
    (16, 24400003, 3, false),
    (16, 24399996, 3, true),
    (16, 24400004, 3, true),
    (13, 24399997, 3, false),
    (19, 24400003, 3, false),
];

/// Deterministic primary identity independent of generated receipt IDs.
pub fn doc(n: usize) -> String {
    format!("doc_{n:026}")
}

/// Persist a candidate with its own immutable monetary graph and supplier number.
pub fn primary(
    n: usize,
    number: usize,
    day: u8,
    gross: i64,
    lines: u8,
    currency: &str,
    party: &str,
) -> Res<String> {
    let id = doc(n);
    let date = format!("2026-04-{day:02}");
    let mut sql=format!("INSERT INTO doc_header(org_id,id,created_at,doc_type,status,economic_date,doc_date,party_id,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
        VALUES('{ORG}','{id}',0,'PRIMARY_DOCUMENT','DRAFT','{date}',0,'{party}','{currency}',{gross},0,'NATIVE','{{\"sellerTitle\":{{\"number\":\"{number}\"}}}}',1);
        INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
        VALUES('{ORG}','{id}','UPD_503','{date}','{date}','{currency}',2,{gross},0,{gross});");
    for i in 1..=lines {
        let amount = if i == lines {
            gross - i64::from(i) + 1
        } else {
            1
        };
        write!(sql,"INSERT INTO doc_primary_line(org_id,id,document_id,line_no,qty_scaled_11,price_scaled_11,rate_num,rate_den,rounding_mode,net_minor,vat_minor,gross_minor)
            VALUES('{ORG}','lin_{n:024}{i:02}','{id}',{i},'100000000000','{}',0,1,'HALF_UP',{amount},0,{amount});", amount*1_000_000_000)?;
    }
    Ok(sql)
}

/// Install a CLEAN receipt in the private scanner fixture tree.
pub async fn upload(
    cas: &dyn FileCustodyPort,
    root: &Path,
    ctx: &TenantCtx,
    bytes: &[u8],
    mime: &str,
) -> Res<Call> {
    let blob = cas
        .put_immutable_blob(&ctx.org_id, bytes, mime, "ocr-fixture")
        .await?;
    let folder = root.join(ctx.tenant_id.as_str()).join(ctx.org_id.as_str());
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join(format!("{}.json", blob.sha256_hex)),
        canonicalize_jcs_bytes(
            &json!({"engine":"ClamAV","version":[1,5,5],"verdict":"CLEAN","sizeBytes":bytes.len(),"mimeType":mime}),
        )?,
    )?;
    Ok(Call::new(
        "docs.ocr_intake",
        &blob.sha256_hex[..24],
        json!({"blobRef":blob.blob_ref}),
    ))
}

/// Put independent originals into real custody, varying the source without changing the deal.
pub async fn scan(
    cas: &dyn FileCustodyPort,
    root: &Path,
    ctx: &TenantCtx,
    tag: &str,
    party: &str,
    gross: i64,
) -> Res<Call> {
    let qr = format!(
        "ST00012|Name={tag}|PersonalAcc=40702810200000000001|BankName=Test|BIC=044525225|CorrespAcc=30101810400000000225|Sum={gross}"
    );
    let mut call = upload(cas, root, ctx, qr.as_bytes(), "text/plain").await?;
    call.body["supplierPartyId"] = json!(party);
    Ok(call)
}

/// A second independent operation may confirm an already staged same-blob draft.
pub fn confirm(mut c: Call, n: usize) -> Call {
    c.idempotency.push_str(&format!("-confirm-{n}"));
    c.body["confirmation"] =
        json!({"documentId":doc(n),"item":{"sku":"X","rawName":"abc","okeiGroup":"COUNT"}});
    c
}

/// Fresh command correlation with the original operation key and payload.
pub async fn send(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    c: &Call,
) -> Result<CommandReceipt, ProblemDetails> {
    let mut caller = ctx.clone();
    caller.correlation_id = CommandReceiptId::generate();
    bus.dispatch(
        &caller,
        CommandEnvelope {
            command_key: c.key.into(),
            idempotency_key: c.idempotency.clone(),
            payload: c.body.clone(),
        },
    )
    .await
}

/// Retrieve a single stored draft through the authenticated read port.
pub async fn draft(
    query: &dyn SemanticQuery,
    ctx: &TenantCtx,
    id: &str,
) -> Result<Value, ProblemDetails> {
    Ok(query
        .execute(
            ctx,
            QueryRequest {
                view_key: "docs.ocr_draft".into(),
                filters: json!({"id":id}),
                cursor: None,
                limit: 1,
            },
        )
        .await?
        .data)
}

/// Assert the actual payment decision and amount on a fresh projection.
pub fn check(v: &Value, party: &str, held: bool) -> Res {
    DocumentId::parse(v["draftId"].as_str().ok_or("draft id")?)?;
    assert_eq!(v["orgId"], ORG);
    assert_eq!(v["facts"]["supplierPartyId"], party);
    assert_eq!(
        v["facts"]["amount"],
        json!({"currency":"RUB","minor":"24400000"})
    );
    assert_eq!(v["facts"]["payeeAccount"], "40702810200000000001");
    assert_eq!(v["becQuarantineHold"], held);
    assert_eq!(
        v["block"],
        if held {
            json!("BEC_BANK_ACCOUNT_MISMATCH")
        } else {
            Value::Null
        }
    );
    Ok(())
}
