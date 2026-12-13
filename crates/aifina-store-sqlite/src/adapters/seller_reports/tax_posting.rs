//! Invoke the signed RU seller-tax procedure on `post` and persist tax/register/GL/stock deltas.
use super::*;
use crate::engines::marketplaces::{InstalledSellerTaxPack, SellerTaxDelta, SellerTaxRequest};
use aifina_core::{CurrencyCode, Money, QtyMicro, TaxId};
use aifina_ledger::domain::{
    coa::{BookScope, LegInput, LegSide},
    journal::{JournalEntry, JournalLine, JournalPair, PostingGroup, ReconBridgeCode},
};
use aifina_tax::{
    adapters::dispatch::PackHost,
    domain::pack::{Archive, Manifest, PackData},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaxPostPayload {
    filing_unit_id: TaxId,
    #[serde(default)]
    marketplace_inn: Option<String>,
    #[serde(default)]
    wb_netting_period: Option<String>,
    #[serde(default)]
    ozon_premium_policy: Option<String>,
    #[serde(default)]
    wb_reward: Option<reward_period::RewardPeriodCommand>,
    #[serde(default)]
    stock_items: BTreeMap<String, stock_posting::StockLineSpec>,
    #[serde(default)]
    recovered_lines: Vec<ReportLine>,
}

struct LoadedPack {
    installed: InstalledSellerTaxPack,
    data: PackData,
    manifest: Manifest,
    semver: String,
    jurisdiction_id: String,
    exponent: i64,
    deduction_mode: String,
    usn: bool,
    expenses: bool,
    module_bytes: Option<Vec<u8>>,
}

impl LoadedPack {
    fn role(&self, name: &str) -> Result<String> {
        let raw = self
            .data
            .catalog_attrs
            .get("seller_tax_roles")
            .and_then(|g| g.get("default"))
            .and_then(|s| s.get(name))
            .ok_or_else(|| invalid(format!("missing seller_tax_roles.{name}")))?;
        Ok(self.data.accounts.get(raw).unwrap_or(raw).clone())
    }
    fn default_wb_mode(&self) -> &str {
        self.data
            .catalog_attrs
            .get("seller_tax_wb")
            .and_then(|g| g.get("policy"))
            .and_then(|p| p.get("default_netting_period"))
            .map(String::as_str)
            .unwrap_or("MONTHLY_UPD_TRUEUP")
    }
}

fn verifying_key(trust_jcs: &str, sig_meta: Option<&str>) -> Result<String> {
    for raw in sig_meta.into_iter().chain([trust_jcs]) {
        let v: Value = serde_json::from_str(raw).map_err(invalid)?;
        for field in ["publisherVerifyingKeyHex", "verifyingKeyHex"] {
            if let Some(key) = v[field].as_str().filter(|s| !s.trim().is_empty()) {
                return Ok(key.into());
            }
        }
    }
    Err(invalid("missing verifying key for installed tax pack").with_status(403))
}

async fn load_pack(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    unit: &TaxId,
    date: &str,
    now: i64,
) -> Result<LoadedPack> {
    let row = one(
        db,
        "SELECT i.id AS pack_id,i.semver,i.content_sha256,i.manifest_jcs,i.pack_data_jcs,i.trust_state_jcs,
         u.jurisdiction_id,CAST(u.reporting_exponent AS TEXT) AS exponent,r.deduction_mode,r.code,
         (json(o.settings) ->> 'taxRegimeCode') AS election,CAST(p.signature_meta AS TEXT) AS sig_meta
         FROM tax_filing_unit u JOIN core_organization o ON o.id=u.org_id JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id
         JOIN tax_pack_install i ON i.org_id=u.org_id AND i.tenant_id=u.tenant_id AND i.id=r.pack_install_id
         LEFT JOIN regc_package p ON p.id=i.package_id
         WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 AND u.effective_from<=$4
           AND (u.effective_to IS NULL OR u.effective_to>$4) AND u.recorded_at_ms<=$5
           AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms>$5)",
        bind![ctx.org_id.as_str(), ctx.tenant_id.as_str(), unit.as_str(), date, now],
    ).await?;
    let pack_bytes = db.pack_bytes(ctx.org_id.as_str(), &row["pack_id"]).await?;
    require(
        hex::encode(Sha256::digest(&pack_bytes)) == row["content_sha256"],
        "installed pack digest mismatch",
    )?;
    let module_bytes = db
        .module(ctx.org_id.as_str(), &row["pack_id"])
        .await
        .ok()
        .filter(|b| !b.is_empty());
    let (pack_b64, mod_b64) = (
        STANDARD.encode(&pack_bytes),
        module_bytes.as_deref().map(|b| STANDARD.encode(b)),
    );
    let dec = aifina_parser_sandbox::atcp_archive::decode_archive(&pack_b64, mod_b64.as_deref())?;
    let archive = Archive {
        bytes: dec.bytes,
        manifest: dec.archive.manifest,
        signature: dec.archive.signature,
        files: dec.archive.files,
        module: dec.module,
    };
    let pubkey = verifying_key(
        &row["trust_state_jcs"],
        row.get("sig_meta").map(String::as_str),
    )?;
    Ok(LoadedPack {
        installed: InstalledSellerTaxPack::from_signed_archive(&archive, &pubkey)?,
        manifest: serde_json::from_str(&row["manifest_jcs"]).map_err(invalid)?,
        data: serde_json::from_str(&row["pack_data_jcs"]).map_err(invalid)?,
        semver: row["semver"].clone(),
        jurisdiction_id: row["jurisdiction_id"].clone(),
        exponent: field(&row, "exponent")?,
        usn: row["code"].starts_with("ru_usn_"),
        expenses: row.get("election").is_some_and(|v| v == "USN_15"),
        deduction_mode: row["deduction_mode"].clone(),
        module_bytes,
    })
}

mod journal;
mod registers;
use journal::seal_pairs;
use registers::{TaxPersistInput, persist_tax};

pub(super) async fn post_with_tax(
    db: &mut impl SellerWriter,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    payload: &Value,
    receipt: &str,
    now: i64,
) -> Result<()> {
    let req: TaxPostPayload = TaxPostPayload::deserialize(payload).map_err(invalid)?;
    let (posted, is_close) = (
        h.get("journal_entry_id").is_some(),
        req.wb_reward.as_ref().is_some_and(|w| w.is_closing_upd),
    );
    if posted && !is_close {
        return Ok(());
    }
    let (org, date) = (ctx.org_id.as_str(), h["period_end"].as_str());
    let lock = one(db, "SELECT reporting_period,lock_status FROM tax_period_lock WHERE org_id=$1 AND filing_unit_id=$2 AND period_start<=$3 AND period_end>=$3",
        bind![org, req.filing_unit_id.as_str(), date]).await?;
    if lock["lock_status"] == "FILED_LOCKED" {
        return Err(ProblemDetails::from_code(
            "aifina.tax.period_locked",
            "filing period is closed",
        )
        .with_status(409));
    }
    let pack = load_pack(db, ctx, &req.filing_unit_id, date, now).await?;
    let mut staged = rows::staged_lines(db, org, &h["id"]).await?;
    if !req.recovered_lines.is_empty() {
        let map: BTreeMap<_, _> = req
            .recovered_lines
            .iter()
            .map(|l| (l.fingerprint.as_str(), l))
            .collect();
        for (_, l) in &mut staged {
            if let Some(src) = map.get(l.fingerprint.as_str()) {
                l.recover_missing_facts(src)?;
            }
        }
    }
    let p_state = reward_period::prepare(
        db,
        ctx,
        sel,
        h,
        &staged,
        req.wb_reward.as_ref(),
        req.wb_netting_period
            .as_deref()
            .unwrap_or_else(|| pack.default_wb_mode()),
    )
    .await?;
    if p_state.as_ref().is_some_and(|p| p.already_closed_replay) {
        return Ok(());
    }
    let tax_req = SellerTaxRequest {
        currency: field(h, "currency")?,
        input_vat_deductible: matches!(
            pack.deduction_mode.as_str(),
            "FULL_CREDIT" | "PROPORTIONAL_CREDIT"
        ),
        marketplace_inn: req
            .marketplace_inn
            .clone()
            .unwrap_or_else(|| h["payer_identifier"].clone()),
        wb_netting_period: req
            .wb_netting_period
            .clone()
            .or_else(|| p_state.as_ref().map(|p| p.wb_input.netting_period.clone())),
        ozon_premium_policy: req.ozon_premium_policy.clone(),
        lines: if posted {
            Vec::new()
        } else {
            staged.iter().map(|(_, l)| l.clone()).collect()
        },
        wb_reward: p_state.as_ref().map(|p| p.wb_input.clone()),
    };
    let snap = pack.installed.build_snapshot(&tax_req)?;
    let mut deltas = if let Some(wasm) = &pack.module_bytes {
        let digest = pack
            .manifest
            .wasm_module_sha256
            .as_deref()
            .ok_or_else(|| invalid("missing digest"))?;
        require(
            hex::encode(Sha256::digest(wasm)) == digest,
            "component digest mismatch",
        )?;
        let mut runner = aifina_tax_host::CountryPackHost.component(wasm, digest, org, now)?;
        pack.installed.run_with_runner(&mut runner, &tax_req)?
    } else {
        if let Some(d) = pack.manifest.wasm_module_sha256.as_deref() {
            require(hex::encode(Sha256::digest([])) == d, "missing wasm")?;
        }
        #[cfg(test)]
        {
            pack.installed.run_native(&tax_req)?
        }
        #[cfg(not(test))]
        {
            return Err(invalid(
                "installed seller tax pack requires a WASM component",
            ));
        }
    };
    registers::logistics(&tax_req, &snap, &mut deltas)?;
    let st_out = if posted {
        stock_posting::StockOutcome::default()
    } else {
        stock_posting::post_lines(
            db,
            ctx,
            h,
            &staged,
            &req.stock_items,
            &pack.role("goods_in_transit")?,
        )
        .await?
    };
    let monthly = p_state
        .as_ref()
        .is_some_and(|p| p.wb_input.netting_period == "MONTHLY_UPD_TRUEUP");
    let plan = journal::plan(&pack, &deltas, monthly, &h["period_end"], &st_out)?;
    let mut rev_id = None;
    if plan.reverse_reward
        && let Some(ps) = &p_state
    {
        let occurred_on: BusinessDate = field(h, "period_end")?;
        for (i, pid) in ps.prior_journal_ids.iter().enumerate() {
            let cmd = ReverseCommand {
                entry_id: pid.clone(),
                occurred_on,
                reason: format!("WB reward true-up {}", ps.wb_input.period_key),
                mode: None,
                partial: None,
                tax_period_nu: None,
                vat_period: None,
                vat_sheet_kind: None,
            };
            rev_id = Some(
                db.reverse_journal(ctx, cmd, &format!("{receipt}:rev:{i}"), now)
                    .await?,
            );
        }
    }
    let main_e = seal_pairs(db, ctx, h, &plan.main, &format!("{receipt}:main"), now).await?;
    let wb_e = seal_pairs(db, ctx, h, &plan.reward, &format!("{receipt}:wb"), now).await?;
    // Every non-lot cash entry requires its own statutory source journal.
    let mut cash = Vec::new();
    for ((day, expense), (pairs, amount)) in plan.cash {
        let key = format!("{receipt}:cash:{day}:{expense}");
        let entry = seal_pairs(db, ctx, h, &pairs, &key, now)
            .await?
            .ok_or_else(|| invalid("missing cash source"))?;
        cash.push((day, expense, amount, entry));
    }
    let primary = main_e
        .clone()
        .or_else(|| cash.first().map(|v| v.3.clone()))
        .or_else(|| wb_e.clone())
        .or_else(|| rev_id.clone())
        .or_else(|| {
            h.get("journal_entry_id")
                .and_then(|s| JournalEntryId::parse(s).ok())
        })
        .ok_or_else(|| invalid("seller report produced no journal entry"))?;
    let ctag = p_state
        .as_ref()
        .and_then(|p| p.wb_input.document_ref.as_deref())
        .unwrap_or("post");
    let estatus = if is_close && posted {
        "ADJUSTED"
    } else {
        "COMMITTED"
    };
    let idem = format!("mkt_seller_tax:{}:{ctag}:{receipt}", h["id"]);
    let eid = persist_tax(
        db,
        ctx,
        TaxPersistInput {
            header: h,
            pack: &pack,
            unit: &req.filing_unit_id,
            period: &lock["reporting_period"],
            snapshot: &snap,
            source_entry_id: primary.as_str(),
            cash: &cash,
            status: estatus,
            idempotency_key: &idem,
            deltas: &deltas,
            now,
        },
    )
    .await?;
    if let Some(ps) = &p_state {
        let pj = (!ps.wb_input.is_closing_upd)
            .then(|| {
                wb_e.as_ref()
                    .or(main_e.as_ref())
                    .map(JournalEntryId::as_str)
            })
            .flatten();
        let tj = ps
            .wb_input
            .is_closing_upd
            .then(|| {
                wb_e.as_ref()
                    .or(rev_id.as_ref())
                    .or(main_e.as_ref())
                    .map(JournalEntryId::as_str)
            })
            .flatten();
        reward_period::persist(
            db,
            (org, sel.cabinet_id.as_str(), &h["currency"]),
            ps,
            &deltas,
            (
                pack.installed.pack_sha256(),
                pack.installed.rule_snapshot_hash(),
            ),
            (pj, tj, Some(eid.as_str())),
        )
        .await?;
    }
    if !posted {
        db.execute("UPDATE mkt_seller_report SET journal_entry_id=$3,posting_status='POSTED' WHERE org_id=$1 AND id=$2 AND complete AND reconciliation_delta_minor=0",
            bind![org, h["id"].as_str(), primary.as_str()]).await?;
    }
    Ok(())
}
