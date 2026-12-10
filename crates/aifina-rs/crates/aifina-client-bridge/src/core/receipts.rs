use super::write_problem;
use aifina_core::{CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{
    CommandEnvelope as PortsCommandEnvelope, CommandReceipt as PortsCommandReceipt,
};
use aifina_store_sqlite::{
    rusqlite::{OptionalExtension, params},
    standalone_db_opener::LocalImmediateTx,
};

pub(super) fn replay(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &PortsCommandEnvelope,
    payload_jcs: &str,
    expected_version: Option<i64>,
) -> Result<Option<PortsCommandReceipt>, ProblemDetails> {
    use aifina_store_sqlite::adapters::scenario::flexcrm;
    if flexcrm::direction(&cmd.command_key).is_some() {
        return flexcrm::local_replay(tx, ctx, cmd, payload_jcs);
    }
    let stored = tx.conn().map_err(write_problem)?.query_row(
        "SELECT cmd_receipt_id, aggregate_id, expected_version, new_version, command_type, payload_jcs, committed_at_utc_ms, result_jcs
         FROM local_cmd_receipt WHERE org_id = ?1 AND idempotency_key = ?2",
        params![ctx.org_id.as_str(), &cmd.idempotency_key],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?,
                r.get::<_, i64>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?, r.get::<_, Option<String>>(7)?)),
    ).optional().map_err(|e| ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string()).with_status(500))?;
    let Some((id, aggregate, version, new_version, key, payload, committed, result)) = stored
    else {
        return Ok(None);
    };
    if key != cmd.command_key || payload != payload_jcs || version != expected_version {
        return Err(ProblemDetails::from_code("aifina.idempotency.payload_mismatch",
            format!("Idempotency-Key '{}' was already committed with a different command, payload, or expected_version", cmd.idempotency_key))
            .with_status(409).with_hint("Use a fresh Idempotency-Key for distinct command parameters."));
    }
    Ok(Some(PortsCommandReceipt {
        cmd_receipt_id: CommandReceiptId::parse(&id).map_err(|e| {
            ProblemDetails::from_code("aifina.infra.sqlite_read_failed", e.to_string())
                .with_status(500)
        })?,
        status_code: 200,
        data: crate::adapters::receipt_data(
            &key,
            result.as_deref(),
            serde_json::json!({
                "aggregateId": aggregate, "newVersion": new_version, "committedAtUtcMs": committed,
            }),
        )?,
        idempotency_replayed: true,
    }))
}

pub(super) fn validate_key(key: &str) -> Result<(), ProblemDetails> {
    let idem_len = key.len();
    if !(16..=128).contains(&idem_len) || !key.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.invalid_key",
            "Idempotency-Key must be 16..=128 printable ASCII characters",
        )
        .with_status(400));
    }

    Ok(())
}
