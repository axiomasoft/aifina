//! Post-restart settlement scenario verification (replay/conflict, tranches 2-3, transitional,
//! unallocation, write-off, tripartite netting, and PG race/HTTP call builders).

use crate::document_scenario::Call;
use aifina_core::{DocumentId, PartyId};
use serde_json::{Value, json};

use super::SettlementScenario;
use super::checks::{
    accounts_94n, assert_money, find_open_item, invoice_call, payment_call, rub,
    seed_party_contract,
};

impl SettlementScenario {
    /// Runs Part 2 AFTER host restart: idempotent replay + conflict, Tranches 2-3 (0-kopeck),
    /// transitional advance clearing, unallocation, write-off, and tripartite netting.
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
                dispatch(invoice_call(
                    &format!("{prefix}-tel-{tag}"),
                    side,
                    p,
                    c,
                    &self.dir,
                    &self.art,
                    day,
                    day,
                    amt,
                    None,
                    None,
                ))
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
            dispatch(invoice_call(
                &format!("trans-t{i}"),
                "AR",
                &self.trans_party,
                &self.trans_contract,
                &self.dir,
                &self.art,
                &day,
                &day,
                amt,
                None,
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
        Ok(())
    }

    async fn verify_unallocate_and_write_off(
        &self,
        dispatch: &mut impl AsyncFnMut(Call) -> Result<(String, bool), String>,
        query: &mut impl AsyncFnMut(&str, Value) -> Result<Value, String>,
    ) -> Result<(), String> {
        let (wo_p, wo_c) = seed_party_contract(dispatch, "wo", "BUYER").await?;
        dispatch(invoice_call(
            "wo-inv",
            "AR",
            &wo_p,
            &wo_c,
            &self.dir,
            &self.art,
            "2026-03-01",
            "2026-03-01",
            200_000,
            None,
            None,
        ))
        .await?;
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
                "functionalCurrency": "RUB",
                "accounts": accounts_94n()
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
        )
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
        dispatch(invoice_call(
            "net-ar",
            "AR",
            &net_a_p,
            &net_a_c,
            &self.dir,
            &self.art,
            "2026-03-01",
            "2026-03-01",
            300_000,
            None,
            None,
        ))
        .await?;
        dispatch(invoice_call(
            "net-ag",
            "AR",
            &net_a_p,
            &net_a_c,
            &self.dir,
            &self.art,
            "2026-03-01",
            "2026-03-01",
            100_000,
            Some(&ag_principal),
            None,
        ))
        .await?;
        dispatch(invoice_call(
            "net-ap",
            "AP",
            &net_b_p,
            &net_b_c,
            &self.dir,
            &self.art,
            "2026-03-01",
            "2026-03-01",
            300_000,
            None,
            None,
        ))
        .await?;
        let net_a_items = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": net_a_p, "contractId": net_a_c}),
        )
        .await?;
        let net_b_items = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": net_b_p, "contractId": net_b_c}),
        )
        .await?;
        let ar_own_id = find_open_item(net_a_items.as_array().ok_or("a")?, "AR_INVOICE", "300000")?
            ["id"]
            .as_str()
            .ok_or("id")?
            .to_owned();
        let ar_ag_id = find_open_item(net_a_items.as_array().ok_or("a")?, "AR_INVOICE", "100000")?
            ["id"]
            .as_str()
            .ok_or("id")?
            .to_owned();
        let ap_own_id =
            find_open_item(net_b_items.as_array().ok_or("b")?, "AP_BILL", "300000")?["id"]
                .as_str()
                .ok_or("id")?
                .to_owned();

        let net_body = |dr_id: &str, cr_id: &str, amt: i64| {
            json!({
                "documentId": DocumentId::generate().to_string(),
                "occurredOn": "2026-03-05",
                "directionId": self.dir,
                "articleId": self.art,
                "functionalCurrency": "RUB",
                "debitLegs": [{"openItemId": dr_id, "amount": rub(amt)}],
                "creditLegs": [{"openItemId": cr_id, "amount": rub(amt)}],
                "rounding": "HALF_UP",
                "accounts": accounts_94n()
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
        let net_a_after = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": net_a_p, "contractId": net_a_c}),
        )
        .await?;
        let net_b_after = query(
            "fin.open_items",
            json!({"bookCode": "RSBU", "partyId": net_b_p, "contractId": net_b_c}),
        )
        .await?;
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
        )
    }

    /// Builds a valid AR invoice call against the seeded race advance (`12_200_000`).
    pub fn race_invoice_call(&self, idx: usize) -> Call {
        invoice_call(
            &format!("race-inv-{idx}"),
            "AR",
            &self.race_party,
            &self.race_contract,
            &self.dir,
            &self.art,
            "2026-03-05",
            "2026-03-05",
            1_000_000,
            None,
            None,
        )
    }

    /// Returns a valid AR invoice payload for HTTP pre-admitted route testing.
    pub fn http_invoice_payload(&self) -> Value {
        invoice_call(
            "http-inv",
            "AR",
            &self.rc_party,
            &self.rc_contract,
            &self.dir,
            &self.art,
            "2026-03-20",
            "2026-03-20",
            50_000,
            None,
            None,
        )
        .body
    }
}
