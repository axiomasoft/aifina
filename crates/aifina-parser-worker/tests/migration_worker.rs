//! Exercise the shipping extension through AFSB, including its private IPC lane.
#![forbid(unsafe_code)]

use aifina_core::{PrefixedUlid, jcs_sha256_hex};
use aifina_migration::ingest::{
    DonorTopology,
    staging::{Document, Source},
};
use aifina_parser_sandbox::{
    SandboxRunOutcome, SandboxedParserHost, WorkerRequest, extract_worker_payload,
};
use aifina_parser_worker::{NORMALIZE_MIGRATION, NormalizeMigration};
use aifina_ports::SandboxQuota;
use aifina_testkit::extractor_archive::afmig;
use serde_json::{Value, json};

type Error = Box<dyn std::error::Error>;

fn run(request: WorkerRequest, body: &[u8]) -> Result<SandboxRunOutcome, Error> {
    let host = SandboxedParserHost::new(env!("CARGO_BIN_EXE_aifina-parser-worker").into(), None);
    let outcome = host
        .execute_raw(&SandboxQuota::default_afmig(), &request, body)
        .map_err(|e| e.code)?;
    assert!(
        outcome.stderr_capped.is_empty(),
        "unexpected worker diagnostics"
    );
    Ok(outcome)
}

fn normalize(body: &[u8]) -> Result<SandboxRunOutcome, Error> {
    let params = NormalizeMigration {
        org: PrefixedUlid::parse("org_01J00000000000000000000000")?,
        document: Document::Source(Source::Afmig),
        topology: DonorTopology::OperationalOnly,
    };
    let outcome = run(
        WorkerRequest::Extension {
            kind: NORMALIZE_MIGRATION.into(),
            params: serde_json::to_value(params)?,
        },
        body,
    )?;
    assert!(!outcome.watchdog_killed);
    assert_eq!(outcome.terminating_signal, None);
    Ok(outcome)
}

#[test]
fn verified_archive_separates_subjects_and_preserves_control_totals() -> Result<(), Error> {
    let outcome = normalize(&afmig("EXTRACTED", false, false)?)?;
    let header = outcome.response.as_ref().ok_or("missing response")?;
    assert!(
        header.ok
            && header.problem_code.is_none()
            && header.detail.is_none()
            && header.payload.is_null()
    );
    let mut payload = extract_worker_payload(outcome).map_err(|e| e.code)?;
    let subjects = payload["subjects"].take();
    assert!(subjects == json!([r#"{"passport":"0000 000000"}"#]));
    let public = serde_json::to_string(&payload)?;
    for marker in ["passport", "0000 000000", "Private Name", "pii/"] {
        assert!(!public.contains(marker));
    }
    assert_eq!(payload["topology"], "ACCOUNTING_SINGLE");
    assert_eq!(
        payload["adapter_status"]["SUBLEDGER_06B_HR_PII_SUBJECTS"],
        "EXTRACTED"
    );
    let chunks = payload["chunks"].as_array().ok_or("missing chunks")?;
    let mut batches = Vec::new();
    for chunk in chunks {
        let mut batch = Vec::new();
        for row in chunk.as_array().ok_or("expected row array")? {
            let raw = row["raw"].as_str().ok_or("missing row")?;
            let record: Value = serde_json::from_str(raw)?;
            assert_eq!(row["hash"], record["fingerprint"]);
            batch.push(raw);
        }
        batches.push(batch);
    }
    assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [500, 2]);
    // Independent canonical ordered-row vector shared with the adapter smoke test.
    assert_eq!(
        jcs_sha256_hex(&batches)?,
        "19c785f123c746720aa95cc8e8745a64c88d9580b1fc428509008b1d37b2eb91"
    );
    for (index, account, debit, credit) in [(0, "62", "10001", "0"), (1, "80", "0", "10001")] {
        let row: Value = serde_json::from_str(batches[0][index])?;
        assert_eq!(row["account"], account);
        assert_eq!(row["role"], "CONTROL_OSV");
        assert_eq!(
            row["balances"]["closing"],
            json!([
                {"currency":"RUB","minor":debit}, {"currency":"RUB","minor":credit}
            ])
        );
    }
    Ok(())
}

#[test]
fn corrupt_archive_returns_only_a_bounded_validation_problem() -> Result<(), Error> {
    for (status, tamper, unsafe_mode) in [
        ("EXTRACTED", true, false),
        ("EXTRACTED", false, true),
        ("INVALID_STATUS", false, false),
        ("NOT_APPLICABLE", false, false),
        ("UNIMPLEMENTED_ADAPTER", false, false),
    ] {
        let outcome = normalize(&afmig(status, tamper, unsafe_mode)?)?;
        let header = outcome.response.as_ref().ok_or("missing rejection")?;
        assert!(!header.ok && header.payload.is_null() && outcome.response_body.is_empty());
        let Err(problem) = extract_worker_payload(outcome) else {
            return Err("invalid archive produced staging data".into());
        };
        assert_eq!(problem.code, "aifina.validation.invalid_payload");
        assert!(problem.detail == "invalid migration source");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_death_yields_no_staging_payload() -> Result<(), Error> {
    for action in ["socket", "fork"] {
        let outcome = run(
            WorkerRequest::SandboxSelfTest {
                action: action.into(),
            },
            &[],
        )?;
        assert_eq!(outcome.terminating_signal, Some(31)); // SIGSYS
        assert!(outcome.response.is_none() && outcome.response_body.is_empty());
        let Err(problem) = extract_worker_payload(outcome) else {
            return Err("killed worker produced staging data".into());
        };
        assert_eq!(problem.code, "aifina.parser.sandbox_timeout_or_killed");
    }
    Ok(())
}
