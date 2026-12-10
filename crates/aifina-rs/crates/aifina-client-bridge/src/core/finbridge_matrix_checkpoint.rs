use super::*;
use aifina_core::CurrencyCode;
use aifina_store_sqlite::adapters::finbridge::service::SignedCheckpoint;

impl<D: Database> Matrix<'_, D> {
    fn checkpoint(&self, ar: i64, cash: i64, exposure: i64) -> Result<SignedCheckpoint> {
        self.currency_checkpoint(CurrencyCode::RUB, ar, cash, exposure)
    }
    fn currency_checkpoint(
        &self,
        currency: CurrencyCode,
        ar: i64,
        cash: i64,
        exposure: i64,
    ) -> Result<SignedCheckpoint> {
        let mut body = json!({"schema":"billium.reconciliation.subledger_balance.v1","atCursorSeq":self.after.to_string(),
            "currency":currency,"openReceivablesMinor":ar.to_string(),"unappliedCashMinor":cash.to_string(),"openExposuresMinor":exposure.to_string()});
        body["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&body)?));
        if self.after == 10450 && exposure == 0 {
            assert_eq!(
                body["digest"],
                "sha256:86145a94abb0f6b28147ffd26a188d155d19f5ed1795531d57392a969ce0f359"
            );
        }
        let signed = signed_payload(&self.key, 0, &body);
        let mut wire = json!(self.svc.source.envelope("billium.accounting.request.v1"));
        wire["method"] = json!("GET");
        wire["target"] = json!(SignedCheckpoint::target(self.after, currency));
        let req = signed_payload(&SigningKey::from_bytes(&[1; 32]), 0, &wire);
        Ok(SignedCheckpoint {
            origin: "https://billium.test".into(),
            pin: "ab".repeat(32),
            request_signature: req["signature"].as_str().unwrap().into(),
            signature: signed["signature"].as_str().unwrap().into(),
            body: signed["body"].as_str().unwrap().into(),
            cursor: self.after,
            version: self.version,
            currency,
        })
    }
    async fn save(
        &self,
        p: SignedCheckpoint,
    ) -> std::result::Result<Value, aifina_core::ProblemDetails> {
        Ok(self
            .svc
            .record_checkpoint(self.bus, &self.ctx, p)
            .await?
            .data)
    }

    async fn month_close_debt(&self) -> Result {
        use aifina_testkit::month_close_fixtures::{
            close_elections_json, march_stage_data, seed_month_close_tax_pack_sql,
        };
        self.db.execute(&seed_month_close_tax_pack_sql()).await?;
        owner(
            self.bus,
            &self.owner,
            "ledger.month_close.policy.configure",
            json!({"effectiveOn":"2026-03-31","elections":close_elections_json()}),
        )
        .await?;
        let ids = [
            PrefixedUlid::generate("ast")?.to_string(),
            PrefixedUlid::generate("ast")?.to_string(),
            PrefixedUlid::generate("ast")?.to_string(),
        ];
        let data = march_stage_data(
            "dir_01J00000000000000000000002",
            "art_01J00000000000000000000002",
            &ids,
        )?;
        owner(
            self.bus,
            &self.owner,
            "ledger.month_close.inputs.set",
            json!({"bookCode":"RSBU","postingPeriod":"2026-03","stageData":data}),
        )
        .await?;
        let q = aifina_ports::QueryRequest {
            view_key: "fin.month_close_preflight".into(),
            filters: json!({"bookCode":"RSBU","postingPeriod":"2026-03"}),
            cursor: None,
            limit: 1,
        };
        let report = self.read.execute(&self.owner, q).await?.data;
        assert!(report["findings"].as_array().unwrap().iter().any(
            |f| f["ruleCode"] == "MC-21" && f["objectRef"] == "finbridge_quarantine_non_empty"
        ));
        // The native host provisions a signed license. The PG fixture has no entitlement store.
        if !D::PG {
            let mut ctx = self.owner.clone();
            ctx.correlation_id = CommandReceiptId::generate();
            let refused = self
                .bus
                .dispatch(
                    &ctx,
                    CommandEnvelope {
                        command_key: "ledger.month_close.run".into(),
                        idempotency_key: "check-open-subledger".into(),
                        payload: json!({"bookCode":"RSBU","postingPeriod":"2026-03"}),
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(refused.code, "aifina.ledger.period_closed", "{refused:?}");
            assert_eq!(refused.status, 409);
            assert_eq!(refused.violations[0].code, "finbridge_quarantine_non_empty");
        }
        Ok(())
    }

    async fn revalue(&mut self, invoice: &str) -> Result {
        use aifina_testkit::settlement_scenario::fx::{fx_policy_call, seed_fx_reference_sql};
        self.db
            .execute(&seed_fx_reference_sql(D::PG, &self.ctx.org_id)?)
            .await?;
        let policy = fx_policy_call("fx", "OSNO", false);
        owner(self.bus, &self.owner, policy.key, policy.body).await?;
        let org = &self.ctx.org_id;
        self.db.execute(&format!("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,source_entry_id,economic_date,currency,fx_settlement_mode,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,orig_nu_base_minor,open_nu_base_minor,status,created_at,updated_at)
            SELECT '{}',f.org_id,e.book_code,'AR_INVOICE','{BUYER_PARTY}','{BUYER_CONTRACT}','{}',e.id,'2026-04-05','USD','MONETARY_SPOT',1,1,1,1,1,1,'OPEN',1,1 FROM finbridge_inbox_fact f JOIN fin_journal_entry e ON e.org_id=f.org_id AND e.posting_group_id=f.posting_group_id AND e.book_code='RSBU' WHERE f.org_id='{org}' AND f.source_fact_ref='{invoice}' LIMIT 1",PrefixedUlid::generate("itm")?,DocumentId::generate())).await?;
        let cmd = json!({"bookCode":"RSBU","trigger":"MONTH_END_STAGE2","evalDate":"2026-04-30","functionalCurrency":"RUB","rounding":"HALF_UP"});
        let proof = self.checkpoint(8_540_000, 3_900_000, 0)?;
        let (posted, racing) = tokio::join!(
            owner(self.bus, &self.owner, "ledger.fx.revalue", cmd),
            self.save(proof)
        );
        posted?;
        if let Err(stale) = racing {
            assert_eq!(stale.status, 409);
        }
        self.version += 1;
        Ok(())
    }

    pub(super) async fn checkpoint_close(&mut self) -> Result {
        let before = self.inspect(json!({"chartOn":"2026-01-01"})).await?;
        assert_eq!(before["stockVersion"], "2");
        assert_eq!(before["ready"], false);
        self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        assert_eq!(
            self.inspect(json!({"chartOn":"2026-01-01"})).await?["stockVersion"],
            "3"
        );
        assert_eq!(
            self.inspect(json!({"chartOn":"2025-12-31"})).await?["ready"],
            false
        );
        let payload = json!({"profileJcs":aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS,"currency":"RUB","effectiveOn":"2026-01-01","requireStockV2":true});
        let mut reader = self.ctx.clone();
        reader.active_role_id = "auditor".into();
        let retry = CommandEnvelope {
            command_key: "coa.profile.bootstrap".into(),
            idempotency_key: jcs_sha256_hex(&("finbridge.stock.v3", &reader.org_id, "2026-01-01"))?,
            payload,
        };
        assert_eq!(
            self.bus.dispatch(&reader, retry).await.unwrap_err().status,
            403
        );
        let close = json!({"periodDate":"2025-12-31","bookCode":"RSBU","expectedEpoch":2,"reason":"year complete"});
        owner(self.bus,&self.owner,"ledger.period.soft_close",json!({"expectedEpoch":1,"periodDate":"2025-12-31","bookCode":"RSBU","reason":"year complete"})).await?;
        let hard_close = |m: &Self| {
            let mut ctx = m.owner.clone();
            ctx.correlation_id = CommandReceiptId::generate();
            let bus = m.bus;
            let cmd = CommandEnvelope {
                command_key: "ledger.period.hard_close".into(),
                idempotency_key: "close-donor-year".into(),
                payload: close.clone(),
            };
            async move { bus.dispatch(&ctx, cmd).await }
        };
        let stale = hard_close(self).await.unwrap_err();
        assert_eq!(
            (
                stale.status,
                stale.code.as_str(),
                stale.violations[0].code.as_str()
            ),
            (409, "aifina.ledger.period_closed", "SUBLEDGER_SYNC_STALE")
        );
        assert_eq!(
            self.save(self.checkpoint(0, 0, 0)?).await?["outcome"],
            "VERIFIED"
        );
        let mut profile: Value = serde_json::from_str(include_str!(
            "../../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json"
        ))?;
        let ar = profile["accounts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|a| a["code"] == "62.01")
            .unwrap();
        ar["fxRevalMode"] = json!("monetary_spot");
        profile["profileVersion"] = json!(profile["profileVersion"].as_i64().unwrap() + 1);
        owner(self.bus,&self.owner,"coa.profile.bootstrap",json!({"profileJcs":canonicalize_jcs_string(&profile)?,"currency":"RUB","effectiveOn":"2026-01-01"})).await?;
        let cash = self.fact(0, |f| {
            f["money"]["amount"] = json!("100000.00");
            f["cursorSeq"] = json!("10401");
        });
        self.deliver(&cash, "POSTED").await?;
        let pay = source(&cash);
        let group = self.db.rows(&format!("SELECT g.payload FROM fin_posting_group g JOIN finbridge_inbox_fact f ON f.org_id=g.org_id AND f.posting_group_id=g.id WHERE f.org_id='{}' AND f.source_fact_ref='{pay}'",self.ctx.org_id)).await?;
        let mut manual: Value = serde_json::from_str(&group[0])?;
        let memo = &mut manual["posting"];
        memo["occurredOn"] = json!("2026-04-12");
        memo["economicDate"] = json!("2026-04-12");
        owner(
            self.bus,
            &self.owner,
            "ledger.post_manual_memo",
            memo.clone(),
        )
        .await?;

        assert_eq!(
            self.save(self.checkpoint(1, 10_000_002, 42)?).await?["outcome"],
            "DRIFT_DETECTED"
        );
        let debt = self.inspect(json!({"currency":"RUB"})).await?["checkpoint"].clone();
        assert_eq!(debt["delta_6201"], "1");
        assert_eq!(debt["delta_6202"], "2");
        assert_eq!(debt["exposure"], "42");
        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "DRIFT_DETECTED"
        );
        let mut hint = json!(self.svc.source.envelope("billium.accounting.wakeup.v1"));
        hint["cursorSeq"] = json!("10450");
        let key = aifina_store_sqlite::adapters::finbridge::service::WAKEUP;
        self.svc
            .with_wakeup(owner(self.bus, &self.ctx, key, hint))
            .await?;
        assert_eq!(self.inspect(json!({"currency":"RUB"})).await?["lag"], "49");
        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "SUBLEDGER_SYNC_STALE"
        );
        let invoice = |m: &Self| {
            m.fact(2, |f| {
            f["cursorSeq"] = json!("10450");
            f["money"]["amount"] = json!("146400.00");
            f["taxContext"]["vatRateCode"] = json!("VAT_22");
            f["advancePaymentRefs"] = json!([pay]);
            f["settledAdvanceRefs"] = json!([{"docDate":"2026-04-02","docNo":"FB-1","sourceFactRef":pay,"settledGrossMinor":"6100000","vatRateCode":"VAT_22_122"}]);
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        })
        };
        let ship = source(&invoice(self));
        let allocation = self.fact(5, |f| {
            f["cursorSeq"] = json!("10404");
            f["originalFactRef"] = json!(ship);
            f["advancePaymentRefs"] = json!([pay]);
            f["money"]["amount"] = json!("61000.00");
        });
        let opening = self.deliver(&allocation, "QUARANTINED").await?;
        self.deliver(&invoice(self), "POSTED").await?;
        assert_eq!(
            self.save(self.checkpoint(8_540_000, 3_900_000, 0)?).await?["outcome"],
            "VERIFIED"
        );
        let open = hard_close(self).await.unwrap_err();
        assert_eq!(
            (
                open.status,
                open.code.as_str(),
                open.violations[0].code.as_str()
            ),
            (
                409,
                "aifina.ledger.period_closed",
                "finbridge_quarantine_non_empty"
            )
        );
        self.month_close_debt().await?;
        assert!(open.hint.unwrap().contains("Resolve"));
        self.db.expect(&format!("SELECT lock_status || '/' || lock_epoch FROM fin_period_lock WHERE org_id='{}' AND book_code='RSBU' AND period_id='2025-12'",self.ctx.org_id), &["SOFT_CLOSED/2"]).await?;
        let stale = self.checkpoint(8_540_000, 3_900_000, 0)?;
        let replay = json!({"opening":opening,"attempt":CommandReceiptId::generate()});
        let (replayed, racing) = tokio::join!(self.command(REPLAY, replay), self.save(stale));
        assert_eq!(replayed?.data["outcome"], "POSTED");
        if let Err(stale) = racing {
            assert_eq!(stale.status, 409);
        }
        self.version += 1;
        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "SUBLEDGER_SYNC_STALE"
        );
        let mut wrong = self.checkpoint(8_540_000, 3_900_000, 0)?;
        wrong.pin = "ff".repeat(32);
        assert!(self.save(wrong).await.is_err());
        let mut adjacent = self.checkpoint(8_540_000, 3_900_000, 0)?;
        adjacent.cursor -= 1;
        assert!(self.save(adjacent).await.is_err());
        let mut bad_digest = self.checkpoint(8_540_000, 3_900_000, 0)?;
        let mut body: Value = serde_json::from_str(&bad_digest.body)?;
        body["openReceivablesMinor"] = json!("0");
        let bad = signed_payload(&self.key, 0, &body);
        bad_digest.body = bad["body"].as_str().unwrap().into();
        bad_digest.signature = bad["signature"].as_str().unwrap().into();
        assert!(self.save(bad_digest).await.is_err());
        let signed = self.checkpoint(8_540_000, 3_900_000, 0)?;
        let mut raced = self.checkpoint(8_540_000, 3_900_000, 0)?;
        raced.version -= 1;
        assert_eq!(self.save(raced).await.unwrap_err().status, 409);
        assert_eq!(self.save(signed).await?["outcome"], "VERIFIED");
        let row = self.inspect(json!({"currency":"RUB"})).await?["checkpoint"].clone();
        assert_eq!(row["gl_ar"], "8540000");
        assert_eq!(row["gl_cash"], "3900000");
        assert_eq!(row["delta_6201"], "0");
        assert_eq!(row["delta_6202"], "0");
        assert_eq!(
            self.inspect(json!({"currency":"RUB","cursor":"10401","effectVersion":"1"}))
                .await?["checkpoint"],
            debt
        );
        self.revalue(&ship).await?;
        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "SUBLEDGER_SYNC_STALE"
        );
        assert_eq!(
            self.save(self.checkpoint(8_540_000, 3_900_000, 0)?).await?["outcome"],
            "VERIFIED"
        );
        let fx = self.inspect(json!({"currency":"RUB"})).await?["checkpoint"].clone();
        assert_eq!(fx["net_fx"], "89");
        assert_eq!(fx["gl_ar"], "8540089");
        let mut other_service = service(&self.ctx, &self.key);
        let other = Arc::get_mut(&mut other_service).unwrap();
        other.source.subscriber_ref = "regional".into();
        let mut other = Matrix {
            db: self.db,
            bus: self.bus,
            read: self.read,
            ctx: self.ctx.clone(),
            owner: self.owner.clone(),
            key: self.key.clone(),
            svc: other_service,
            after: 0,
            version: 0,
        };
        other.svc.prepare(other.bus, other.read, &other.ctx).await?;
        let rub = other.checkpoint(0, 0, 0)?;
        assert!(self.save(rub).await.is_err());
        other.save(other.checkpoint(0, 0, 0)?).await?;
        Arc::get_mut(&mut other.svc)
            .unwrap()
            .checkpoint_route
            .as_mut()
            .unwrap()
            .currencies
            .insert(CurrencyCode::USD);
        other.svc.prepare(other.bus, other.read, &other.ctx).await?;

        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "SUBLEDGER_SYNC_STALE"
        );
        other
            .save(other.currency_checkpoint(CurrencyCode::USD, 0, 0, 0)?)
            .await?;
        let split = other.fact(0, |f| {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J9");
            f["money"]["amount"] = json!("9999999999999.99");
            f["billiumLegalDocId"] = json!("9007199254741211");
        });
        other.deliver(&split, "POSTED").await?;
        other.db.expect(&format!("SELECT CAST(count(*) AS TEXT) FROM finbridge_fact_posting_group WHERE org_id='{}' AND source_fact_ref='{}'",other.ctx.org_id,source(&split)), &["2"]).await?;
        assert_eq!(
            other
                .save(other.checkpoint(0, 999_999_999_999_999, 0)?)
                .await?["outcome"],
            "VERIFIED"
        );
        assert_eq!(
            other
                .save(other.currency_checkpoint(CurrencyCode::USD, 0, 0, 0)?)
                .await?["outcome"],
            "VERIFIED"
        );
        // Simulate restoring the organisation's coverage declaration before its stream.
        let id = other.inspect(json!({})).await?["streamId"]
            .as_str()
            .unwrap()
            .to_owned();
        let rename = |a: &str, b: &str| {
            format!(
                "UPDATE org_setting SET key='finbridge.currencies.{b}' WHERE org_id='{}' AND key='finbridge.currencies.{a}'",
                self.ctx.org_id
            )
        };
        let absent = PrefixedUlid::generate("ext")?.to_string();
        self.db.execute(&rename(&id, &absent)).await?;
        assert_eq!(
            hard_close(self).await.unwrap_err().violations[0].code,
            "SUBLEDGER_SYNC_STALE"
        );
        self.db.execute(&rename(&absent, &id)).await?;
        hard_close(self).await?;
        let opaque = self.fact(0, |f| f["specRevision"] = json!("2027-02"));
        self.deliver(&opaque, "QUARANTINED").await?;
        assert!(
            self.save(self.checkpoint(8_540_000, 3_900_000, 0)?)
                .await
                .is_err()
        );
        let state = self.inspect(json!({})).await?;
        self.svc.revoke();
        assert_eq!(
            self.command(
                REPLAY,
                json!({"opening":state["openings"][0]["id"],"attempt":CommandReceiptId::generate()})
            )
            .await
            .unwrap_err()
            .status,
            403
        );
        assert_eq!(self.inspect(json!({})).await?, state);
        Ok(())
    }
}
