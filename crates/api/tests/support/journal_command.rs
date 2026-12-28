/// Command dispatch shared by journal fixtures and license-only hosts.
pub(super) async fn command(
    bus: &impl aifina_ports::CommandBus,
    c: &aifina_core::TenantCtx,
    call: aifina_testkit::document_scenario::Call,
) -> Result<(String, bool), String> {
    use aifina_ports::CommandEnvelope;
    use serde_json::Value;

    let result = bus
        .dispatch(
            c,
            CommandEnvelope {
                command_key: call.key.into(),
                idempotency_key: call.idempotency,
                payload: call.body,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok((
        result
            .data
            .get("entryId")
            .or_else(|| result.data.get("aggregateId"))
            .or_else(|| result.data.get("confirmationId"))
            .and_then(Value::as_str)
            .unwrap_or(result.cmd_receipt_id.as_str())
            .to_owned(),
        result.idempotency_replayed,
    ))
}
