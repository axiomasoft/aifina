//! Single-source Dual-DB `RuVatDispatchPort`, `SemanticQuery`, and Stage 6V SQL queries over [`VatSqlDriver`].

#![forbid(unsafe_code)]

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PartyId, PrefixedUlid,
    ProblemDetails, TaxId,
};
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;

use crate::ports::{
    RuVatAdvanceLedgerKind, RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoice, RuVatPackConfig,
};
use crate::vat::codec::{
    adv_kind_str, derive_committed_amounts, err_pd, map_db_error as db_err, mk_money,
    quarter_month_bounds, rate_code_from_rule, scale_fx_minor, validate_advance_clear,
};
use crate::vat::dispatch_dto::{
    CommittedTaxSource, PinnedSettlementClear, RuVatDispatchPort, VatGlPosting,
};
use crate::vat::row_codec::{adv_from_row, cap_from_row, invoice_from_row};
use crate::vat::sql_repo::{Args, SqlRuVatRepo, VatSqlDriver};
use crate::vat::stage_6v_bridge::{
    PendingSeparateProp, finalize_stage_6v_with_rounding, prepare_stage_6v_wasm,
};

macro_rules! pack_sql {
    ($sel:literal, $extra:literal) => {
        concat!(
            $sel,
            " FROM tax_pack_install i JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id \
             WHERE i.org_id=$1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE'",
            $extra,
            " ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1"
        )
    };
}

/// Returns the active installed RU VAT pack's `content_sha256` if present (mixed into close fingerprint).
pub async fn active_ru_pack_sha256<D: VatSqlDriver>(
    drv: &mut D,
) -> Result<Option<String>, ProblemDetails> {
    let args = Args::default().t(drv.org_id().as_str()).0;
    let Some(r) = drv
        .fetch_all(pack_sql!("SELECT i.content_sha256", ""), args)
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    r.os("content_sha256")
}

/// Loads the active installed RU VAT pack config if present (returns `None` on non-RU orgs).
pub async fn load_optional_ru_pack<D: VatSqlDriver>(
    drv: &mut D,
) -> Result<Option<RuVatPackConfig>, ProblemDetails> {
    let args = Args::default().t(drv.org_id().as_str()).0;
    let Some(r) = drv
        .fetch_all(
            pack_sql!("SELECT i.pack_data_jcs, i.manifest_jcs", ""),
            args,
        )
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    RuVatPackConfig::from_installed_pack_data(&r.s("pack_data_jcs")?, &r.s("manifest_jcs")?)
        .map(Some)
}

/// Evaluates Stage 6V via installed `packs/ru.wasm` + live `68.02` balance and Section 3 rounding.
pub async fn resolve_stage_6v_with_runner<D: VatSqlDriver>(
    drv: &mut D,
    qtr: &str,
    input: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    cur: CurrencyCode,
    run_wasm: impl FnOnce(&[u8], &str, &str) -> Result<String, ProblemDetails>,
) -> Result<Option<(Vat170Plan, PendingSeparateProp)>, ProblemDetails> {
    let org = drv.org_id().as_str().to_owned();
    let args = Args::default().t(&org).0;
    let Some(r) = drv
        .fetch_all(
            pack_sql!(
                "SELECT i.pack_data_jcs, i.manifest_jcs, i.module_bytes",
                " AND i.module_bytes IS NOT NULL"
            ),
            args,
        )
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let Some(prep) = prepare_stage_6v_wasm(
        &r.s("pack_data_jcs")?,
        &r.s("manifest_jcs")?,
        qtr,
        input,
        pol,
    )?
    else {
        return Ok(None);
    };
    let meta = run_wasm(&r.blob("module_bytes")?, &prep.digest, &prep.batch_jcs)?;
    let (m_start, m_end) = quarter_month_bounds(qtr)?;
    let live_vp = drv
        .quarter_vat_payable_balance(&m_start, &m_end, &prep.vat_payable_code)
        .await?;
    finalize_stage_6v_with_rounding(qtr, input, &prep.pack, &prep.snap, &meta, cur, live_vp)
        .map(Some)
}

impl<D: VatSqlDriver> RuVatDispatchPort for SqlRuVatRepo<D> {
    async fn load_active_ru_pack(&mut self) -> Result<RuVatPackConfig, ProblemDetails> {
        load_optional_ru_pack(&mut self.0).await?.ok_or_else(|| {
            err_pd(
                422,
                "aifina.tax.pack_not_installed",
                "RU VAT pack not installed",
            )
        })
    }

    async fn commit_tax_event(
        &mut self,
        fu: &TaxId,
        doc: &DocumentId,
        period: Option<&str>,
        idem: &str,
        now_ms: i64,
    ) -> Result<CommittedTaxSource, ProblemDetails> {
        let ev_id = self
            .0
            .commit_tax_event_id(fu, doc, period, idem, now_ms)
            .await?;
        let sql = "SELECT e.economic_date, e.reporting_period, e.currency_code, d.total_minor AS doc_total_minor, \
            l.base_amount_minor, l.tax_amount_minor, r.rule_code, r.rate_num, r.rate_den \
            FROM tax_event e JOIN doc_header d ON d.org_id=e.org_id AND d.id=e.source_doc_id \
            LEFT JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id \
            LEFT JOIN tax_rule r ON r.org_id=l.org_id AND r.id=l.rule_id \
            WHERE e.org_id=$1 AND e.id=$2 ORDER BY l.id LIMIT 1";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), ev_id.as_str()])
            .0;
        let r = self
            .fetch_opt(sql, args)
            .await?
            .ok_or_else(|| db_err("committed tax_event row missing"))?;
        let ccy = r.s("currency_code")?;
        let base_m = r
            .oi("base_amount_minor")?
            .unwrap_or(r.i("doc_total_minor")?);
        let tax_m = r.oi("tax_amount_minor")?.unwrap_or(0);
        let (rc, rn, rd) = (r.os("rule_code")?, r.oi("rate_num")?, r.oi("rate_den")?);
        let rule = rc.as_deref().zip(rn).zip(rd).map(|((a, b), c)| (a, b, c));
        let (net, vat, gross, vat_rate_code) =
            derive_committed_amounts(rule, mk_money(base_m, &ccy)?, mk_money(tax_m, &ccy)?)?;
        Ok(CommittedTaxSource {
            tax_event_id: ev_id,
            filing_unit_id: fu.clone(),
            economic_date: BusinessDate::parse(&r.s("economic_date")?).map_err(db_err)?,
            reporting_period: r.s("reporting_period")?,
            net,
            vat,
            gross,
            vat_rate_code,
        })
    }

    async fn post_vat_gl_entry(
        &mut self,
        post: &VatGlPosting,
        now_ms: i64,
    ) -> Result<JournalEntryId, ProblemDetails> {
        let org = self.0.org_id().as_str().to_owned();
        let r = self
            .fetch_opt(
                "SELECT functional_currency FROM core_organization WHERE id=$1",
                Args::default().t(&org).0,
            )
            .await?
            .ok_or_else(|| db_err("organization missing"))?;
        let func_ccy = CurrencyCode::parse(&r.s("functional_currency")?).map_err(db_err)?;
        let mut bases = Vec::with_capacity(post.legs.len());
        let dt = post.economic_date.to_string();
        for leg in &post.legs {
            if leg.amount.currency == func_ccy {
                bases.push(leg.amount);
            } else {
                let Some(doc) = post.document_id.as_ref() else {
                    return Err(err_pd(
                        422,
                        "aifina.tax.missing_fx_valuation",
                        "FX posting requires doc",
                    ));
                };
                let sql = "SELECT new_rate_nano, unit_scale FROM fin_fx_revaluation \
                    WHERE org_id=$1 AND source_id=$2 AND eval_date=$3 AND created_at_ms<=$4 \
                      AND currency=$5 AND functional_currency=$6 AND reversal_of_id IS NULL ORDER BY id LIMIT 1";
                let args = Args::default()
                    .ts(&[&org, doc.as_str(), &dt])
                    .i(now_ms)
                    .ts(&[leg.amount.currency.as_str(), func_ccy.as_str()])
                    .0;
                let fx = self.fetch_opt(sql, args).await?.ok_or_else(|| {
                    err_pd(422, "aifina.tax.missing_fx_valuation", "missing FX pin")
                })?;
                bases.push(scale_fx_minor(
                    leg.amount.minor,
                    fx.i("new_rate_nano")?,
                    fx.i("unit_scale")?,
                    func_ccy,
                )?);
            }
        }
        self.0.seal_vat_gl(post, func_ccy, &bases, now_ms).await
    }

    async fn load_invoice_with_meta(
        &mut self,
        id: &TaxId,
    ) -> Result<Option<(RuVatInvoice, TaxId, String)>, ProblemDetails> {
        let sql = "SELECT inv.id,inv.org_id,inv.tax_event_id,inv.direction,inv.invoice_kind,inv.number,\
            inv.invoice_date,inv.correction_no,inv.correction_date,inv.orig_vat_invoice_id,\
            inv.tax_point_date_override,inv.counterparty_id,inv.ip_ogrnip,inv.ip_ogrnip_date,\
            inv.line_5_payment_docs_jcs,inv.line_5a_shipping_docs_jcs,inv.line_5b_advance_sf_jcs,\
            inv.currency_code,inv.net_minor,inv.vat_minor,inv.gross_minor,inv.no_partial_split,\
            inv.created_at_ms, ev.filing_unit_id, r.rule_code, r.rate_num, r.rate_den \
            FROM ru_vat_invoice inv JOIN tax_event ev ON ev.org_id=inv.org_id AND ev.id=inv.tax_event_id \
            LEFT JOIN tax_ledger_entry l ON l.org_id=ev.org_id AND l.event_id=ev.id \
            LEFT JOIN tax_rule r ON r.org_id=l.org_id AND r.id=l.rule_id \
            WHERE inv.org_id=$1 AND inv.id=$2 ORDER BY l.id LIMIT 1";
        let args = Args::default()
            .ts(&[self.0.org_id().as_str(), id.as_str()])
            .0;
        let Some(r) = self.fetch_opt(sql, args).await? else {
            return Ok(None);
        };
        let (rc, rn, rd) = (r.os("rule_code")?, r.oi("rate_num")?, r.oi("rate_den")?);
        let rate = rate_code_from_rule(rc.as_deref().zip(rn).zip(rd).map(|((a, b), c)| (a, b, c)))?;
        Ok(Some((
            invoice_from_row(&r)?,
            TaxId::parse(&r.s("filing_unit_id")?).map_err(db_err)?,
            rate,
        )))
    }

    async fn init_deduction_cap(&mut self, c: &RuVatDeductionCap) -> Result<(), ProblemDetails> {
        let sql = "INSERT INTO ru_vat_deduction_cap \
            (id,org_id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms) \
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)";
        let args = Args::default()
            .ts(&[
                c.id.as_str(),
                c.org_id.as_str(),
                c.vat_invoice_id.as_str(),
                c.orig_vat.currency.as_str(),
            ])
            .is(&[c.orig_vat.minor, c.cum_deducted.minor])
            .t(c.window_expires_on.to_string())
            .b(c.no_partial_split)
            .i(c.updated_at_ms)
            .0;
        self.0.exec(sql, args).await?;
        Ok(())
    }

    async fn load_deduction_cap(
        &mut self,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatDeductionCap>, ProblemDetails> {
        let sql = "SELECT id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split,updated_at_ms \
                   FROM ru_vat_deduction_cap WHERE org_id=$1 AND vat_invoice_id=$2 FOR UPDATE";
        let org = self.0.org_id().clone();
        self.fetch_opt(sql, Args::default().ts(&[org.as_str(), inv_id.as_str()]).0)
            .await?
            .as_ref()
            .map(|r| cap_from_row(r, &org, inv_id))
            .transpose()
    }

    async fn load_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
    ) -> Result<Option<RuVatAdvanceLedgerRow>, ProblemDetails> {
        let sql = "SELECT id,ledger_kind,open_item_id,party_id,currency_code,orig_vat_minor,open_vat_minor,updated_at_ms \
                   FROM ru_vat_advance_ledger WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 FOR UPDATE";
        let org = self.0.org_id().clone();
        let args = Args::default()
            .ts(&[org.as_str(), adv_kind_str(kind), inv_id.as_str()])
            .0;
        self.fetch_opt(sql, args)
            .await?
            .as_ref()
            .map(|r| adv_from_row(r, &org, inv_id))
            .transpose()
    }

    async fn load_pinned_settlement_clear(
        &mut self,
        bid: &PrefixedUlid,
        party: &PartyId,
        oi: Option<&PrefixedUlid>,
        ccy: CurrencyCode,
    ) -> Result<Option<PinnedSettlementClear>, ProblemDetails> {
        let sql = "SELECT oi.party_id, oi.currency, ABS(l.delta_vat_minor) AS adv_vat, \
            COALESCE((SELECT ABS(jl.base_amount_minor) FROM fin_journal_line jl WHERE jl.org_id=b.org_id AND jl.entry_id=b.vat_deduction_entry_id AND jl.side='debit' ORDER BY jl.line_no LIMIT 1), ABS(l.delta_vat_minor)) AS func_vat, \
            COALESCE((SELECT je.functional_currency FROM fin_journal_entry je WHERE je.org_id=b.org_id AND je.id=b.vat_deduction_entry_id), \
                     (SELECT co.functional_currency FROM core_organization co WHERE co.id=b.org_id)) AS func_ccy \
            FROM fin_settlement_batch b JOIN fin_settlement_leg l ON l.org_id=b.org_id AND l.batch_id=b.id \
            JOIN fin_open_item oi ON oi.org_id=l.org_id AND oi.id=l.open_item_id \
            WHERE b.org_id=$1 AND b.id=$2 AND b.batch_kind='CLEARING' AND oi.party_id=$3 AND oi.currency=$4 \
              AND ($5::text IS NULL OR l.open_item_id=$5) AND l.delta_vat_minor <> 0 ORDER BY l.leg_no LIMIT 1";
        let args = Args::default()
            .ts(&[
                self.0.org_id().as_str(),
                bid.as_str(),
                party.as_str(),
                ccy.as_str(),
            ])
            .ots(oi.map(PrefixedUlid::as_str))
            .0;
        let Some(r) = self.fetch_opt(sql, args).await? else {
            return Ok(None);
        };
        let (ac, fc) = (r.s("currency")?, r.s("func_ccy")?);
        Ok(Some(PinnedSettlementClear {
            party_id: PartyId::parse(&r.s("party_id")?).map_err(db_err)?,
            advance_vat: mk_money(r.i("adv_vat")?, &ac)?,
            functional_vat: mk_money(r.i("func_vat")?, &fc)?,
        }))
    }

    async fn clear_advance_ledger(
        &mut self,
        kind: RuVatAdvanceLedgerKind,
        inv_id: &TaxId,
        expected_party: &PartyId,
        clear_vat: Money,
        now_ms: i64,
    ) -> Result<RuVatAdvanceLedgerRow, ProblemDetails> {
        let Some(row) = self.load_advance_ledger(kind, inv_id).await? else {
            return Err(err_pd(
                404,
                "aifina.tax.advance_ledger_not_found",
                "ledger missing",
            ));
        };
        let next = validate_advance_clear(&row, expected_party, clear_vat)?;
        let sql = "UPDATE ru_vat_advance_ledger SET open_vat_minor=open_vat_minor-$4, updated_at_ms=$5 \
                   WHERE org_id=$1 AND ledger_kind=$2 AND vat_invoice_id=$3 AND party_id=$6 AND currency_code=$7 AND open_vat_minor>=$4";
        let args = Args::default()
            .ts(&[
                self.0.org_id().as_str(),
                adv_kind_str(kind),
                inv_id.as_str(),
            ])
            .is(&[clear_vat.minor, now_ms])
            .ts(&[expected_party.as_str(), clear_vat.currency.as_str()])
            .0;
        if self.0.exec(sql, args).await? != 1 {
            return Err(err_pd(422, "aifina.tax.advance_vat_overdraft", "overdraft"));
        }
        Ok(RuVatAdvanceLedgerRow {
            open_vat: Money::new(next, clear_vat.currency).map_err(db_err)?,
            updated_at_ms: now_ms,
            ..row
        })
    }
}
