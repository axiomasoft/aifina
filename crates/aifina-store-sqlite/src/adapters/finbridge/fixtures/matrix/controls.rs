use super::*;
use aifina_core::ProblemDetails;
use aifina_ports::CommandReceipt;

pub(super) fn refusal(problem: ProblemDetails, reason: &str) -> Result {
    let hint = match reason {
        "SUBLEDGER_SYNC_STALE" => {
            "Catch up to the signed donor tail and reconcile each configured stream and currency."
        }
        "DRIFT_DETECTED" => {
            "Investigate the account-62 differences and reconcile the corrected postings."
        }
        "finbridge_quarantine_non_empty" => {
            "Resolve the open FinBridge facts and reconcile each required currency."
        }
        _ => return Err("unexpected close reason".into()),
    };
    let wire = json!(problem);
    assert_eq!(wire["status"], 409, "{wire}");
    assert_eq!(wire["code"], "aifina.ledger.period_closed");
    assert_eq!(wire["violations"][0]["code"], reason);
    assert_eq!(wire["hint"], hint);
    Ok(())
}

pub(super) fn race(result: std::result::Result<Value, ProblemDetails>) {
    match result {
        Ok(data) => assert_eq!(data["outcome"], "VERIFIED"),
        Err(e) => assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (
                409,
                "aifina.finbridge.storage",
                "checkpoint snapshot changed"
            )
        ),
    }
}

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn without_subscription(&self) -> Result {
        self.db
            .expect(
                "SELECT key FROM org_setting WHERE key LIKE 'finbridge.currencies.%'",
                &[],
            )
            .await?;
        self.preflight(None).await?;
        self.db.execute(&format!("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
            VALUES('{}','RSBU','2025-11','OPEN',1,'books',1)", self.ctx.org_id)).await?;
        for (command, epoch) in [
            ("ledger.period.soft_close", 1),
            ("ledger.period.hard_close", 2),
        ] {
            owner(self.bus, &self.owner, command, json!({
                "expectedEpoch":epoch,"periodDate":"2025-11-30","bookCode":"RSBU","reason":"completed month"
            })).await?;
        }
        self.db.expect("SELECT lock_status||'/'||lock_epoch FROM fin_period_lock WHERE book_code='RSBU' AND period_id='2025-11'", &["HARD_CLOSED/3"]).await
    }

    pub(super) async fn hard_close(&self) -> std::result::Result<CommandReceipt, ProblemDetails> {
        let mut ctx = self.owner.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        self.bus.dispatch(&ctx,CommandEnvelope{
            command_key:"ledger.period.hard_close".into(),idempotency_key:"close-donor-year".into(),
            payload:json!({"periodDate":"2025-12-31","bookCode":"RSBU","expectedEpoch":2,"reason":"year complete"})
        }).await
    }

    pub(super) async fn preflight(&self, expected: Option<&str>) -> Result {
        let report = self
            .read
            .execute(
                &self.owner,
                aifina_ports::QueryRequest {
                    view_key: "fin.month_close_preflight".into(),
                    filters: json!({"bookCode":"RSBU","postingPeriod":"2026-03"}),
                    cursor: None,
                    limit: 1,
                },
            )
            .await?
            .data;
        let found: Vec<_> = report["findings"]
            .as_array()
            .ok_or("missing preflight findings")?
            .iter()
            .filter(|f| f["ruleCode"] == "MC-21")
            .map(|f| f["objectRef"].as_str())
            .collect();
        assert_eq!(found, expected.map(Some).as_slice());
        Ok(())
    }

    pub(super) async fn denied_close(&self, reason: &str) -> Result {
        self.preflight(Some(reason)).await?;
        refusal(
            self.hard_close()
                .await
                .err()
                .ok_or("hard close accepted outstanding debt")?,
            reason,
        )?;
        let mut ctx = self.owner.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        let err = self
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
            .err()
            .ok_or("month close accepted outstanding debt")?;
        refusal(err, reason)?;
        self.db.expect(&format!("SELECT lock_status||'/'||lock_epoch FROM fin_period_lock WHERE org_id='{}' AND book_code='RSBU' AND period_id='2025-12'",self.ctx.org_id), &["SOFT_CLOSED/2"]).await
    }

    pub(super) async fn closed_evidence(&self) -> Result {
        self.db.expect("SELECT lock_status||'/'||lock_epoch FROM fin_period_lock WHERE book_code='RSBU' AND period_id='2025-12'",&["HARD_CLOSED/3"]).await?;
        for (version, ar, cash, fx, adjustment, count) in [
            ("3", "14640000", "10000000", "0", "-6100000", 1),
            ("4", "8540000", "3900000", "0", "0", 0),
            ("5", "8540089", "3900000", "89", "0", 0),
        ] {
            let at = self
                .inspect(json!({"currency":"RUB","cursor":"10450","effectVersion":version}))
                .await?;
            assert_eq!(
                at["openings"]
                    .as_array()
                    .ok_or("missing opening history")?
                    .len(),
                count
            );
            let row = &at["checkpoint"];
            for (field, expected) in [
                ("currency", "RUB"),
                ("open_ar", "8540000"),
                ("unapplied_cash", "3900000"),
                ("gl_ar", ar),
                ("gl_cash", cash),
                ("net_fx", fx),
                ("quarantine_ar", adjustment),
                ("quarantine_cash", adjustment),
                ("delta_6201", "0"),
                ("delta_6202", "0"),
                ("exposure", "0"),
                ("authenticated", "1"),
            ] {
                assert_eq!(row[field], expected, "{field} at {version}");
            }
            let proof: Value = serde_json::from_str(
                row["signed_checkpoint_jcs"]
                    .as_str()
                    .ok_or("no checkpoint evidence")?,
            )?;
            let body: Value =
                serde_json::from_str(proof["exchange"]["body"].as_str().ok_or("no signed body")?)?;
            assert_eq!(
                body["digest"],
                "sha256:e7a50939a7203ad5d7d18ff6a0853d9dd1abbfb475bcd6e3a4ccdcbaccb24b61"
            );
        }
        let current = self.inspect(json!({"currency":"RUB"})).await?;
        assert_eq!(current["syncStatus"], "SUBLEDGER_SYNC_STALE");
        assert_eq!(
            current["openings"][0]["quarantine_reason_code"],
            "UNKNOWN_SCHEMA_VERSION"
        );
        self.preflight(Some("finbridge_quarantine_non_empty"))
            .await?;
        self.custom_aliases().await
    }
}

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn admit_chart(&self) -> Result {
        // Typed profile JCS orders dimension sets by registry (party before contract, direction before article).
        let profile = "SELECT profile_version||'/'||profile_sha256 FROM fin_coa_profile WHERE profile_id='mgmt_baseline' AND book_scope='MGMT'";
        self.db
            .expect(
                profile,
                &["2/6a6bc4bbee9c3c444aa677685413fb4527974a58ebfbd512be1b209e0e72ada5"],
            )
            .await?;
        let missing = self.inspect(json!({"chartOn":"2026-01-01"})).await?;
        assert_eq!(missing["stockVersion"], "2");
        assert_eq!(missing["ready"], false);
        assert_eq!(
            missing["missing"],
            json!(["M.CASH_IN_TRANSIT", "M.DEFERRED_REV"])
        );
        for dependency in ["route", "rules", "keys", "grant", "subscriber"] {
            let mut svc = service(&self.ctx, &self.key);
            let config = Arc::get_mut(&mut svc).ok_or("shared admission")?;
            let mut actor = self.ctx.clone();
            match dependency {
                "route" => config.checkpoint_route = None,
                "rules" => config.vat_rules.clear(),
                "keys" => config.source.source.keys.clear(),
                "grant" => {
                    actor.active_role_id = "auditor".into();
                    config.role = "auditor".into();
                }
                _ => config.source.subscriber_ref.clear(),
            }
            let error = svc
                .prepare(self.bus, self.read, &actor)
                .await
                .err()
                .ok_or("expected refusal")?;
            assert_eq!(
                (error.status, error.code.as_str()),
                (403, "aifina.authz.access_denied"),
                "{dependency}"
            );
            let inactive = svc
                .authorize_delivery(&actor)
                .err()
                .ok_or("expected refusal")?;
            assert_eq!(
                (inactive.status, inactive.code.as_str()),
                (403, "aifina.authz.access_denied")
            );
        }
        let old=self.db.rows("SELECT id FROM fin_account_version WHERE superseded_at IS NULL AND code LIKE 'M.%' ORDER BY id").await?;
        self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        self.svc.authorize_delivery(&self.ctx)?;
        self.db
            .expect(
                profile,
                &["3/92d15db98126038b2d4fb76118147c7b3e68e9ec3b3c7048ae3132309823c22a"],
            )
            .await?;
        let preserved=self.db.rows("SELECT id FROM fin_account_version WHERE superseded_at IS NULL AND code LIKE 'M.%' AND code NOT IN ('M.CASH_IN_TRANSIT','M.DEFERRED_REV') ORDER BY id").await?;
        assert_eq!(old.len(), 17);
        assert_eq!(preserved, old);
        Ok(())
    }

    async fn custom_aliases(&self) -> Result {
        let baseline: Value =
            serde_json::from_str(aifina_ledger::domain::coa::MGMT_BASELINE_PROFILE_JCS)?;
        let mut aliases = Vec::new();
        for code in ["57.03", "98.01"] {
            let mut alias = baseline["accounts"]
                .as_array()
                .ok_or("missing accounts")?
                .iter()
                .find(|a| a["code"] == "M.CASH")
                .ok_or("missing cash account")?
                .clone();
            alias["code"] = json!(code);
            alias["bookScope"] = json!("SHARED");
            alias["parentCode"] = Value::Null;
            alias["nameI18n"]["en"] = json!(format!("Custom {code}"));
            aliases.push(alias);
        }
        let profile = json!({"profileId":"custom_settlement","profileVersion":1,"defaultBookScope":"SHARED","accounts":aliases});
        owner(self.bus,&self.owner,"coa.profile.bootstrap",json!({"profileJcs":canonicalize_jcs_string(&profile)?,"currency":"RUB","effectiveOn":"2026-01-01"})).await?;
        let versions = self.db.snapshot("fin_account_version").await?;
        self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        for code in ["57.03", "98.01", "M.CASH"] {
            let scope = if code == "M.CASH" { "MGMT" } else { "SHARED" };
            let update = |value: &str| {
                format!(
                    "UPDATE fin_account SET closed_on={value} WHERE org_id='{}' AND book_scope='{scope}' AND code='{code}'",
                    self.ctx.org_id
                )
            };
            self.db.execute(&update("'2026-03-31'")).await?;
            let missing = self.inspect(json!({"chartOn":"2026-01-01"})).await?;
            assert_eq!(missing["missing"], json!([code]));
            let error = self
                .svc
                .prepare(self.bus, self.read, &self.ctx)
                .await
                .err()
                .ok_or("expected refusal")?;
            assert_eq!(
                (error.status, error.code.as_str(), error.detail.as_str()),
                (
                    500,
                    "aifina.finbridge.storage",
                    "incomplete management chart"
                )
            );
            let disabled = self
                .svc
                .authorize_delivery(&self.ctx)
                .err()
                .ok_or("expected refusal")?;
            assert_eq!(
                (disabled.status, disabled.code.as_str()),
                (403, "aifina.authz.access_denied")
            );
            self.db.execute(&update("NULL")).await?;
            self.svc.prepare(self.bus, self.read, &self.ctx).await?;
        }
        assert_eq!(self.db.snapshot("fin_account_version").await?, versions);
        Ok(())
    }
}
