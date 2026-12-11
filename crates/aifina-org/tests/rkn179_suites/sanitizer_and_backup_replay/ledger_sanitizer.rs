use super::*;

struct RecordingBus;
impl CommandBus for RecordingBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::from_parts(1_760_000_000_000, 0, 1),
                status_code: 200,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

#[tokio::test]
async fn ledger_sanitizer_middleware_and_ai_forbidden_guard() -> Result<(), String> {
    let bus = PiiLedgerSanitizerMiddleware::new(Arc::new(RecordingBus));
    let ctx = test_human_tenant_ctx(
        "ten_01J00000000000000000000301",
        "org_01J00000000000000000000301",
        "usr_01J00000000000000000000301",
    )?;

    // Passport, SNILS, and FIO in description -> 422 without echoing raw PII value!
    for (leak_label, raw_val) in [
        ("passport", "4512 345678"),
        ("snils", "112-233-445 95"),
        ("fio", "Петров Сергей Владимирович"),
    ] {
        let err = bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: "ledger.post_manual_memo".to_owned(),
                    idempotency_key: format!("idem_leak_{leak_label}_0001"),
                    payload: json!({ "description": format!("Оплата {raw_val} за услуги") }),
                },
            )
            .await
            .err()
            .ok_or("leaking PII must be rejected with 422")?;
        assert_eq!(err.status, 422);
        assert!(
            err.violations
                .iter()
                .any(|v| v.code == PII_LEAK_VIOLATION_CODE)
        );
        let jcs = aifina_core::canonicalize_jcs_string(&err).map_err(|e| e.to_string())?;
        assert!(
            !jcs.contains(raw_val),
            "RFC 9457 error MUST NOT echo leaking PII value"
        );
    }

    // Blocker 2: Raw `piiPayload` MUST NEVER pass through CommandBus / sys_outbox!
    let raw_pii_bus_err = bus
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "org.party.upsert".to_owned(),
                idempotency_key: "idem_party_person_raw_pii".to_owned(),
                payload: json!({
                    "partyId": "pty_01J00000000000000000000333",
                    "kind": "person",
                    "name": "Иванов Иван Иванович",
                    "piiPayload": { "fio": "Иванов Иван Иванович" }
                }),
            },
        )
        .await
        .err()
        .ok_or("raw piiPayload on CommandBus MUST be rejected with 422 (Blocker 2)")?;
    assert_eq!(raw_pii_bus_err.status, 422);
    assert!(
        raw_pii_bus_err
            .violations
            .iter()
            .any(|v| v.code == PII_LEAK_VIOLATION_CODE)
    );

    // Sanitized person party upsert (with piiSubjectId, 0 raw piiPayload) forces surrogate `Физлицо #<party_id>`.
    let pty_res = bus
        .dispatch(
            &ctx,
            CommandEnvelope {
                command_key: "org.party.upsert".to_owned(),
                idempotency_key: "idem_party_person_0001".to_owned(),
                payload: json!({
                    "partyId": "pty_01J00000000000000000000333",
                    "kind": "person",
                    "name": "Иванов Иван Иванович",
                    "piiSubjectId": "pii_01J00000000000000000000333"
                }),
            },
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(
        pty_res.data["name"],
        "Физлицо #pty_01J00000000000000000000333"
    );
    Ok(())
}
