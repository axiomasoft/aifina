use super::*;
use crate::adapters::bank::{command_ability, query_ability};
use aifina_core::{ActorId, BusinessDate, CurrencyCode, OrgId, PaymentId, WireMoney};

fn ids() -> (OrgId, ActorId, PaymentId, PaymentId) {
    (
        OrgId::from_parts(1, 0, 1),
        ActorId::from_parts(1, 0, 2),
        PaymentId::from_parts(1, 0, 3),
        PaymentId::from_parts(1, 0, 4),
    )
}

fn period() -> DateRange {
    let day = BusinessDate::parse("2026-12-21").expect("date");
    DateRange::new(day, day).expect("range")
}

#[test]
fn registry_abilities_distinguish_write_and_read_without_legacy_alias() {
    for cmd in [
        STAGE_FILE_COMMAND,
        REQUEST_SYNC_COMMAND,
        ACCEPT_COMMAND,
        CANCEL_COMMAND,
        LEGACY_IMPORT_COMMAND,
        LEGACY_SYNC_COMMAND,
    ] {
        assert_eq!(command_ability(cmd), Some("bank.statement.import_match"));
    }
    for qry in [
        READ_ATTEMPT_QUERY,
        LOOKUP_BY_INTENT_QUERY,
        UNPROCESSED_REPORT_QUERY,
    ] {
        assert_eq!(query_ability(qry), Some("bank.statement.read"));
    }
    assert_ne!(STAGE_FILE_COMMAND, LEGACY_IMPORT_COMMAND);
    assert_ne!(REQUEST_SYNC_COMMAND, LEGACY_SYNC_COMMAND);
}

#[test]
fn z109_preview_cancel_transition_and_zero_effects_contract() {
    assert!(
        validate_transition(
            AttemptState::Queued,
            AttemptState::Parsed,
            TransitionOwner::StatementParser
        )
        .is_ok()
    );
    assert!(
        validate_transition(
            AttemptState::Parsed,
            AttemptState::Reviewed,
            TransitionOwner::CommitEngine
        )
        .is_ok()
    );
    assert!(
        validate_transition(
            AttemptState::Reviewed,
            AttemptState::Cancelled,
            TransitionOwner::User
        )
        .is_ok()
    );
    assert!(
        validate_transition(
            AttemptState::Queued,
            AttemptState::Rejected,
            TransitionOwner::StatementParser
        )
        .is_ok()
    );
    // Forbidden shortcut: parser or user cannot jump directly from Queued to Accepted.
    for owner in [TransitionOwner::StatementParser, TransitionOwner::User] {
        let err = validate_transition(AttemptState::Queued, AttemptState::Accepted, owner)
            .expect_err("direct accept must be blocked");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.invalid_attempt_transition");
    }

    let (_, _, _, attempt_id) = ids();
    let mut totals = BTreeMap::new();
    totals.insert(
        "RUB".into(),
        CurrencyTotals {
            new_inflow: WireMoney::new(0, CurrencyCode::RUB),
            new_outflow: WireMoney::new(14_000_000, CurrencyCode::RUB),
            duplicate_inflow: WireMoney::new(0, CurrencyCode::RUB),
            duplicate_outflow: WireMoney::new(0, CurrencyCode::RUB),
        },
    );
    let view = ImportAttemptView {
        contract_version: INTERACTIVE_IMPORT_VERSION.into(),
        attempt_id,
        intent_key: "intent-z109".into(),
        preview_version: 2,
        state: AttemptState::Cancelled,
        source_kind: AttemptSourceKind::File,
        period: period(),
        accounts: vec![
            AccountAttemptResult {
                account_id: Some(PaymentId::from_parts(1, 0, 10)),
                account20: "40702810200000000001".into(),
                unknown_account: false,
                coverage: CoverageStatus::Partial,
                totals_by_currency: totals,
                items: vec![
                    AttemptLineSummary {
                        line_index: 0,
                        disposition: EntryDisposition::New,
                        selected: false,
                        reason_code: None,
                        statement_tx_id: None,
                    },
                    AttemptLineSummary {
                        line_index: 1,
                        disposition: EntryDisposition::New,
                        selected: false,
                        reason_code: None,
                        statement_tx_id: None,
                    },
                    AttemptLineSummary {
                        line_index: 2,
                        disposition: EntryDisposition::Rejected,
                        selected: false,
                        reason_code: Some("invalid_booking_date".into()),
                        statement_tx_id: None,
                    },
                ],
                receipt_id: None,
            },
            AccountAttemptResult {
                account_id: None,
                account20: "40702810200000009999".into(),
                unknown_account: true,
                coverage: CoverageStatus::MissingEvidence,
                totals_by_currency: BTreeMap::new(),
                items: Vec::new(),
                receipt_id: None,
            },
        ],
        legacy_fallback_used: false,
    };
    let json = serde_json::to_value(&view).expect("serialize");
    assert_eq!(
        json["accounts"][0]["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
        "14000000"
    );
    assert_eq!(json["accounts"][1]["unknownAccount"], true);
    assert_eq!(json["accounts"][0]["receiptId"], serde_json::Value::Null);
    assert_eq!(json["legacyFallbackUsed"], false);
}

#[test]
fn z111_and_z119_intent_binding_replay_and_body_conflict() {
    let (org, actor, conn, _) = ids();
    let original = serde_json::json!({
        "contractVersion": "2",
        "previewVersion": 3,
        "selectedIndices": [0, 1],
        "sourceKind": "API_POLL"
    });
    let binding = IntentBinding::bind(
        org,
        actor,
        conn,
        "intent-z119",
        INTERACTIVE_IMPORT_VERSION,
        ACCEPT_COMMAND,
        &original,
    )
    .expect("bind");
    assert_eq!(
        binding.check_replay(&original).expect("identical replay"),
        ReplayMatch::ReturnExisting
    );
    let mutated = serde_json::json!({
        "contractVersion": "2",
        "previewVersion": 3,
        "selectedIndices": [0],
        "sourceKind": "API_POLL"
    });
    let err = binding
        .check_replay(&mutated)
        .expect_err("mutated selection must conflict");
    assert_eq!(err.status, 409);
    assert_eq!(err.code, "aifina.idempotency.payload_mismatch");
}

#[test]
fn z129_version_negotiation_blocks_unknown_and_preserves_rollback_reads() {
    let (org, actor, conn, _) = ids();
    let enabled = ImportContractPolicy::v2_enabled();
    for channel in [ClientChannel::NativeBridge, ClientChannel::WebOpenApi] {
        let ok = enabled
            .negotiate(channel, "2", true)
            .expect("v2 write accepted");
        assert!(!ok.fallback_to_legacy);
        assert!(!ok.read_only_historical);

        let err = enabled
            .negotiate(channel, "99", true)
            .expect_err("unknown version rejected pre-write");
        assert_eq!(err.status, 426);
        assert_eq!(err.code, "aifina.bank.unsupported_import_version");
        assert!(err.detail.contains("fallbackToLegacy=false"));
    }

    // Disabling v2 announcement blocks new writes while keeping historical reads authorized.
    let rolled_back = enabled.rollback_disable_v2_announcement();
    assert_eq!(rolled_back.last_confirmed_version.as_deref(), Some("2"));
    for channel in [ClientChannel::NativeBridge, ClientChannel::WebOpenApi] {
        let err = rolled_back
            .negotiate(channel, "2", true)
            .expect_err("disabled write version rejected");
        assert_eq!(err.status, 409);
        assert_eq!(err.code, "aifina.bank.import_version_disabled");

        let read_ok = rolled_back
            .negotiate(channel, "2", false)
            .expect("historical read remains open");
        assert!(read_ok.read_only_historical);
        assert!(!read_ok.fallback_to_legacy);
    }

    // Forbid binding v2 interactive flow to legacy immediate import command.
    let fallback_err = IntentBinding::bind(
        org,
        actor,
        conn,
        "intent-no-fallback",
        INTERACTIVE_IMPORT_VERSION,
        LEGACY_IMPORT_COMMAND,
        &serde_json::json!({}),
    )
    .expect_err("legacy fallback forbidden");
    assert_eq!(fallback_err.status, 409);
    assert_eq!(fallback_err.code, "aifina.bank.legacy_fallback_forbidden");
}
