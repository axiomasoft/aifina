//! Shared two-host contracts. The reopened host only reads committed data or resumes delivery.
use super::*;

/// Independent databases isolate annual turnover, prefix recovery and close controls.
#[derive(Clone, Copy)]
pub enum Exercise {
    /// Twelve due service months with a year boundary.
    Revenue,
    /// Lost acknowledgement, orphan recovery and closed-period correction.
    Recovery,
    /// Checkpoint coverage and hard close.
    Close,
}

/// Execute a stage on the original or reopened production application ports.
pub async fn annual<D: Database, F: AccountingSetup>(
    setup: &F,
    db: &D,
    bus: &dyn CommandBus,
    read: &dyn SemanticQuery,
    ctx: TenantCtx,
    case: Exercise,
    reopened: bool,
) -> Result {
    let seed = match case {
        Exercise::Close => Case::Checkpoint,
        _ => Case::Osno,
    };
    let mut m = bind(setup, db, bus, read, ctx, seed)?;
    if reopened {
        return match case {
            Exercise::Revenue => m.annual_books().await,
            Exercise::Recovery => m.resume_pending().await,
            Exercise::Close => m.closed_evidence().await,
        };
    }
    let digest = setup
        .seed(db, bus, &m.owner, seed, jiff::Timestamp::now().as_second())
        .await?;
    match case {
        Exercise::Revenue => m.recognize_year(&digest).await,
        Exercise::Recovery => m.interrupt().await,
        Exercise::Close => m.checkpoint_close().await,
    }
}

// 12,000,000 / 365 by inclusive days. The two spare units among the 30-day
// months go to April and June in chronological order.
const MONTHS: [(&str, i64); 12] = [
    ("2025-12-31", 1019178),
    ("2026-01-31", 1019178),
    ("2026-02-28", 920548),
    ("2026-03-31", 1019178),
    ("2026-04-30", 986302),
    ("2026-05-31", 1019178),
    ("2026-06-30", 986302),
    ("2026-07-31", 1019178),
    ("2026-08-31", 1019178),
    ("2026-09-30", 986301),
    ("2026-10-31", 1019178),
    ("2026-11-30", 986301),
];

impl<D: Database, F: AccountingSetup> Matrix<'_, D, F> {
    pub(super) async fn prior_invoice(&mut self) -> Result<String> {
        let prior = self.fact(2, |f| {
            change_identity(f, "inv_01JEF904A2B3C4D5E6F7G8H9JA");
            f["money"]["amount"] = json!("0.04");
            f["economicDate"] = json!("2025-12-15");
            f["externalLegalDocId"] = json!("9007199254741213");
            f["taxContext"]["vatRateCode"] = json!("VAT_20_ARCHIVE_2025");
            f["advancePaymentRefs"] = json!([]);
            f["settledAdvanceRefs"] = json!([]);
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        });
        self.post(prior, &[("62.01", "90.01.1", 4), ("90.03", "68.02", 1)])
            .await
    }

    async fn recognize_year(&mut self, digest: &str) -> Result {
        self.settlements().await?;
        let org = &self.ctx.org_id;
        for (day, _) in MONTHS {
            let period = &day[..7];
            if !matches!(period, "2025-12" | "2026-04") {
                self.db.execute(&format!("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at)
                    VALUES('{org}','RSBU','{period}','OPEN',1,'books',1)")).await?;
            }
        }
        let doc = aifina_core::DocumentId::generate();
        let link = aifina_core::PrefixedUlid::generate("ext")?;
        self.db.execute(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id)
            SELECT '{doc}',org_id,created_at,doc_type,'SHIP-365',doc_date,economic_date,status,currency,12000000,2640000,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id
            FROM doc_header WHERE org_id='{org}' AND number='SHIP-1';
            INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at)
            VALUES('{link}','{org}','SUBLEDGER','document','9007199254741365','{doc}',1)")).await?;
        let cash = self.fact(0, |f| {
            change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
            f["externalLegalDocId"] = json!("9007199254741214");
        });
        let pay = self
            .post(
                cash,
                &[("51", "62.02", 7320000), ("76.АВ", "68.02", 1320000)],
            )
            .await?;
        let invoice=self.fact(2,|f|{
            change_identity(f,"inv_01JEF904A2B3C4D5E6F7G8H9JB");
            f["externalLegalDocId"]=json!("9007199254741365");
            f["taxContext"]["vatRateCode"]=json!("VAT_22");
            f["servicePeriod"]=json!({"startDate":"2025-12-01","endDate":"2026-11-30"});
            f["advancePaymentRefs"]=json!([pay]);
            f["settledAdvanceRefs"]=json!([{"docDate":"2026-04-02","docNo":"FB-ORD","sourceFactRef":pay,"settledGrossMinor":"7320000","vatRateCode":"VAT_22_122"}]);
        });
        let ship = self
            .post(
                invoice,
                &[("62.01", "98.01", 14640000), ("98.01", "68.02", 2640000)],
            )
            .await?;
        let apply = self.fact(5, |f| {
            change_identity(f, "alloc_01JEF962K6L7M8N9P0Q1R2S3T9");
            f["money"]["amount"] = json!("73200.00");
            f["originalFactRef"] = json!(ship);
            f["advancePaymentRefs"] = json!([pay]);
        });
        self.post(
            apply,
            &[("62.02", "62.01", 7320000), ("68.02", "76.АВ", 1320000)],
        )
        .await?;
        self.lot(&pay, 7320000, 0, 1320000, 0).await?;
        let prior = self.prior_invoice().await?;
        for (reference, num, den) in [(&pay, 22, 122), (&ship, 22, 122), (&prior, 20, 120)] {
            let rows=self.db.rows(&format!("SELECT vat_rule_jcs FROM finbridge_inbox_fact WHERE source_fact_ref='{reference}'")).await?;
            let rule: Value = serde_json::from_str(&rows[0])?;
            assert_eq!(rule["packSha256"], digest);
            assert_eq!(rule["rate"], json!({"num":num,"den":den}));
            assert_eq!(rule["rounding"], "HALF_UP");
        }
        let plan=self.db.rows("SELECT recognition_date||'/'||pending_minor FROM finbridge_installment ORDER BY recognition_date").await?;
        assert_eq!(plan, MONTHS.map(|(day, n)| format!("{day}/{n}")));
        for (day, _) in MONTHS {
            self.recognize_once(&ship, day).await?;
        }
        // The separate short settlement leaves a 1-minor discrepancy and 1-minor excess refund.
        assert_eq!(
            self.save(self.checkpoint(7320003, 1, 0)?).await?["outcome"],
            "VERIFIED"
        );
        self.confirm_processed_prefix().await?;
        self.annual_books().await
    }

    async fn annual_books(&self) -> Result {
        verified_prerelease(self.db).await?;
        self.committed_prefix(
            10419,
            &[
                "finbridge.confirm_ack/1",
                "finbridge.ingest/19",
                "finbridge.recognize/24",
                "finbridge.replay/2",
            ],
        )
        .await?;
        self.db.expect("SELECT DISTINCT fact_kind FROM finbridge_inbox_fact WHERE processing_state='POSTED_GL' ORDER BY 1",&[
            "allocation.applied","allocation.reversed","credit_note.issued","exposure.discrepancy",
            "exposure.over_capture","exposure.over_refund","invoice.issued","payment.captured","refund.succeeded","write_off.recorded"
        ]).await?;
        self.db.expect("SELECT service_start_date||'/'||service_end_date||'/'||currency||'/'||total_net_minor||'/'||recognized_net_minor||'/'||status FROM finbridge_deferred_rev_schedule",
            &["2025-12-01/2026-11-30/RUB/12000000/12000000/COMPLETED"]).await?;
        self.db
            .expect(
                "SELECT CAST(sum(pending_minor) AS TEXT) FROM finbridge_installment",
                &["0"],
            )
            .await?;
        self.db.expect("SELECT v.number||'/'||b.vat_period||'/'||b.sales_gross_minor||'/'||v.vat_minor||'/'||b.col_11a_advance_sf_line5b FROM ru_vat_sales_book b JOIN ru_vat_invoice v ON v.org_id=b.org_id AND v.id=b.vat_invoice_id WHERE v.number='SHIP-365'", &["SHIP-365/2026-Q2/14640000/2640000/FB-ORD от 2026-04-02"]).await?;
        self.db
            .expect(
                "SELECT line_5b_advance_sf_jcs FROM ru_vat_invoice WHERE number='SHIP-365'",
                &[r#"[{"advanceSfDate":"2026-04-02","advanceSfNo":"FB-ORD"}]"#],
            )
            .await?;
        self.db
            .expect(
                "SELECT CAST(sum(open_vat_minor) AS TEXT) FROM ru_vat_advance_ledger",
                &["0"],
            )
            .await?;
        self.db.expect("SELECT CAST(sum(CASE l.side WHEN 'debit' THEN l.amount_minor ELSE -l.amount_minor END) AS TEXT)
            FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id
            JOIN fin_entry_seal z ON z.org_id=l.org_id AND z.entry_id=l.entry_id WHERE a.code='76.АВ' AND l.book_code='RSBU'",&["0"]).await?;
        let rows=self.db.rows("SELECT r.recognition_date||'/'||r.book_code||'/'||r.recognized_minor||'/'||p.base_amount_minor||'/'||p.nu_amount_minor
            FROM finbridge_recognition r JOIN fin_journal_entry j ON j.org_id=r.org_id AND j.posting_group_id=r.posting_group_id
            AND (j.book_code=r.book_code OR (r.book_code='NU' AND j.book_code='RSBU'))
            JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
            JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
            JOIN fin_account_version d ON d.org_id=j.org_id AND d.id=p.debit_account_ver_id
            JOIN fin_account_version c ON c.org_id=j.org_id AND c.id=p.credit_account_ver_id
            WHERE (d.code='98.01' AND c.code='90.01.1') OR (d.code='M.DEFERRED_REV' AND c.code='M.REV') ORDER BY 1").await?;
        let expected: Vec<_> = MONTHS
            .into_iter()
            .flat_map(|(day, n)| {
                [
                    format!("{day}/MGMT/{n}/{n}/0"),
                    format!("{day}/NU/{n}/{n}/{n}"),
                    format!("{day}/RSBU/{n}/{n}/{n}"),
                ]
            })
            .collect();
        assert_eq!(rows, expected);
        self.db
            .expect(
                "SELECT book_code||'/'||count(*)||'/'||sum(recognized_minor)
            FROM finbridge_recognition GROUP BY book_code ORDER BY book_code",
                &["MGMT/12/12000000", "NU/12/12000000", "RSBU/12/12000000"],
            )
            .await?;
        self.db.expect("SELECT cursor_seq||'/'||effect_version||'/'||gl_saldo_dt_6201_minor||'/'||gl_saldo_kt_6202_minor||'/'||delta_6201_minor||'/'||delta_6202_minor FROM finbridge_acc62_recon",&["10419/32/7320003/1/0/0"]).await?;
        Ok(())
    }
}

// These are the development publisher and prerelease used by SettlementSetup.
// A stable package must be qualified separately with its own publisher and pin.
async fn verified_prerelease<D: Database>(db: &D) -> Result {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};
    let encode = if D::PG {
        "encode(module_bytes,'hex')"
    } else {
        "hex(module_bytes)"
    };
    let active = "FROM tax_pack_install WHERE semver='2026.9.1-test.1' AND status='ACTIVE'";
    let rows = db.rows(&format!("SELECT manifest_jcs {active}")).await?;
    let [manifest] = rows.as_slice() else {
        return Err("missing test manifest".into());
    };
    let signatures = db
        .rows(&format!("SELECT signature_ed25519 {active}"))
        .await?;
    let sig = ed25519_dalek::Signature::from_slice(&STANDARD.decode(&signatures[0])?)?;
    SigningKey::from_bytes(&[25; 32])
        .verifying_key()
        .verify_strict(manifest.as_bytes(), &sig)?;
    let fields: Value = serde_json::from_str(manifest)?;
    assert_eq!(canonicalize_jcs_string(&fields)?, *manifest);
    let modules = db.rows(&format!("SELECT {encode} {active}")).await?;
    let component = hex::encode(Sha256::digest(hex::decode(&modules[0])?));
    assert_eq!(fields["wasm_module_sha256"], component);
    eprintln!(
        "Verified test manifest {:x}, component {component}",
        Sha256::digest(manifest.as_bytes())
    );
    Ok(())
}
