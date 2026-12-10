//! Historical rounding and installment credits through the same signed bus on both stores.
use super::*;

impl<D: Database> Matrix<'_, D> {
    async fn install_rounding(&self, signed_at: i64, old: &str, mode: &str) -> Result<String> {
        let mut next = build_ru_vat_release(signed_at)?;
        super::super::release::configure(&mut next, mode, 2)?;
        self.db.execute(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,
            content_schema_version,signature_meta,manifest_hash,pack_kind)
            SELECT '{}',created_at,'{}',channel,scope,content_schema_version,signature_meta,'{}',pack_kind
            FROM regc_package WHERE manifest_hash='{old}'", aifina_core::TaxId::generate(), next.version, next.digest)).await?;
        owner(self.bus, &self.owner, "tax.install_pack", next.request).await?;
        self.db
            .expect(
                &format!(
                    "SELECT r.rounding_mode FROM tax_pack_install p
            JOIN tax_rule r ON r.pack_install_id=p.id AND r.org_id=p.org_id
            WHERE p.org_id='{}' AND p.status='ACTIVE' AND p.content_sha256='{}'
            AND r.tax_code='ru.vat.22_122.advance' AND r.superseded_at IS NULL",
                    self.ctx.org_id, next.digest
                ),
                &[mode],
            )
            .await?;
        Ok(next.digest)
    }

    async fn credit_shipment(&mut self, deferred: bool) -> Result<String> {
        let invoice = self.fact(2, |f| {
            let (aggregate, doc) = if deferred {
                ("inv_01JEF904A2B3C4D5E6F7G8H9JC", "9007199254741311")
            } else {
                ("inv_01JEF904A2B3C4D5E6F7G8H9JD", "9007199254741314")
            };
            change_identity(f, aggregate);
            f["externalLegalDocId"] = json!(doc);
            f["money"]["amount"] = json!("0.04");
            f["advancePaymentRefs"] = json!([]);
            f["settledAdvanceRefs"] = json!([]);
            f["taxContext"]["vatRateCode"] = json!("VAT_22");
            if deferred {
                f["servicePeriod"] = json!({"startDate":"2026-04-01","endDate":"2026-06-30"});
            } else {
                f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
                f["servicePeriod"] = Value::Null;
            }
        });
        let (revenue, vat) = if deferred {
            ("98.01", "98.01")
        } else {
            ("90.01.1", "90.03")
        };
        let ship = self
            .post(invoice, &[("62.01", revenue, 4), (vat, "68.02", 1)])
            .await?;
        self.balance(&ship, "INVOICE", 4, 1).await?;
        Ok(ship)
    }

    fn two_minor_credit(&self, ship: &str, aggregate: &str, doc: &str, date: &str) -> Value {
        self.fact(3, |f| {
            change_identity(f, aggregate);
            f["externalLegalDocId"] = json!(doc);
            f["originalFactRef"] = json!(ship);
            f["money"]["amount"] = json!("0.02");
            f["economicDate"] = json!(date);
            f["taxContext"]["vatRateCode"] = json!("VAT_22");
        })
    }

    pub(super) async fn closed_quarter(&mut self, signed_at: i64, historical: &str) -> Result {
        let ship = self.credit_shipment(false).await?;
        for day in ["2026-04-30", "2026-05-31", "2026-06-30"] {
            for (op, epoch) in [
                ("ledger.period.soft_close", 1),
                ("ledger.period.hard_close", 2),
            ] {
                owner(self.bus,&self.owner,op,json!({"periodDate":day,"bookCode":"RSBU","expectedEpoch":epoch,"reason":"quarter completed"})).await?;
            }
        }
        self.install_rounding(signed_at, historical, "HALF_UP")
            .await?;
        for (aggregate, doc, name, vat, remaining) in [
            (
                "cn_01JEF960K6L7M8N9P0Q1R2S3TC",
                "9007199254741315",
                "CN-E1",
                0,
                2,
            ),
            (
                "cn_01JEF960K6L7M8N9P0Q1R2S3TD",
                "9007199254741316",
                "CN-E2",
                1,
                0,
            ),
        ] {
            let credit = self.two_minor_credit(&ship, aggregate, doc, "2026-04-06");
            let mut pairs = vec![("91.02", "62.01", 2)];
            if vat == 1 {
                pairs.push(("68.02", "91.01", 1));
            }
            let cn = self.post(credit, &pairs).await?;
            self.balance(&ship, "INVOICE", remaining, 1 - vat).await?;
            let register = format!(
                "{name}/SHIP-EVEN/2/{vat}/{}/{vat}/2026-Q3/2026-07-01",
                2 - vat
            );
            self.credit_register(&cn, &ship, "22", &register).await?;
            let rows = self
                .db
                .rows(&format!(
                    "SELECT vat_rule_jcs FROM finbridge_inbox_fact
                WHERE org_id='{}' AND source_fact_ref='{cn}'",
                    self.ctx.org_id
                ))
                .await?;
            let pin: Value = serde_json::from_str(&rows[0])?;
            assert_eq!(pin["rounding"], "HALF_EVEN");
            assert_eq!(pin["packSha256"], historical);
        }
        Ok(())
    }

    pub(super) async fn recognize_once(&mut self, ship: &str, date: &str) -> Result {
        for outcome in ["RECOGNIZED", "NO_PENDING_INSTALLMENT"] {
            let r = self
                .command(
                    RECOGNIZE,
                    json!({"invoice":ship,"date":date,"attempt":CommandReceiptId::generate()}),
                )
                .await?;
            assert_eq!(r.data["outcome"], outcome);
            assert!(!r.idempotency_replayed);
        }
        self.version += 1;
        Ok(())
    }

    pub(super) async fn partial_recognition(
        &mut self,
        signed_at: i64,
        original_pack: &str,
    ) -> Result {
        let ship = self.credit_shipment(true).await?;
        self.install_rounding(signed_at, original_pack, "HALF_EVEN")
            .await?;
        let dates = format!(
            "SELECT recognition_date||'/'||pending_minor FROM finbridge_installment
            WHERE source_fact_ref='{ship}' ORDER BY recognition_date"
        );
        self.db
            .expect(&dates, &["2026-04-30/1", "2026-05-31/1", "2026-06-30/1"])
            .await?;
        self.recognize_once(&ship, "2026-04-30").await?;
        let first = self.two_minor_credit(
            &ship,
            "cn_01JEF960K6L7M8N9P0Q1R2S3TA",
            "9007199254741312",
            "2026-05-01",
        );
        let cn = self
            .post(first, &[("62.01", "98.01", -2), ("98.01", "68.02", -1)])
            .await?;
        self.credit_register(
            &cn,
            &ship,
            "22",
            "CN-P1/SHIP-PART/2/1/1/1/2026-Q2/2026-05-01",
        )
        .await?;
        self.balance(&ship, "INVOICE", 2, 0).await?;
        self.db
            .expect(&dates, &["2026-04-30/0", "2026-05-31/0", "2026-06-30/1"])
            .await?;
        self.recognize_once(&ship, "2026-06-30").await?;
        let second = self.two_minor_credit(
            &ship,
            "cn_01JEF960K6L7M8N9P0Q1R2S3TB",
            "9007199254741313",
            "2026-06-30",
        );
        let cn = self
            .post(
                second,
                &[
                    ("62.01", "98.01", -2),
                    ("98.01", "90.01.1", -1),
                    ("98.01", "90.01.1", -1),
                ],
            )
            .await?;
        self.balance(&ship, "INVOICE", 0, 0).await?;
        self.credit_register(
            &cn,
            &ship,
            "22",
            "CN-P2/SHIP-PART/2/0/2/0/2026-Q2/2026-06-30",
        )
        .await?;
        self.db
            .expect(&dates, &["2026-04-30/0", "2026-05-31/0", "2026-06-30/0"])
            .await?;
        self.db.expect(&format!("SELECT status||'/'||recognized_net_minor||'/'||
            (SELECT sum(reduction_minor) FROM finbridge_schedule_adjustment a WHERE a.source_fact_ref=s.source_fact_ref AND a.org_id=s.org_id)
            FROM finbridge_deferred_rev_schedule s WHERE s.source_fact_ref='{ship}'"), &["CANCELLED_STORNO/0/1"]).await?;
        self.db.expect(&format!("SELECT recognition_date||'/'||book_code||'/'||recognized_minor
            FROM finbridge_recognition r WHERE r.source_fact_ref='{ship}' AND EXISTS (
                SELECT 1 FROM finbridge_posting_provenance l WHERE l.tenant_id=r.tenant_id AND l.org_id=r.org_id
                AND l.source_fact_ref=r.source_fact_ref AND l.posting_group_id=r.posting_group_id)
            ORDER BY recognition_date, book_code"), &[
                "2026-04-30/MGMT/1", "2026-04-30/NU/1", "2026-04-30/RSBU/1",
                "2026-06-30/MGMT/1", "2026-06-30/NU/1", "2026-06-30/RSBU/1",
            ]).await?;
        let totals =
            include_str!("finbridge_credit_totals.sql").replace("?1", &format!("'{ship}'"));
        self.db.expect(&format!("WITH totals(bu,nu,mgmt,rev_bu,rev_nu,rev_mgmt,deferred) AS ({totals})
            SELECT bu||'/'||nu||'/'||mgmt||'/'||rev_bu||'/'||rev_nu||'/'||rev_mgmt||'/'||deferred FROM totals"),
            &["2/2/2/-2/-2/-2/0"]).await?;
        Ok(())
    }
}
