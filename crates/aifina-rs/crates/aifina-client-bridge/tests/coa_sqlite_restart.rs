//! Encrypted SQLite 3.54 STRICT native host restart contract for CoA profiles (94н + MGMT),
//! `000.OB` bridge, expanded settlement balance (FSBU 4/2023 p.12), `BLAKE3` dimension interning,
//! temporal supersede, negative checks, tenant isolation, replay across reopen, and upgrade guards.

use std::collections::BTreeMap;

use aifina_client_bridge::api::*;
use aifina_core::{
    CommandReceiptId, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid, canonicalize_jcs_string,
};
use aifina_ledger::domain::coa::{AccountPolicyValidator, AccountVersion, ContractAccountBalance};
use aifina_testkit::license::{signed_license, write_test_axlic_keys};
use serde_json::{Value, json};

#[path = "coa_sqlite_restart/temporal_and_ownership.rs"]
mod temporal_and_ownership;
#[path = "coa_sqlite_restart/upgrade_and_guards.rs"]
mod upgrade_and_guards;

const RSBU_94N_JCS: &str =
    include_str!("../../../../../packs/ru/data/coa/rsbu_94n_baseline.jcs.json");
const MGMT_JCS: &str = include_str!("../../aifina-ledger/assets/coa/mgmt_baseline.jcs.json");

fn envelope(
    org: &OrgId,
    key: &str,
    idem: &str,
    body: &Value,
) -> Result<CommandEnvelopeDto, String> {
    Ok(CommandEnvelopeDto {
        cmd_id: CommandReceiptId::generate().to_string(),
        idempotency_key: idem.to_owned(),
        org_id: org.to_string(),
        command_type: key.to_owned(),
        payload_jcs: canonicalize_jcs_string(body).map_err(|e| e.to_string())?,
        expected_version: None,
        actor_proof: None,
    })
}

macro_rules! send {
    ($core:expr, $org:expr, $key:expr, $idem:expr, $body:expr) => {{
        match envelope(&$org, $key, $idem, $body) {
            Ok(env) => dispatch_command(&$core, env)
                .await
                .map(|r| (r.cmd_receipt_id, r.idempotency_replayed))
                .map_err(|e| format!("{}: {}", e.code, e.detail)),
            Err(e) => Err(e),
        }
    }};
}

macro_rules! read {
    ($core:expr, $key:expr, $filters:expr) => {{
        let raw = query_metadata(
            &$core,
            $key.to_owned(),
            canonicalize_jcs_string($filters).map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
        serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string())
    }};
}

#[tokio::test]
async fn coa_94n_and_blake3_dimensions_survive_encrypted_native_restart() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = root.path().join("store");
    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let sk = write_test_axlic_keys(&dir)?;
    let dir_s = dir.to_string_lossy().into_owned();
    let seal_s = root.path().join("seal").to_string_lossy().into_owned();
    let org = OrgId::generate();
    let password = "CoaStoreTesting#2026!";

    let init = initialize_local_core(
        dir_s.clone(),
        org.to_string(),
        "in_memory_test".into(),
        password.into(),
        seal_s.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Activate signed test license for commercial writes.
    let mut activation = envelope(
        &org,
        "lic.envelope.override",
        "coa-sqlite-license-0001",
        &Value::Null,
    )?;
    activation.payload_jcs = signed_license(&sk)?;
    activation.actor_proof = Some(HumanActorProofDto {
        challenge_id: "coa-sqlite-test".into(),
        key_id: "key".into(),
        algorithm: "Ed25519".into(),
        digest_hex: "0".repeat(64),
        signature_b64: "c2ln".into(),
        attestation_level: "HardwareBacked".into(),
    });
    dispatch_command(&init.core, activation)
        .await
        .map_err(|e| e.to_string())?;

    // 1. Bootstrap BOTH 94n profile and universal MGMT profile through the same universal loader.
    let boot_94n_body = json!({
        "profileJcs": RSBU_94N_JCS,
        "currency": "RUB",
        "effectiveOn": "2026-01-01"
    });
    let (rcpt_boot, rep_boot) = send!(
        init.core,
        org,
        "coa.profile.bootstrap",
        "coa-sq-boot-94n-0001",
        &boot_94n_body
    )?;
    assert!(!rep_boot);
    // Repeated bootstrap with different idempotency key preserves all AccountIds.
    send!(
        init.core,
        org,
        "coa.profile.bootstrap",
        "coa-sq-boot-94n-0002",
        &boot_94n_body
    )?;
    send!(
        init.core,
        org,
        "coa.profile.bootstrap",
        "coa-sq-boot-mgmt-0001",
        &json!({"profileJcs": MGMT_JCS, "currency": "USD", "effectiveOn": "2026-01-01"})
    )?;

    // 2. Verify 94n completeness, 000.OB hidden in trial balance, and FSBU 4/2023 p.12 expanded balance.
    let slice_2026 = json!({"validOn": "2026-06-01", "knownAtMs": 4_000_000_000_000_i64});
    let tb_json = read!(
        init.core,
        "coa.trial_balance.accounts",
        &json!({"bookScope": "RSBU", "slice": slice_2026})
    )?;
    let tb_versions: Vec<AccountVersion> =
        serde_json::from_value(tb_json).map_err(|e| e.to_string())?;
    assert!(tb_versions.iter().all(|v| v.code != "000.OB"));
    let by_code: BTreeMap<&str, &AccountVersion> =
        tb_versions.iter().map(|v| (v.code.as_str(), v)).collect();
    for syn in ["60", "62", "76", "90", "91", "99"] {
        assert!(
            !by_code[syn].is_postable,
            "synthetic {syn} must not be postable"
        );
    }
    for leaf in [
        "60.01", "60.02", "62.01", "62.02", "76.АВ", "76.ВА", "68.90", "68.90.R", "68.90.P", "001",
        "012",
    ] {
        assert!(by_code[leaf].is_postable, "leaf {leaf} must be postable");
    }
    let bridge_v: AccountVersion = serde_json::from_value(read!(
        init.core,
        "coa.account.as_of",
        &json!({"bookScope": "RSBU", "code": "000.OB", "slice": slice_2026})
    )?)
    .map_err(|e| e.to_string())?;
    assert_eq!(bridge_v.code, "000.OB");

    // FSBU 4/2023 p.12: Contract A Dr 62.01 = 500_000; Contract B Cr 62.02 = 122_000 + Dr 76.АВ = 22_000.
    let rub = CurrencyCode::parse("RUB").map_err(|e| e.to_string())?;
    let party = PartyId::generate();
    let cnt_a = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let cnt_b = PrefixedUlid::generate("cnt").map_err(|e| e.to_string())?;
    let a6201 = by_code["62.01"];
    let a6202 = by_code["62.02"];
    let a76av = by_code["76.АВ"];
    let report = AccountPolicyValidator::compute_expanded_settlement_balances(&[
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: cnt_a,
            account_code: a6201.code.clone(),
            account_kind: a6201.account_kind,
            reporting_role: a6201.reporting_role,
            disallow_negative_balance: a6201.disallow_negative_balance,
            debit_total: Money::new(500_000, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
        },
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: cnt_b.clone(),
            account_code: a6202.code.clone(),
            account_kind: a6202.account_kind,
            reporting_role: a6202.reporting_role,
            disallow_negative_balance: a6202.disallow_negative_balance,
            debit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(122_000, rub).map_err(|e| e.to_string())?,
        },
        ContractAccountBalance {
            party_id: party,
            contract_id: cnt_b,
            account_code: a76av.code.clone(),
            account_kind: a76av.account_kind,
            reporting_role: a76av.reporting_role,
            disallow_negative_balance: a76av.disallow_negative_balance,
            debit_total: Money::new(22_000, rub).map_err(|e| e.to_string())?,
            credit_total: Money::new(0, rub).map_err(|e| e.to_string())?,
        },
    ])
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert_eq!(
        report.totals_by_currency[0].receivables_total.minor,
        500_000
    );
    assert_eq!(report.totals_by_currency[0].payables_total.minor, 100_000);

    // 3. Register owned ITEM + WAREHOUSE, then test BLAKE3 permutation-invariant interning & reverse lookup.
    let itm = PrefixedUlid::generate("itm").map_err(|e| e.to_string())?;
    let whs = PrefixedUlid::generate("whs").map_err(|e| e.to_string())?;
    temporal_and_ownership::seed_dim_targets(&init, &org, &itm, &whs).await?;
    let p_fwd = json!({"dimensions": [{"dimTypeCode": "ITEM", "targetUlid": itm}, {"dimTypeCode": "WAREHOUSE", "targetUlid": whs}]});
    let p_rev = json!({"dimensions": [{"dimTypeCode": "WAREHOUSE", "targetUlid": whs}, {"dimTypeCode": "ITEM", "targetUlid": itm}]});
    let (rcpt_dim, _) = send!(
        init.core,
        org,
        "coa.dimension_set.intern",
        "coa-sq-dim-fwd-0001",
        &p_fwd
    )?;
    send!(
        init.core,
        org,
        "coa.dimension_set.intern",
        "coa-sq-dim-rev-0001",
        &p_rev
    )?;
    let dim_ids = read!(
        init.core,
        "coa.dimension_set.by_target",
        &json!({"dimTypeCode": "ITEM", "targetUlid": itm})
    )?;
    let dim_arr = dim_ids.as_array().ok_or("expected array")?;
    assert_eq!(
        dim_arr.len(),
        1,
        "swapped key order must deduplicate to 1 row"
    );
    let dim_id = dim_arr[0].as_str().ok_or("expected string id")?.to_owned();

    // Negative cases: synthetic posting, missing subkonto, foreign org envelope.
    let a51 = by_code["51"];
    for syn in ["60", "62", "76", "90", "99"] {
        let err = send!(
            init.core,
            org,
            "coa.entry.validate",
            &format!("coa-sq-syn-{syn}-0001"),
            &json!({
                "bookCode": "RSBU",
                "occurredOn": "2026-06-01",
                "legs": [
                    {"accountVersionId": by_code[syn].id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}},
                    {"accountVersionId": a51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
                ]
            })
        )
        .err()
        .ok_or_else(|| format!("expected synthetic reject for {syn}"))?;
        assert!(
            err.contains("aifina.ledger.synthetic_account_posting"),
            "{err}"
        );
    }
    let miss_sub = send!(
        init.core,
        org,
        "coa.entry.validate",
        "coa-sq-missing-sub-0001",
        &json!({
            "bookCode": "RSBU",
            "occurredOn": "2026-06-01",
            "legs": [
                {"accountVersionId": a6201.id, "side": "debit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}},
                {"accountVersionId": a51.id, "side": "credit", "amount": {"currency":"RUB","minor":"1000"}, "baseAmount": {"currency":"RUB","minor":"1000"}}
            ]
        })
    )
    .err()
    .ok_or("expected missing subkonto")?;
    assert!(
        miss_sub.contains("ERR_MISSING_REQUIRED_SUBKONTO"),
        "{miss_sub}"
    );

    // Wrong tenant org rejected fail-closed.
    assert!(
        dispatch_command(
            &init.core,
            envelope(
                &OrgId::generate(),
                "coa.dimension_set.intern",
                "coa-sq-other-org-01",
                &p_fwd
            )?
        )
        .await
        .is_err()
    );

    temporal_and_ownership::exercise(&init, &org, &itm, &whs, a51).await?;

    let pre_dim_jcs = canonicalize_jcs_string(&read!(
        init.core,
        "coa.dimension_set.get",
        &json!({"dimensionSetId": dim_id})
    )?)
    .map_err(|e| e.to_string())?;

    // 4. Graceful shutdown -> reopen encrypted SQLite with same master password & seal!
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);

    let reopened = open_local_core(
        dir_s,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(password.into(), false),
        seal_s,
    )
    .await
    .map_err(|e| e.to_string())?;

    // Replay same idempotency keys after reopen!
    let (rep_boot_id, rep_boot_flag) = send!(
        reopened,
        org,
        "coa.profile.bootstrap",
        "coa-sq-boot-94n-0001",
        &boot_94n_body
    )?;
    assert!(rep_boot_flag);
    assert_eq!(rep_boot_id, rcpt_boot);

    let (rep_dim_id, rep_dim_flag) = send!(
        reopened,
        org,
        "coa.dimension_set.intern",
        "coa-sq-dim-fwd-0001",
        &p_fwd
    )?;
    assert!(rep_dim_flag);
    assert_eq!(rep_dim_id, rcpt_dim);

    // Mutated payload with same idempotency key fails!
    assert!(
        send!(
            reopened,
            org,
            "coa.dimension_set.intern",
            "coa-sq-dim-fwd-0001",
            &json!({"dimensions": []})
        )
        .is_err()
    );

    let post_dim_jcs = canonicalize_jcs_string(&read!(
        reopened,
        "coa.dimension_set.get",
        &json!({"dimensionSetId": dim_id})
    )?)
    .map_err(|e| e.to_string())?;
    assert_eq!(pre_dim_jcs, post_dim_jcs);

    let prof = read!(
        reopened,
        "coa.profile.current",
        &json!({"profileId": "rsbu_94n_baseline"})
    )?;
    assert_eq!(prof["bookScope"], "RSBU");

    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;

    // 5. Run pre-P3.2 SQLite upgrade migration + conflict rollback + direct SQLite STRICT guard checks!
    upgrade_and_guards::exercise().await?;
    Ok(())
}
