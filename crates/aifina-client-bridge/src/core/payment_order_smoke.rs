use super::journal_host::{envelope, initialize};
use crate::api::dispatch_command;
use aifina_core::PaymentId;
use aifina_store_sqlite::engines::bank::storage::DRAFT;
use aifina_testkit::document_scenario::Call;
use serde_json::json;

#[tokio::test]
async fn payment_order_smoke_native_push_requires_hardware_factor_before_queue()
-> Result<(), Box<dyn std::error::Error>> {
    let (_root, _dir, _seal, org, init) = initialize().await?;
    let payload = json!({"orderId":PaymentId::generate(),"amount":{"minor":"215","currency":"RUB"},"payeeAccount20":"12345678901234567890"});
    let cmd = envelope(&org, Call::new(DRAFT, "unsigned-payment", payload))?;
    let problem = dispatch_command(&init.core, cmd)
        .await
        .expect_err("missing hardware proof");
    assert_eq!(problem.code, "aifina.auth.ai_execution_forbidden");
    let tx = init.core.engine.host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT count(*) FROM bnk_sync_job WHERE job_kind='DRAFT'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}
