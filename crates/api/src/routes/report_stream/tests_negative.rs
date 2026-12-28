//! Negative K15 tests: revocation/retry in same org and tamper rejection with preserved totals.
use super::parsers::{parse_pdf_osv_rows, parse_xlsx_osv_rows, read_all};
use super::tests::{Fault, assert_rows_match_f12_161, setup};
use super::*;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn osv_export_aborts_on_revocation_and_retries_full_in_same_org()
-> Result<(), Box<dyn std::error::Error>> {
    for pdf in [true, false] {
        let (state, mut pctx, host) = setup(Fault::RevokeOnSecondPage)?;
        let before_epoch = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
        let err = produce(&state, &pctx, pdf)
            .await
            .expect_err("revocation on page 2 must abort without returning a file");
        assert_eq!(err.code, "aifina.analytics.scope_partial_restricted");
        assert_eq!(host.calls.load(Ordering::SeqCst), 2);

        // Stale epoch is also rejected before reading page 1.
        host.set_fault(Fault::None);
        host.reset_calls();
        let stale = produce(&state, &pctx, pdf)
            .await
            .expect_err("stale epoch must be rejected before reading");
        assert_eq!(stale.code, "aifina.auth.policy_epoch_stale");
        assert_eq!(host.calls.load(Ordering::SeqCst), 0);

        // Restore access in the exact same org and restart cleanly from page 1.
        pctx.tenant_ctx.policy_epoch = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
        assert!(pctx.tenant_ctx.policy_epoch > before_epoch);
        assert!(pctx.parsed_body.get("cursor").is_none());

        host.reset_calls();
        let (retry_file, retry_mime, retry_pin) = produce(&state, &pctx, pdf).await?;
        let expected_mime = if pdf { "application/pdf" } else { XLSX };
        assert_eq!((retry_mime, retry_pin.as_str()), (expected_mime, "200"));
        assert_eq!(host.calls.load(Ordering::SeqCst), 3);

        // Collect F12 baseline from the exact same org/snapshot and verify all 161 rows again.
        let (other_file, _, _) = produce(&state, &pctx, !pdf).await?;
        let mut query = request(&pctx.parsed_body)?;
        let mut f12_rows = Vec::new();
        loop {
            let page = state
                .semantic_query
                .execute(&pctx.tenant_ctx, query.clone())
                .await?;
            if let Value::Array(rows) = page.data["rows"].clone() {
                f12_rows.extend(rows);
            }
            match page.next_cursor {
                Some(c) => query.cursor = Some(c),
                None => break,
            }
        }
        let (pdf_file, xlsx_file) = if pdf {
            (retry_file, other_file)
        } else {
            (other_file, retry_file)
        };
        let pdf_rows = parse_pdf_osv_rows(&read_all(pdf_file)?, "200", true)?;
        let xlsx_rows = parse_xlsx_osv_rows(&read_all(xlsx_file)?, true)?;
        assert_rows_match_f12_161(&pdf_rows, &xlsx_rows, &f12_rows)?;
    }
    Ok(())
}

#[tokio::test]
async fn osv_export_aborts_on_tamper_even_when_count_and_totals_match()
-> Result<(), Box<dyn std::error::Error>> {
    // Legacy v1 with limit 80 for 161 rows fails without producing a truncated file.
    let (state, mut legacy_ctx, _) = setup(Fault::None)?;
    legacy_ctx.parsed_body["filters"]
        .as_object_mut()
        .ok_or("filters")?
        .remove("pageVersion");
    for pdf in [true, false] {
        let err = produce(&state, &legacy_ctx, pdf)
            .await
            .expect_err("legacy v1 must reject 161 rows at limit 80");
        assert_eq!(err.status, 422);
        assert!(err.detail.contains("pageVersion \"v2\""));
    }

    for fault in [
        Fault::DropRowOnSecondPage,
        Fault::DuplicateRowOnSecondPage,
        Fault::DriftTotalsOnSecondPage,
        Fault::SwapAccountIdKeepSortKey,
        Fault::ReorderRowsOnSecondPage,
        Fault::SpoofRowCurrencyKeepMinor,
        Fault::SpoofTotalsCurrencyKeepMinor,
        Fault::TamperScopeTagKeepAccount,
        Fault::TamperLayerOnSecondPage,
        Fault::TamperNextCursor,
    ] {
        for pdf in [true, false] {
            let (state, pctx, _) = setup(fault)?;
            let err = produce(&state, &pctx, pdf)
                .await
                .err()
                .ok_or_else(|| format!("expected export abort for {fault:?}, pdf={pdf}"))?;
            assert_eq!(err.status, 422, "fault={fault:?}, pdf={pdf}, err={err:?}");
        }
    }
    Ok(())
}
