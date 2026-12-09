//! Post-restart settlement scenario verification (replay/conflict, tranches 2-3, transitional,
//! unallocation including 1-leg WRITE_OFF reversal, contract-accurate tripartite netting,
//! genuine post-first-leg rollback, and PG race/HTTP call builders).

use crate::document_scenario::Call;
use aifina_core::{DocumentId, PartyId};
use serde_json::{Value, json};

use super::SettlementScenario;
use super::checks::{
    assert_money, find_open_item, invoice_call, payment_call, rub, seed_party_contract,
};
use super::checks_extra::verify_post_first_leg_rollback;

impl SettlementScenario {
    /// Runs Part 2 AFTER host restart: idempotent replay + conflict, Tranches 2-3 (0-kopeck),
    /// transitional advance clearing, unallocation (including 1-leg WRITE_OFF), tripartite netting
    /// with contract-filtered GL checks, and genuine post-first-leg rollback.
    pub async fn exercise_after_restart(
        &self,
        mut dispatch: impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        mut query: impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let (replayed_id, was_replayed) = dispatch(self.replay_call.clone()).await?;
        if !was_replayed || replayed_id != self.replay_entry_id {
            return Err(format!(
                "expected replay ({}, true), got ({replayed_id}, {was_replayed})",
                self.replay_entry_id
            ));
        }
        let mut mutated = self.replay_call.clone();
        mutated.body["amount"] = rub(333_334);
        if dispatch(mutated).await.is_ok() {
            return Err("conflicting idempotency replay after restart must fail".to_owned());
        }

        for (side, p, c, prefix) in [
            ("AR", &self.ar_tel_party, &self.ar_tel_contract, "ar"),
            ("AP", &self.ap_tel_party, &self.ap_tel_contract, "ap"),
        ] {
            for (tag, day, amt) in [("t2", "2026-03-03", 333_333), ("t3", "2026-03-04", 333_334)] {
                dispatch(self.inv(&format!("{prefix}-tel-{tag}"), side, p, c, day, amt, None))
                    .await?;
            }
            let items = query(
                "fin.open_items",
                json!({"bookCode": "RSBU", "partyId": p, "contractId": c}),
            )
            .await?;
            for item in items.as_array().ok_or("tel items")? {
                assert_money(&item["openAmount"], "0", "RUB")?;
                assert_money(&item["openVat"], "0", "RUB")?;
            }
        }

        for (i, amt) in [4_000_000_i64, 4_000_000, 4_000_000]
            .into_iter()
            .enumerate()
        {
            let day = format!("2026-03-0{}", i + 2);
            dispatch(self.inv(
                &format!("trans-t{i}"),
                "AR",
                &self.trans_party,
                &self.trans_contract,
                &day,
                amt,
                None,
            ))
            .await?;
        }
        let titems = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": self.trans_party, "contractId": self.trans_contract}),
        )
        .await?;
        for item in titems.as_array().ok_or("trans items")? {
            assert_money(&item["openAmount"], "0", "RUB")?;
            assert_money(&item["openVat"], "0", "RUB")?;
        }

        self.verify_unallocate_and_write_off(&mut dispatch, &mut query)
            .await?;
        self.verify_tripartite_netting(&mut dispatch, &mut query)
            .await?;
        verify_post_first_leg_rollback(&mut dispatch, &mut query, &self.dir, &self.art).await?;
        super::paging::verify_keyset_pages(&mut query).await
    }

    async fn verify_unallocate_and_write_off(
        &self,
        dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let (wo_p, wo_c) = seed_party_contract(dispatch, "wo", "BUYER").await?;
        dispatch(self.inv("wo-inv", "AR", &wo_p, &wo_c, "2026-03-01", 200_000, None)).await?;
        dispatch(payment_call(
            "wo-pay",
            "AR",
            &wo_p,
            &wo_c,
            &self.dir,
            &self.art,
            "2026-03-02",
            "2026-03-02",
            200_000,
            None,
            None,
        ))
        .await?;
        let wo_items = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": wo_p, "contractId": wo_c}),
        )
        .await?;
        let wo_inv_id =
            find_open_item(wo_items.as_array().ok_or("wo arr")?, "AR_INVOICE", "200000")?["id"]
                .as_str()
                .ok_or("id")?
                .to_owned();
        let allocs = query("fin.settlement_allocations", json!({})).await?;
        let bid = allocs
            .as_array()
            .and_then(|a| {
                a.iter()
                    .find(|r| r["invoiceItemId"].as_str() == Some(wo_inv_id.as_str()))
            })
            .and_then(|r| r["id"].as_str())
            .ok_or("missing batch id in fin.settlement_allocations")?
            .to_owned();

        dispatch(Call::new(
            "settlement.batch.unallocate",
            "wo-unalloc-1",
            json!({"batchId": bid, "occurredOn": "2026-03-03", "reason": "correction"}),
        ))
        .await?;
        if dispatch(Call::new(
            "settlement.batch.unallocate",
            "wo-unalloc-2",
            json!({"batchId": bid, "occurredOn": "2026-03-03", "reason": "dup"}),
        ))
        .await
        .is_ok()
        {
            return Err("second unallocation must fail".to_owned());
        }
        let wo_body = |reason: &str| {
            json!({
                "openItemId": wo_inv_id,
                "occurredOn": "2026-03-05",
                "reason": reason,
                "directionId": self.dir,
                "articleId": self.art,
                "functionalCurrency": "RUB"
            })
        };
        if dispatch(Call::new(
            "settlement.item.write_off",
            "wo-bad",
            wo_body(" "),
        ))
        .await
        .is_ok()
        {
            return Err("empty write-off reason must fail".to_owned());
        }
        dispatch(Call::new(
            "settlement.item.write_off",
            "wo-ok",
            wo_body("statute_of_limitations"),
        ))
        .await?;
        let wo_after = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": wo_p, "contractId": wo_c}),
        )
        .await?;
        assert_money(
            &find_open_item(wo_after.as_array().ok_or("arr")?, "AR_INVOICE", "200000")?["openAmount"],
            "0",
            "RUB",
        )?;

        // Reverse the 1-leg WRITE_OFF via UNALLOCATION and verify item reopens to OPEN 200_000!
        let batches = query("fin.settlement_batches", json!({})).await?;
        let wo_bid = batches
            .as_array()
            .ok_or("batches")?
            .iter()
            .find(|b| {
                b["batch"]["batchKind"].as_str() == Some("WRITE_OFF")
                    && b["legs"].as_array().is_some_and(|ls| {
                        ls.len() == 1 && ls[0]["openItemId"].as_str() == Some(&wo_inv_id)
                    })
            })
            .and_then(|b| b["batch"]["id"].as_str())
            .ok_or("missing 1-leg WRITE_OFF batch")?
            .to_owned();
        dispatch(Call::new(
            "settlement.batch.unallocate",
            "wo-unalloc-writeoff",
            json!({"batchId": wo_bid, "occurredOn": "2026-03-06", "reason": "reverse_write_off"}),
        ))
        .await?;
        let wo_reopened = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": wo_p, "contractId": wo_c}),
        )
        .await?;
        let item = find_open_item(wo_reopened.as_array().ok_or("arr")?, "AR_INVOICE", "200000")?;
        if item["status"].as_str() != Some("OPEN") {
            return Err(format!(
                "expected OPEN after reversing WRITE_OFF, got {item}"
            ));
        }
        assert_money(&item["openAmount"], "200000", "RUB")
    }

    async fn verify_tripartite_netting(
        &self,
        dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let (net_a_p, net_a_c) = seed_party_contract(dispatch, "net-a", "BUYER").await?;
        let (net_b_p, net_b_c) = seed_party_contract(dispatch, "net-b", "SUPPLIER").await?;
        let ag_principal = PartyId::generate().to_string();
        dispatch(Call::new(
            "party.create",
            "ag-principal",
            json!({"id": ag_principal, "kind": "org", "name": "Principal"}),
        ))
        .await?;
        dispatch(self.inv(
            "net-ar",
            "AR",
            &net_a_p,
            &net_a_c,
            "2026-03-01",
            300_000,
            None,
        ))
        .await?;
        dispatch(self.inv(
            "net-ag",
            "AR",
            &net_a_p,
            &net_a_c,
            "2026-03-01",
            100_000,
            Some(&ag_principal),
        ))
        .await?;
        dispatch(self.inv(
            "net-ap",
            "AP",
            &net_b_p,
            &net_b_c,
            "2026-03-01",
            300_000,
            None,
        ))
        .await?;
        let q_items = |p: &str, c: &str| json!({"bookCode": "RSBU", "partyId": p, "contractId": c});
        let net_a_items = query("fin.open_items", q_items(&net_a_p, &net_a_c)).await?;
        let net_b_items = query("fin.open_items", q_items(&net_b_p, &net_b_c)).await?;
        let item_id = |v: &Value, kind: &str, orig: &str| -> Result<String, String> {
            find_open_item(v.as_array().ok_or("items")?, kind, orig)?["id"]
                .as_str()
                .ok_or_else(|| "missing id".to_owned())
                .map(ToOwned::to_owned)
        };
        let ar_own_id = item_id(&net_a_items, "AR_INVOICE", "300000")?;
        let ar_ag_id = item_id(&net_a_items, "AR_INVOICE", "100000")?;
        let ap_own_id = item_id(&net_b_items, "AP_BILL", "300000")?;

        let net_body = |dr_id: &str, cr_id: &str, amt: i64| {
            json!({
                "documentId": DocumentId::generate().to_string(),
                "occurredOn": "2026-03-05",
                "directionId": self.dir,
                "articleId": self.art,
                "functionalCurrency": "RUB",
                "debitLegs": [{"openItemId": dr_id, "amount": rub(amt)}],
                "creditLegs": [{"openItemId": cr_id, "amount": rub(amt)}],
                "rounding": "HALF_UP"
            })
        };
        if dispatch(Call::new(
            "settlement.tripartite.net",
            "net-bad-ag",
            net_body(&ar_ag_id, &ap_own_id, 100_000),
        ))
        .await
        .is_ok()
        {
            return Err("mixing agency and own items in netting must fail".to_owned());
        }
        dispatch(Call::new(
            "settlement.tripartite.net",
            "net-ok",
            net_body(&ar_own_id, &ap_own_id, 300_000),
        ))
        .await?;
        let net_a_after = query("fin.open_items", q_items(&net_a_p, &net_a_c)).await?;
        let net_b_after = query("fin.open_items", q_items(&net_b_p, &net_b_c)).await?;
        assert_money(
            &find_open_item(net_a_after.as_array().ok_or("a")?, "AR_INVOICE", "300000")?["openAmount"],
            "0",
            "RUB",
        )?;
        assert_money(
            &find_open_item(net_a_after.as_array().ok_or("a")?, "AR_INVOICE", "100000")?["openAmount"],
            "100000",
            "RUB",
        )?;
        assert_money(
            &find_open_item(net_b_after.as_array().ok_or("b")?, "AP_BILL", "300000")?["openAmount"],
            "0",
            "RUB",
        )?;

        // Verify contract-filtered GL balances on BOTH Party A (62.01) AND Party B (60.01)!
        let q_bal = |p: &str, c: &str| json!({"bookCode": "RSBU", "currency": "RUB", "partyId": p, "contractId": c});
        let bal_a = query("fin.settlement_balances", q_bal(&net_a_p, &net_a_c)).await?;
        let a_rows = bal_a.as_array().ok_or("bal_a")?;
        let a_6201 = a_rows
            .iter()
            .find(|r| r["accountCode"].as_str() == Some("62.01"))
            .ok_or("missing 62.01 for Party A")?;
        assert_money(&a_6201["netBalance"], "100000", "RUB")?;
        if a_rows
            .iter()
            .any(|r| r["accountCode"].as_str() == Some("60.01"))
        {
            return Err("Party A contract GL must never receive Party B's 60.01 debit".to_owned());
        }
        let bal_b = query("fin.settlement_balances", q_bal(&net_b_p, &net_b_c)).await?;
        let b_6001 = bal_b
            .as_array()
            .ok_or("bal_b")?
            .iter()
            .find(|r| r["accountCode"].as_str() == Some("60.01"))
            .ok_or("missing 60.01 for Party B")?;
        assert_money(&b_6001["turnoverDr"], "300000", "RUB")?;
        assert_money(&b_6001["turnoverCr"], "300000", "RUB")?;
        assert_money(&b_6001["netBalance"], "0", "RUB")
    }

    #[allow(clippy::too_many_arguments)]
    fn inv(
        &self,
        idem: &str,
        side: &str,
        party: &str,
        contract: &str,
        day: &str,
        minor: i64,
        agency: Option<&str>,
    ) -> Call {
        invoice_call(
            idem, side, party, contract, &self.dir, &self.art, day, day, minor, agency, None,
        )
    }

    /// Builds a valid AR invoice call against the seeded race advance (`12_200_000`).
    pub fn race_invoice_call(&self, idx: usize) -> Call {
        self.inv(
            &format!("race-inv-{idx}"),
            "AR",
            &self.race_party,
            &self.race_contract,
            "2026-03-05",
            1_000_000,
            None,
        )
    }

    /// Returns a valid AR invoice payload for HTTP pre-admitted route testing.
    pub fn http_invoice_payload(&self) -> Value {
        self.inv(
            "http-inv",
            "AR",
            &self.rc_party,
            &self.rc_contract,
            "2026-03-20",
            50_000,
            None,
        )
        .body
    }
}
