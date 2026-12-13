//! Shared payload builders and guard checks for `settlement_scenario`.

use crate::document_scenario::Call;
use aifina_core::{DocumentId, PartyId, PrefixedUlid};
use serde_json::{Value, json};

pub(super) const STATUTORY: &str =
    include_str!("../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
pub(super) const MANAGEMENT: &str =
    include_str!("../../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

pub(super) fn id(prefix: &str) -> Result<String, String> {
    PrefixedUlid::generate(prefix)
        .map(|p| p.to_string())
        .map_err(|e| e.to_string())
}

pub(super) fn rub(minor: i64) -> Value {
    json!({"minor": minor.to_string(), "currency": "RUB"})
}

pub(crate) fn accounts_94n() -> Value {
    json!({
        "statutoryCashCode": "51",
        "statutoryArCode": "62.01",
        "statutoryArAdvanceCode": "62.02",
        "statutoryApCode": "60.01",
        "statutoryApAdvanceCode": "60.02",
        "statutoryVatPayableCode": "68.02",
        "statutoryArAdvanceVatCode": "76.АВ",
        "statutoryApAdvanceVatCode": "76.ВА",
        "statutoryRevenueCode": "90.01.1",
        "statutoryExpenseCode": "91.02",
        "mgmtCashCode": "M.CASH",
        "mgmtArCode": "M.AR",
        "mgmtAdvInCode": "M.ADV_IN",
        "mgmtApCode": "M.AP",
        "mgmtAdvOutCode": "M.ADV_OUT",
        "mgmtVatPayCode": "M.VAT_PAY",
        "mgmtVatRecCode": "M.VAT_REC",
        "mgmtRevenueCode": "M.REV",
        "mgmtExpenseCode": "M.OPEX"
    })
}

pub(super) fn vat_basis(num: i64, den: i64, exempt: bool) -> Result<Value, String> {
    Ok(json!({
        "rate": {"num": num, "den": den},
        "rounding": "HALF_UP",
        "rateCode": if exempt { "EXEMPT" } else { "STD" },
        "advanceVatInvoiceId": if exempt { Value::Null } else { Value::String(id("doc")?) },
        "taxExempt": exempt
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn invoice_call(
    idem: &str,
    side: &str,
    party: &str,
    contract: &str,
    dir: &str,
    art: &str,
    econ: &str,
    occ: &str,
    minor: i64,
    agency: Option<&str>,
    target_adv: Option<&str>,
) -> Call {
    let mut body = json!({
        "documentId": DocumentId::generate().to_string(),
        "side": side,
        "partyId": party,
        "contractId": contract,
        "economicDate": econ,
        "occurredOn": occ,
        "functionalCurrency": "RUB",
        "amount": rub(minor),
        "buBase": rub(minor),
        "nuBase": rub(minor),
        "fxSettlementMode": "NONE",
        "rounding": "HALF_UP",
        "directionId": dir,
        "articleId": art
    });
    if let Some(a) = agency {
        body["agencyPrincipalPartyId"] = Value::String(a.to_owned());
    }
    if let Some(t) = target_adv {
        body["targetAdvanceId"] = Value::String(t.to_owned());
    }
    Call::new("settlement.invoice.post", idem, body)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn payment_call(
    idem: &str,
    side: &str,
    party: &str,
    contract: &str,
    dir: &str,
    art: &str,
    econ: &str,
    occ: &str,
    minor: i64,
    basis: Option<Value>,
    target_inv: Option<&str>,
) -> Call {
    let mut body = json!({
        "documentId": DocumentId::generate().to_string(),
        "side": side,
        "partyId": party,
        "contractId": contract,
        "economicDate": econ,
        "occurredOn": occ,
        "functionalCurrency": "RUB",
        "amount": rub(minor),
        "buBase": rub(minor),
        "nuBase": rub(minor),
        "fxSettlementMode": "NONE",
        "rounding": "HALF_UP",
        "directionId": dir,
        "articleId": art
    });
    if let Some(b) = basis {
        body["advanceVatBasis"] = b;
    }
    if let Some(t) = target_inv {
        body["targetInvoiceId"] = Value::String(t.to_owned());
    }
    Call::new("settlement.payment.post", idem, body)
}

pub(super) fn find_open_item<'a>(
    items: &'a [Value],
    kind: &str,
    orig_minor: &str,
) -> Result<&'a Value, String> {
    items
        .iter()
        .find(|i| {
            i["itemKind"].as_str() == Some(kind)
                && i["origAmount"]["minor"].as_str() == Some(orig_minor)
        })
        .ok_or_else(|| format!("missing open item kind={kind} orig={orig_minor} in {items:?}"))
}

/// Require the exact decimal minor-unit string and currency in a wire amount.
pub fn assert_money(v: &Value, expected_minor: &str, expected_ccy: &str) -> Result<(), String> {
    if v["minor"].as_str() != Some(expected_minor) || v["currency"].as_str() != Some(expected_ccy) {
        return Err(format!("expected {expected_minor} {expected_ccy}, got {v}"));
    }
    Ok(())
}

pub(super) async fn seed_party_contract(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    tag: &str,
    kind: &str,
) -> Result<(String, String), String> {
    let party = PartyId::generate().to_string();
    let contract = id("cnt")?;
    dispatch(Call::new(
        "party.create",
        &format!("party-{tag}"),
        json!({"id": party, "kind": "org", "name": format!("Party {tag}")}),
    ))
    .await?;
    dispatch(Call::new(
        "party.contract.create",
        &format!("cnt-{tag}"),
        json!({
            "id": contract,
            "partyId": party,
            "number": format!("C-{tag}"),
            "signedOn": "2026-01-01",
            "currency": "RUB",
            "contractKind": kind,
            "fxClauseMode": "NONE",
            "fxSpreadBps": 0
        }),
    ))
    .await?;
    Ok((party, contract))
}

pub(super) async fn run_negative_wire_and_guard_checks(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    party: &str,
    contract: &str,
    dir: &str,
    art: &str,
    allocated_entry_id: &str,
) -> Result<(), String> {
    // 1. Missing advance VAT basis must fail cleanly.
    let (p_neg, c_neg) = seed_party_contract(dispatch, "neg-vat", "BUYER").await?;
    if dispatch(payment_call(
        "neg-missing-vat",
        "AR",
        &p_neg,
        &c_neg,
        dir,
        art,
        "2026-03-01",
        "2026-03-01",
        100_000,
        None,
        None,
    ))
    .await
    .is_ok()
    {
        return Err("missing advance VAT basis must be rejected".to_owned());
    }
    let items_after = query(
        "fin.open_items",
        json!({"bookCode": "RSBU", "partyId": p_neg, "contractId": c_neg}),
    )
    .await?;
    if items_after.as_array().is_some_and(|a| !a.is_empty()) {
        return Err(format!("residue after missing VAT basis: {items_after}"));
    }

    // 2. Caller-injected `accounts` map and spoofed `vatSubaccountCode` must be rejected!
    let mut injected = invoice_call(
        "neg-injected-accounts",
        "AR",
        party,
        contract,
        dir,
        art,
        "2026-03-05",
        "2026-03-05",
        10_000,
        None,
        None,
    );
    injected.body["accounts"] = accounts_94n();
    if dispatch(injected).await.is_ok() {
        return Err("caller-supplied accounts map on invoice must be rejected".to_owned());
    }
    let mut spoofed_basis = vat_basis(22, 122, false)?;
    spoofed_basis["vatSubaccountCode"] = Value::String("51".to_owned());
    if dispatch(payment_call(
        "neg-spoofed-vat-sub",
        "AR",
        &p_neg,
        &c_neg,
        dir,
        art,
        "2026-03-01",
        "2026-03-01",
        10_000,
        Some(spoofed_basis),
        None,
    ))
    .await
    .is_ok()
    {
        return Err("spoofed vatSubaccountCode must be rejected".to_owned());
    }

    // 3. Bad wire Money JSON (numeric minor, float minor, missing currency, overflow).
    let bad_moneys = [
        json!({"minor": 10000, "currency": "RUB"}),
        json!({"minor": "100.50", "currency": "RUB"}),
        json!({"minor": "10000"}),
        json!({"minor": "99999999999999999999999999", "currency": "RUB"}),
    ];
    for (idx, bad) in bad_moneys.into_iter().enumerate() {
        let mut call = invoice_call(
            &format!("neg-money-{idx}"),
            "AR",
            party,
            contract,
            dir,
            art,
            "2026-03-05",
            "2026-03-05",
            10_000,
            None,
            None,
        );
        call.body["amount"] = bad;
        if dispatch(call).await.is_ok() {
            return Err(format!("bad wire Money #{idx} must be rejected"));
        }
    }

    // 4. Cross-currency without FX (USD payment targeting RUB contract invoice).
    let mut usd_call = payment_call(
        "neg-usd-on-rub",
        "AR",
        party,
        contract,
        dir,
        art,
        "2026-03-06",
        "2026-03-06",
        10_000,
        Some(vat_basis(0, 1, true)?),
        None,
    );
    usd_call.body["amount"] = json!({"minor": "10000", "currency": "USD"});
    usd_call.body["targetInvoiceId"] = Value::String(id("oit")?);
    if dispatch(usd_call).await.is_ok() {
        return Err("cross-currency / unknown targetInvoiceId payment must be rejected".to_owned());
    }

    // 5. Storno of an entry with active settlement allocation must fail (ERR_STORNO_REQUIRES_UNALLOCATION).
    if dispatch(Call::new(
        "ledger.red_storno",
        "neg-storno-allocated",
        json!({"entryId": allocated_entry_id, "occurredOn": "2026-03-08", "reason": "blocked"}),
    ))
    .await
    .is_ok()
    {
        return Err(
            "storno of allocated entry must fail with ERR_STORNO_REQUIRES_UNALLOCATION".to_owned(),
        );
    }
    Ok(())
}

pub(super) async fn verify_extra_dim_permutation(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
) -> Result<(), String> {
    let item_dim = id("itm")?;
    let wh_dim = id("whs")?;
    for (kind, target) in [("ITEM", &item_dim), ("WAREHOUSE", &wh_dim)] {
        dispatch(Call::new(
            "org.identity.register",
            &format!("id-{kind}"),
            json!({"id": id("lnk")?, "externalSystem": "EXT_CRM", "entityKind": kind, "externalId": kind, "internalId": target, "validFrom": 1000}),
        ))
        .await?;
    }
    dispatch(Call::new(
        "coa.dimension_set.intern",
        "dim-order-a",
        json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": item_dim}, {"dimTypeCode": "WAREHOUSE", "targetUlid": wh_dim}]}),
    ))
    .await?;
    dispatch(Call::new(
        "coa.dimension_set.intern",
        "dim-order-b",
        json!({"dimensions": [{"dimTypeCode": "WAREHOUSE", "targetUlid": wh_dim}, {"dimTypeCode": "ITEM", "targetUlid": item_dim}]}),
    ))
    .await?;
    let sets = query(
        "coa.dimension_set.by_target",
        json!({"dimTypeCode": "ITEM", "targetUlid": item_dim}),
    )
    .await?;
    if sets.as_array().map(Vec::len) != Some(1) {
        return Err(format!(
            "expected 1 interned dimension set for permuted keys, got {sets}"
        ));
    }
    Ok(())
}
