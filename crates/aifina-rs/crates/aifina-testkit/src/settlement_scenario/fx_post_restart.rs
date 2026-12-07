//! Post-restart FX scenario checks: replay/conflict, `FX-363FZ-005` partial settlements,
//! AP unallocation restoring bases, UE `FIXED_RATE` / 1-kopeck tail, and USN conversion spreads.

use aifina_core::DocumentId;
use serde_json::{Value, json};

use crate::document_scenario::Call;

use super::checks::{assert_money, find_open_item};
use super::fx::FxScenarioState;
use super::fx_helpers::{fx_pay, fx_policy_call, money_val};

impl FxScenarioState {
    /// Runs FX Part 2 AFTER host restart: replay/conflict, `FX-363FZ-005` partial settlements
    /// (`-3M BU / +1M NU` then full `0`-kopeck closure with `sum_bu == sum_nu`), AP unallocation
    /// restoring bases, UE `FIXED_RATE` & 1-kopeck final tail, and USN conversion spreads + spot.
    pub async fn exercise_fx_after_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let (_, replayed) = dispatch(self.replay_reval_call.clone()).await?;
        if !replayed {
            return Err("Stage 2 close call must replay idempotently after restart".into());
        }
        let mut bad = self.replay_reval_call.clone();
        bad.body["evalDate"] = Value::String("2026-04-30".into());
        if dispatch(bad).await.is_ok() {
            return Err("conflicting Stage 2 payload on same key must fail".into());
        }

        // 1. FX-363FZ-005 partial payment #1 (5_000 USD @ 92.00 on 2026-04-15) -> -3M BU & +1M NU!
        dispatch(fx_pay(
            "fx-ar-pay1",
            "AR",
            &self.ar_party,
            &self.ar_contract,
            &self.dir,
            &self.art,
            "2026-04-15",
            500_000,
            "USD",
            "MONETARY_SPOT",
            None,
            false,
        ))
        .await?;
        let ar_mid = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "openItemId": self.ar_item_id}),
        )
        .await?;
        let mid_row = ar_mid.as_array().and_then(|a| a.first()).ok_or("ar mid")?;
        assert_money(&mid_row["openAmount"], "500000", "USD")?;
        assert_money(&mid_row["openBuBase"], "46000000", "RUB")?;
        assert_money(&mid_row["openNuBase"], "45000000", "RUB")?;

        let pay1_aud = query(
            "fin.fx_revaluations",
            json!({"bookCode": "RSBU", "openItemId": self.ar_item_id, "evalDate": "2026-04-15"}),
        )
        .await?;
        let f1 = pay1_aud
            .as_array()
            .and_then(|a| a.first())
            .ok_or("missing 2026-04-15 audit")?;
        assert_money(&f1["deltaBu"], "-3000000", "RUB")?;
        assert_money(&f1["deltaNuRealized"], "1000000", "RUB")?;
        assert_money(&f1["settledNuHist"], "45000000", "RUB")?;
        if f1["buEntryId"].as_str().is_none()
            || f1["nuEntryId"].as_str().is_none()
            || f1["buEntryId"] == f1["nuEntryId"]
        {
            return Err(format!(
                "expected distinct BU & NU entries on opposite signs: {f1}"
            ));
        }

        // 2. FX-363FZ-005 partial payment #2 (5_000 USD @ 93.00) -> 0 residual & sum_bu == sum_nu!
        dispatch(fx_pay(
            "fx-ar-pay2",
            "AR",
            &self.ar_party,
            &self.ar_contract,
            &self.dir,
            &self.art,
            "2026-04-20",
            500_000,
            "USD",
            "MONETARY_SPOT",
            None,
            false,
        ))
        .await?;
        let ar_end = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "openItemId": self.ar_item_id}),
        )
        .await?;
        let end_row = ar_end.as_array().and_then(|a| a.first()).ok_or("ar end")?;
        assert_money(&end_row["openAmount"], "0", "USD")?;
        assert_money(&end_row["openBuBase"], "0", "RUB")?;
        assert_money(&end_row["openNuBase"], "0", "RUB")?;
        assert_money(&end_row["openVat"], "0", "USD")?;
        let all_ar_aud = query(
            "fin.fx_revaluations",
            json!({"bookCode": "RSBU", "openItemId": self.ar_item_id}),
        )
        .await?;
        let (mut sum_bu, mut sum_nu) = (0_i64, 0_i64);
        for row in all_ar_aud.as_array().ok_or("all aud")? {
            sum_bu += row["deltaBu"]["minor"]
                .as_str()
                .ok_or("dbu")?
                .parse::<i64>()
                .map_err(|e| e.to_string())?;
            sum_nu += row["deltaNuRealized"]["minor"]
                .as_str()
                .ok_or("dnu")?
                .parse::<i64>()
                .map_err(|e| e.to_string())?;
        }
        if sum_bu != 2_500_000 || sum_nu != 2_500_000 {
            return Err(format!(
                "BU/NU cumulative mismatch: sum_bu={sum_bu} sum_nu={sum_nu}"
            ));
        }

        // 3. Reverse AP partial payment + unallocate restores exact pre-payment bases (95M / 90M)!
        dispatch(fx_pay(
            "fx-ap-pay1",
            "AP",
            &self.ap_party,
            &self.ap_contract,
            &self.dir,
            &self.art,
            "2026-04-15",
            500_000,
            "USD",
            "MONETARY_SPOT",
            None,
            false,
        ))
        .await?;
        let ap_items = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": self.ap_party, "contractId": self.ap_contract}),
        )
        .await?;
        let ap_id =
            find_open_item(ap_items.as_array().ok_or("ap arr")?, "AP_BILL", "1000000")?["id"]
                .as_str()
                .ok_or("ap id")?
                .to_owned();
        let batches = query("fin.settlement_batches", json!({"openItemId": ap_id})).await?;
        let ap_bid = batches
            .as_array()
            .and_then(|a| a.first())
            .and_then(|b| b["batch"]["id"].as_str())
            .ok_or("ap batch id")?
            .to_owned();
        dispatch(Call::new(
            "settlement.batch.unallocate",
            "fx-ap-unalloc",
            json!({"batchId": ap_bid, "occurredOn": "2026-04-16", "reason": "fx_undo"}),
        ))
        .await?;
        let ap_restored = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "openItemId": ap_id}),
        )
        .await?;
        let apr = ap_restored
            .as_array()
            .and_then(|a| a.first())
            .ok_or("ap restored")?;
        assert_money(&apr["openAmount"], "1000000", "USD")?;
        assert_money(&apr["openBuBase"], "95000000", "RUB")?;
        assert_money(&apr["openNuBase"], "90000000", "RUB")?;

        // 4. UE FIXED_RATE & UE 1-kopeck final tail settle cleanly to 0!
        dispatch(fx_pay(
            "fx-ue-fix-pay",
            "AR",
            &self.ue_fix_party,
            &self.ue_fix_contract,
            &self.dir,
            &self.art,
            "2026-04-15",
            8_900_000,
            "RUB",
            "UE_CONTRACT_RATE",
            None,
            false,
        ))
        .await?;
        let fix_after = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": self.ue_fix_party, "contractId": self.ue_fix_contract}),
        )
        .await?;
        assert_money(
            &find_open_item(fix_after.as_array().ok_or("fix")?, "AR_INVOICE", "100000")?["openAmount"],
            "0",
            "USD",
        )?;

        dispatch(fx_pay(
            "fx-ue-tail-pay",
            "AR",
            &self.ue_tail_party,
            &self.ue_tail_contract,
            &self.dir,
            &self.art,
            "2026-04-10",
            9_233_334,
            "RUB",
            "UE_CONTRACT_RATE",
            None,
            true,
        ))
        .await?;
        let tail_after = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": self.ue_tail_party, "contractId": self.ue_tail_contract}),
        )
        .await?;
        let ti = find_open_item(tail_after.as_array().ok_or("tail")?, "AR_INVOICE", "100000")?;
        assert_money(&ti["openAmount"], "0", "USD")?;
        assert_money(&ti["openBuBase"], "0", "RUB")?;
        assert_money(&ti["openNuBase"], "0", "RUB")?;

        // 5. USN Income-Expense conversion spreads & spot 52 revaluation (NU == 0)!
        dispatch(fx_policy_call("fx-pol-usn-on", "USN_INCOME_EXPENSE", true)).await?;
        let conv = |idem: &str, side: &str, bank: i64| {
            Call::new(
                "ledger.fx.convert",
                idem,
                json!({
                    "documentId": DocumentId::generate().to_string(),
                    "side": side, "dealDate": "2026-05-10",
                    "foreignAmount": money_val(100, "USD"), "bankAmount": money_val(bank, "RUB"),
                    "rounding": "HALF_UP", "directionId": self.dir, "articleId": self.art
                }),
            )
        };
        dispatch(conv("fx-conv-buy-loss-on", "BUY_FOREIGN", 10_100)).await?;
        dispatch(conv("fx-conv-sell-gain", "SELL_FOREIGN", 10_100)).await?;
        dispatch(conv("fx-conv-parity", "SELL_FOREIGN", 10_000)).await?;

        dispatch(Call::new(
            "ledger.fx.revalue",
            "fx-spot-52",
            json!({
                "bookCode": "RSBU", "trigger": "ACCOUNT_OPERATION", "evalDate": "2026-05-10",
                "functionalCurrency": "RUB", "sourceId": "spot-52-2026-05-10", "includeOpenItems": false,
                "rounding": "HALF_UP",
                "spotTargets": [{"accountCode": "52", "currency": "USD", "directionId": self.dir, "articleId": self.art}]
            }),
        ))
        .await?;
        let spot_aud = query(
            "fin.fx_revaluations",
            json!({"bookCode": "RSBU", "evalDate": "2026-05-10"}),
        )
        .await?;
        for r in spot_aud.as_array().ok_or("spot aud")? {
            assert_money(&r["deltaNuRealized"], "0", "RUB")?;
        }

        dispatch(fx_policy_call(
            "fx-pol-usn-off",
            "USN_INCOME_EXPENSE",
            false,
        ))
        .await?;
        dispatch(conv("fx-conv-buy-loss-off", "BUY_FOREIGN", 10_100)).await?;
        Ok(())
    }
}
