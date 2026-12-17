//! Cross-repository assertions. Use already prepared, isolated package checkouts.
//! No package gate or registry text is executed.
use super::{Check, cargo, passed, root, run};
use std::{fs, path::Path, process::Command};

pub(super) fn verify(packages: &Path, scratch: &Path) -> Check {
    let portal = packages.join("portal-kit");
    let report = scratch.join("portal.xml");
    run(Command::new("php")
        .current_dir(&portal)
        .args([
            "vendor/bin/phpunit",
            "--do-not-cache-result",
            "--fail-on-skipped",
            "--fail-on-incomplete",
            "--fail-on-empty-test-suite",
            "--log-junit",
        ])
        .arg(&report))?;
    let xml = fs::read_to_string(report)?;
    for case in [
        "testActivationLostResponseAfterServerRestart",
        "testEndToEndJ3CheckoutCanonicalJsonWebhookSagaAndRename",
        "testHttpOidcStepUpVerifiedContextAndPkceExchange",
        "testModeratorReasonAndSoDProblem",
        "testSignedCatalogAndRecheckBeforeGrant",
    ] {
        assert!(
            xml.lines()
                .any(|l| l.contains("<testcase ") && l.contains(&format!("name=\"{case}\""))),
            "missing {case}"
        );
    }
    let tariff = packages.join("tariffler");
    run(Command::new("php").current_dir(&tariff).args([
        "vendor/bin/phpunit",
        "--do-not-cache-result",
        "--fail-on-skipped",
        "--fail-on-incomplete",
        "--fail-on-empty-test-suite",
        "tests/Unit/AxlicGoldenTest.php",
    ]))?;
    for name in ["shared.axlic", "enterprise.axlic", "keys.json"] {
        if fs::read(tariff.join("tests/Fixtures/Axlic").join(name))?
            != fs::read(root().join("crates/aifina-licensing/src/golden").join(name))?
        {
            return Err(format!("issuer fixture drift: {name}").into());
        }
    }
    let paritone = packages.join("paritone");
    let conformance = |args: &[&str]| {
        run(cargo()
            .current_dir(&paritone)
            .env("PARITONE_ROOT", &paritone)
            .args([
                "run",
                "--locked",
                "--manifest-path",
                "conformance/Cargo.toml",
                "--",
                "run",
            ])
            .args(args))
    };
    let vectors = conformance(&["--offline"])?;
    assert!(
        vectors
            .lines()
            .any(|l| l == "175 cases: PHP === Golden === Rust"),
        "{vectors}"
    );
    let hosts = "tariffler,billium-rust,portal-kit/packages/core,pubhub";
    let schema = conformance(&["--pg19", "--packages", hosts])?;
    for package in hosts.split(',') {
        assert!(
            schema.lines().any(|l| l
                .starts_with(&format!("paritone-conformance --pg19: {package} ("))
                && l.contains("pg19=19")
                && l.contains("Rust === PHP fingerprint ")
                && l.ends_with(") OK")),
            "{schema}"
        );
    }
    passed(
        cargo().current_dir(packages.join("billium-rust")).args([
            "test",
            "--locked",
            "-p",
            "billium-api",
            "--test",
            "quote_snapshot_lifecycle",
            "--",
            "--format",
            "pretty",
        ]),
        &["draft_accept_book_lifecycle_enforces_digest_i128_and_rls"],
    )
}
