//! Three independent opening positions at 20%, remeasured at the reporting rate.
use crate::support::{metadata, minor, money, run};
use aifina_pack_ru_wasm::{json::req_str, math::PackErr, vat::DeltaOut};

pub(super) fn portfolio(
    rate: i64,
    profit: i64,
    positions: [[i64; 3]; 3],
) -> Result<Vec<DeltaOut>, PackErr> {
    let mut items = Vec::new();
    for ((channel, kind), [opening, carrying, basis]) in [
        ("PNL", "LOSS_CARRYFORWARD"),
        ("OCI", "ASSET"),
        ("EQUITY", "LIABILITY"),
    ]
    .into_iter()
    .zip(positions)
    {
        // Opening TD is in whole rubles, the two closing inputs in kopecks.
        items.push(format!(
            r#"{{"origin_channel":"{channel}","kind":"{kind}","opening_td":{},"opening_ona":{},"opening_ono":{},"carrying_amount":{},"tax_base":{}}}"#,
            money(opening * 100), money((-opening).max(0) * 20), money(opening.max(0) * 20),
            money(carrying), money(basis)
        ));
    }
    let body = format!(
        r#""reporting_date":"2026-12-31","old_rate_num":20,"old_rate_den":100,"new_rate_num":{rate},"new_rate_den":100,"accounting_profit_before_tax":{},"current_cit_declaration":{},"balance_items":[{}]"#,
        money(profit),
        money(0),
        items.join(",")
    );
    run("RU_OSNO_PBU18_121N", &body)
}

pub(super) fn channels(ds: &[DeltaOut]) -> Result<[i64; 3], PackErr> {
    assert_eq!(ds.len(), 4);
    let mut amounts = [0; 3];
    for (i, (channel, account)) in [("PNL", "99.02.О"), ("OCI", "83"), ("EQUITY", "84")]
        .into_iter()
        .enumerate()
    {
        let d = &ds[i];
        let m = metadata(d)?;
        assert_eq!(d.entry_kind, "BOOK_TAX_DIFF_TEMP");
        assert_eq!(req_str(&m, "channel")?, channel);
        assert_eq!(req_str(&m, "channel_account")?, account);
        amounts[i] = i64::from(d.sign) * d.tax_minor;
        assert_eq!(minor(&m, "net_change")?, amounts[i]);
        assert_eq!(
            minor(&m, "period_movement_net")? + minor(&m, "rate_change_net")?,
            amounts[i]
        );
        assert_eq!(
            d.gl_account_code.as_deref(),
            Some(if amounts[i] < 0 { "77" } else { "09" })
        );
    }
    let m = metadata(&ds[0])?;
    assert_eq!(
        minor(&m, "total_delta_ona")? - minor(&m, "total_delta_ono")?,
        amounts.iter().sum::<i64>()
    );
    Ok(amounts)
}
