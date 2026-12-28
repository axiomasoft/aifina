//! Exercise the real relay and CAS with inconsistent retention receipts, then restart.
use super::{Case, TestResult, Writer};
use aifina_core::{OrgId, ProblemDetails, TaxId};
use aifina_ports::*;
use aifina_store_sqlite::engines::tks::delivery::{Operators, deliver};
use aifina_testkit::tks_receipts::{ACK_AT, CUSTODY, ID, PDO};

struct Fault<'a>(&'a dyn FileCustodyPort, &'static str);
impl FileCustodyPort for Fault<'_> {
    fn put_immutable_blob<'a>(
        &'a self,
        org: &'a OrgId,
        bytes: &'a [u8],
        mime: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        assert_eq!((bytes, mime, key), (PDO.as_bytes(), "application/json", ID));
        Box::pin(async move {
            let mut receipt = self.0.put_immutable_blob(org, bytes, mime, key).await?;
            assert_eq!(receipt.blob_ref.0, CUSTODY);
            if self.1 == "digest" {
                receipt.sha256_hex = "0".repeat(64);
            }
            Ok(receipt)
        })
    }
    fn get_blob_stream<'a>(
        &'a self,
        org: &'a OrgId,
        b: &'a CustodyBlobRef,
        start: Option<u64>,
        end: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        self.0.get_blob_stream(org, b, start, end)
    }
    fn apply_retention_hold<'a>(
        &'a self,
        _: &'a OrgId,
        b: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        until: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        assert_eq!(b.0, CUSTODY);
        assert_eq!(mode, CustodyHoldMode::LegalHold);
        assert_eq!(until, 1_985_734_483);
        Box::pin(async move {
            Ok(CustodyHoldReceipt {
                mode: if self.1 == "mode" {
                    CustodyHoldMode::WormRetention
                } else {
                    mode
                },
                blob_ref: if self.1 == "reference" {
                    CustodyBlobRef("vault://other".into())
                } else {
                    b.to_owned()
                },
                locked_http_423: self.1 != "lock",
                retain_until_epoch_seconds: if self.1 == "short" { until - 1 } else { until },
            })
        })
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        org: &'a OrgId,
        b: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        self.0.verify_custody_integrity(org, b)
    }
    fn delete_blob<'a>(
        &'a self,
        org: &'a OrgId,
        b: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        self.0.delete_blob(org, b)
    }
}

struct Accepted;
impl EgressPort for Accepted {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        _: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async {
            Err(ProblemDetails::from_code(
                "aifina.tks.duplicate",
                "unexpected send",
            ))
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        _: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        assert_eq!(key, ID);
        Box::pin(async {
            Ok(Some(EgressResponse {
                status_code: 200,
                body_bytes: PDO.as_bytes().to_vec(),
                headers: Default::default(),
            }))
        })
    }
}

fn operators() -> TestResult<Operators> {
    Ok(serde_json::from_value(
        serde_json::json!({"kontur":{"uri":"https://standby.test","pin":"7".repeat(64)}}),
    )?)
}
pub(super) async fn refuse_nonstatutory(case: &Case, w: &Writer) -> TestResult {
    let e = deliver(
        &w.store(),
        &case.ctx,
        &TaxId::parse(ID)?,
        &operators()?,
        &Accepted,
        &w.vault,
        ACK_AT,
    )
    .await
    .err()
    .ok_or("legacy artifact reached the gateway")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.tax.invalid_input")
    );
    assert_eq!(
        e.detail,
        "invalid declaration encoding, file identity, recipient or budget code"
    );
    Ok(())
}
pub(super) async fn verify(case: &Case, w: &Writer) -> TestResult {
    let ops = operators()?;
    for fault in ["digest", "reference", "mode", "lock", "short"] {
        let error = deliver(
            &w.store(),
            &case.ctx,
            &TaxId::parse(ID)?,
            &ops,
            &Accepted,
            &Fault(&w.vault, fault),
            ACK_AT,
        )
        .await
        .err()
        .ok_or("bad hold")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (422, "aifina.tax.invalid_input")
        );
        assert_eq!(
            error.detail,
            if fault == "digest" {
                "operator receipt custody mismatch"
            } else {
                "operator receipt hold failed"
            }
        );
        assert_eq!(w.verify(false).await?, None);
    }
    Ok(())
}
pub(super) async fn locked(org: &OrgId, vault: &dyn FileCustodyPort) -> TestResult {
    let b = CustodyBlobRef(CUSTODY.into());
    let e = vault
        .delete_blob(org, &b)
        .await
        .err()
        .ok_or("legal hold must survive reopening")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (423, "axioma.archive.legal_hold_locked")
    );
    assert_eq!(
        vault.get_blob_stream(org, &b, None, None).await?,
        PDO.as_bytes()
    );
    Ok(())
}
