//! Count calls before content-address deduplication.
use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::*;
use std::sync::{Arc, atomic::Ordering};

pub(super) struct Counted(pub Arc<dyn FileCustodyPort>, pub Arc<super::Pages>);
impl FileCustodyPort for Counted {
    fn put_immutable_blob<'a>(
        &'a self,
        org: &'a OrgId,
        bytes: &'a [u8],
        mime: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        self.1.puts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let receipt = self.0.put_immutable_blob(org, bytes, mime, key).await?;
            if key == "report-delivery-interrupt" {
                self.1.retained.notify_one();
                self.1.resume.notified().await;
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
        org: &'a OrgId,
        b: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        until: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        self.0.apply_retention_hold(org, b, mode, until)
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

#[tokio::test]
async fn cancelled_after_put_does_not_duplicate_custody() -> super::Check {
    let pages = Arc::new(super::Pages::default());
    let (state, app) = super::host(pages.clone())?;
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let worker = tokio::spawn({
        let app = app.clone();
        async move { super::post(&app, "interrupt", None).await }
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        pages.retained.notified(),
    )
    .await?;
    worker.abort();
    assert!(worker.await.expect_err("interrupted").is_cancelled());
    state.set_clock_override_epoch_secs(Some(1_800_000_031));
    super::problem(
        super::post(&app, "interrupt", None).await?,
        409,
        "aifina.idempotency.command_in_progress",
    )
    .await?;
    assert_eq!(pages.puts.load(Ordering::SeqCst), 1);
    Ok(())
}
