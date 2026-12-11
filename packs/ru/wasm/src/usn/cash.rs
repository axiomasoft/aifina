//! Pure `#![no_std]` USN cash receipt / advance VAT split & settlement channel CoA resolver.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::json::{JObj, JVal, jcs_obj, req_minor_str, req_obj, req_str};
use crate::localization::{BatchEvalRequest, EvalOutputItem, trace_item};
use crate::math::PackErr;
use crate::vat::codec::wire_money;

/// Evaluates `ru.usn.cash_split` under `aifina:localization@2.0.0`.
pub fn evaluate_cash_split(
    req: &BatchEvalRequest,
    policy: &JObj,
    facts: &JObj,
) -> Result<(Vec<EvalOutputItem>, String), PackErr> {
    let usn_pol = req_obj(policy, "usn")?;
    let channels = req_obj(usn_pol, "settlement_channel_roles")?;
    let coa = req_obj(policy, "coa_profile")?;

    let channel = req_str(facts, "settlement_channel")?;
    let role_key = channels
        .get(channel)
        .and_then(|v| match v {
            JVal::Str(s) => Some(s.as_str()),
            _ => None,
        })
        .ok_or_else(|| {
            PackErr::invalid(format!("unknown capture settlement channel `{channel}`"))
        })?;
    let debit_account = req_str(coa, role_key)?;

    let gross_obj = req_obj(facts, "gross")?;
    let vat_obj = req_obj(facts, "vat")?;
    let ccy = req_str(gross_obj, "currency")?;
    if req_str(vat_obj, "currency")? != ccy {
        return Err(PackErr::invalid("USN cash gross/vat currency mismatch"));
    }
    let gross = req_minor_str(gross_obj, "minor")?;
    let vat = req_minor_str(vat_obj, "minor")?;
    if gross < 0 || vat < 0 || vat > gross {
        return Err(PackErr::invalid("invalid USN cash gross/vat amounts"));
    }
    let net_income = gross - vat;

    let res_jcs = jcs_obj(&[
        ("debit_account", JVal::Str(debit_account.into())),
        ("gross", wire_money(gross, ccy)),
        ("net_income", wire_money(net_income, ccy)),
        ("settlement_channel", JVal::Str(channel.into())),
        ("vat", wire_money(vat, ccy)),
    ]);
    let item = trace_item(
        &req.operation_code,
        &req.effective_date,
        "cash_split",
        res_jcs.clone(),
    );
    Ok((vec![item], res_jcs))
}
