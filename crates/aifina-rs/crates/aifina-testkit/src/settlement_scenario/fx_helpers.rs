//! Shared FX reference seeding, legacy P3.4 SQLite DDL, and typed command builders.

use aifina_core::{BusinessDate, DocumentId, OrgId, PartyId};
use serde_json::{Value, json};

use crate::document_scenario::Call;

use super::checks::id;

pub(super) const STAGE2_RUNS: [&str; 2] = [
    "mcr_01J00000000000000000000031",
    "mcr_01J00000000000000000000032",
];

/// A completed Stage 2 rerun records a reversal of the prior valuation and its replacement.
pub(super) fn rerun_facts(rows: &Value) -> Result<(&Value, &Value), String> {
    let rows = rows.as_array().ok_or("missing Stage 2 audit facts")?;
    if rows.len() != 2 {
        return Err(format!("expected two Stage 2 audit facts, got {rows:?}"));
    }
    let reversal = rows
        .iter()
        .find(|r| r["reversalOfId"].is_string())
        .ok_or("missing prior Stage 2 reversal")?;
    let replacement = rows
        .iter()
        .find(|r| r["reversalOfId"].is_null())
        .ok_or("missing Stage 2 replacement")?;
    Ok((reversal, replacement))
}

const PACK_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RULE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Compiles the legacy P3.4 `fin_open_item` SQLite STRICT DDL (`open_bu <= orig_bu` CHECK)
/// for testing the filled-DB table rebuild upgrade path.
pub fn legacy_p34_open_item_sqlite_ddl() -> Result<String, String> {
    let spec = aifina_schema_gen::settlement_tables::new_tables()
        .into_iter()
        .find(|t| t.name == "fin_open_item")
        .ok_or("missing fin_open_item spec")?;
    Ok(
        aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)
            .map_err(|e| e.to_string())?
            .replace(
                "CHECK (((fx_settlement_mode = 'NONE' OR item_kind IN ('AR_ADVANCE', 'AP_ADVANCE')) AND open_bu_base_minor <= orig_bu_base_minor AND open_nu_base_minor <= orig_nu_base_minor) OR (fx_settlement_mode <> 'NONE' AND item_kind NOT IN ('AR_ADVANCE', 'AP_ADVANCE')))",
                "CHECK (open_bu_base_minor <= orig_bu_base_minor AND open_nu_base_minor <= orig_nu_base_minor)",
            ),
    )
}

/// Seed shared currency quotes and the two running March close jobs used by the FX scenario.
pub fn seed_fx_reference_sql(postgres: bool, org: &OrgId) -> Result<String, String> {
    let tbl_cur = if postgres {
        "public.ref_currency"
    } else {
        "ref_currency"
    };
    let tbl_rate = if postgres {
        "public.ref_exchange_rate"
    } else {
        "ref_exchange_rate"
    };
    let mut sql = String::new();
    for (idx, (code, num, exp)) in [
        ("RUB", "643", 2),
        ("USD", "840", 2),
        ("EUR", "978", 2),
        ("CNY", "156", 2),
        ("JPY", "392", 0),
        ("KWD", "414", 3),
    ]
    .into_iter()
    .enumerate()
    {
        let cid = format!("cur_01J0000000000000000000001{idx}");
        sql.push_str(&format!(
            "INSERT INTO {tbl_cur} (id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
             VALUES ('{cid}','{code}','{num}',{exp},'HALF_UP','HALF_UP',1000) ON CONFLICT DO NOTHING;\n"
        ));
    }
    let quotes = [
        ("USD", "RUB", "2026-03-01", 88_000_000_000_i64, 1_i64),
        ("USD", "RUB", "2026-03-10", 90_000_000_000, 1),
        ("USD", "RUB", "2026-03-12", 92_500_000_000, 1),
        ("USD", "RUB", "2026-03-31", 95_000_000_000, 1),
        ("USD", "RUB", "2026-04-08", 91_000_000_000, 1),
        ("USD", "RUB", "2026-04-10", 92_333_333_333, 1),
        ("USD", "RUB", "2026-04-11", 90_000_000_000, 1),
        ("USD", "RUB", "2026-04-12", 90_500_000_000, 1),
        ("USD", "RUB", "2026-04-15", 92_000_000_000, 1),
        ("USD", "RUB", "2026-04-20", 93_000_000_000, 1),
        ("USD", "RUB", "2026-05-10", 100_000_000_000, 1),
        ("USD", "EUR", "2026-03-01", 920_000_000, 1),
        ("EUR", "RUB", "2026-03-01", 98_000_000_000, 1),
        ("EUR", "RUB", "2026-03-31", 102_000_000_000, 1),
        ("JPY", "RUB", "2026-03-01", 60_000_000_000, 100),
    ];
    for (idx, (from, to, date_s, rate, scale)) in quotes.into_iter().enumerate() {
        let rid = format!("fxq_01J000000000000000000000{idx:02}");
        let ms = BusinessDate::parse(date_s)
            .and_then(BusinessDate::to_utc_midnight_ms)
            .map_err(|e| e.to_string())?;
        sql.push_str(&format!(
            "INSERT INTO {tbl_rate} (id,created_at,currency_from,currency_to,rate_type,rate_date,source,rate_nano,unit_scale,method) \
             VALUES ('{rid}',1000,'{from}','{to}','CBR_OFFICIAL',{ms},'CBR',{rate},{scale},'DIRECT') ON CONFLICT DO NOTHING;\n"
        ));
    }
    for run in STAGE2_RUNS {
        sql.push_str(&format!(
            "INSERT INTO fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
             VALUES ('{run}','{org}','RSBU','2026-03','{}','RUNNING',1) ON CONFLICT (org_id,id) DO NOTHING;\n",
            "a".repeat(64)
        ));
    }
    Ok(sql)
}

/// Builds a `ledger.fx.policy.configure` call pinning OSNO or USN policy and statutory transit `57.01`.
pub fn fx_policy_call(idem: &str, tax_sys: &str, allow_usn_exp: bool) -> Call {
    Call::new(
        "ledger.fx.policy.configure",
        idem,
        json!({
            "effectiveOn": "2026-01-01",
            "config": {
                "policy": {
                    "taxSystem": tax_sys,
                    "taxDeferralOnMonetaryReval": tax_sys == "OSNO",
                    "taxDeferralEndDate": if tax_sys == "OSNO" { Value::String("2029-12-31".into()) } else { Value::Null },
                    "usnFxSpreadExpenseAllowed": allow_usn_exp,
                    "mgmtRevalEnabled": true,
                    "fxGainAccountCode": "91.01",
                    "fxLossAccountCode": "91.02",
                    "ociEquityAccountCode": "83.01",
                    "fxTransitAccountCode": "57.01",
                    "mgmtFxGainAccountCode": "M.REV",
                    "mgmtFxLossAccountCode": "M.FIN_EXP",
                    "mgmtFxTransitAccountCode": "M.CASH",
                    "packSha256": PACK_SHA,
                    "ruleSnapshotHash": RULE_SHA
                },
                "accounts": {
                    "fxCashCode": "52", "fxArCode": "62.21", "fxArAdvanceCode": "62.22",
                    "fxApCode": "60.21", "fxApAdvanceCode": "60.22", "ueArCode": "62.31",
                    "ueArAdvanceCode": "62.32", "ueApCode": "60.31", "ueApAdvanceCode": "60.32"
                }
            }
        }),
    )
}

pub(super) async fn seed_fx_party_contract(
    dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
    tag: &str,
    kind: &str,
    ccy: &str,
    clause: &str,
    fixed_rate: Option<i64>,
) -> Result<(String, String), String> {
    let party = PartyId::generate().to_string();
    let contract = id("cnt")?;
    dispatch(Call::new(
        "party.create",
        &format!("fx-p-{tag}"),
        json!({"id": party, "kind": "org", "name": format!("FX {tag}")}),
    ))
    .await?;
    let mut cbody = json!({
        "id": contract, "partyId": party, "number": format!("FX-{tag}"),
        "signedOn": "2026-01-01", "currency": ccy, "contractKind": kind,
        "fxClauseMode": clause, "fxSpreadBps": 0
    });
    if let Some(r) = fixed_rate {
        cbody["fxFixedRateNano"] = json!(r);
    }
    dispatch(Call::new(
        "party.contract.create",
        &format!("fx-c-{tag}"),
        cbody,
    ))
    .await?;
    Ok((party, contract))
}

pub(super) fn money_val(minor: i64, ccy: &str) -> Value {
    json!({"minor": minor.to_string(), "currency": ccy})
}

#[expect(clippy::too_many_arguments, reason = "shared FX invoice test builder")]
pub(super) fn fx_inv(
    idem: &str,
    side: &str,
    party: &str,
    contract: &str,
    dir: &str,
    art: &str,
    day: &str,
    amt: i64,
    ccy: &str,
    mode: &str,
) -> Call {
    Call::new(
        "settlement.invoice.post",
        idem,
        json!({
            "documentId": DocumentId::generate().to_string(),
            "side": side, "partyId": party, "contractId": contract,
            "economicDate": day, "occurredOn": day, "functionalCurrency": "RUB",
            "amount": money_val(amt, ccy), "buBase": money_val(amt, "RUB"), "nuBase": money_val(amt, "RUB"),
            "fxSettlementMode": mode, "rounding": "HALF_UP",
            "directionId": dir, "articleId": art
        }),
    )
}

/// Builds a `settlement.payment.post` command for FX or UE settlement tests.
#[expect(clippy::too_many_arguments, reason = "shared FX payment test builder")]
pub fn fx_pay(
    idem: &str,
    side: &str,
    party: &str,
    contract: &str,
    dir: &str,
    art: &str,
    day: &str,
    amt: i64,
    ccy: &str,
    mode: &str,
    basis: Option<Value>,
    is_final: bool,
) -> Call {
    let mut b = json!({
        "documentId": DocumentId::generate().to_string(),
        "side": side, "partyId": party, "contractId": contract,
        "economicDate": day, "occurredOn": day, "functionalCurrency": "RUB",
        "amount": money_val(amt, ccy), "buBase": money_val(amt, "RUB"), "nuBase": money_val(amt, "RUB"),
        "fxSettlementMode": mode, "rounding": "HALF_UP",
        "directionId": dir, "articleId": art, "isFinalPayment": is_final
    });
    if let Some(v) = basis {
        b["advanceVatBasis"] = v;
    }
    Call::new("settlement.payment.post", idem, b)
}
