//! Exercise the real component and read the private store limiter after resource drop.
use super::TaxPackHost;
use aifina_testkit::vat_scenario::fixtures::resolve_ru_wasm_bytes;
use aifina_wasm_host::validate_wasm_policy;
use sha2::{Digest, Sha256};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const ORG: &str = "org_01J00000000000000000000001";

fn guest() -> TestResult<TaxPackHost> {
    let wasm = resolve_ru_wasm_bytes()?;
    validate_wasm_policy(&wasm, 16 << 20, true)?;
    Ok(TaxPackHost::from_verified_source(
        &wasm,
        &hex::encode(Sha256::digest(&wasm)),
        ORG,
        1000,
    )?)
}

fn invoices(start: usize, end: usize) -> String {
    let rows = (start..end)
        .map(|i| {
            format!(r#"{{"invoiceDate":"2026-03-31","invoiceNumber":"A{i}","sectionCode":"NO_NDS.81","vat":{{"currency":"RUB","minor":"150"}}}}"#)
        })
        .collect::<Vec<_>>();
    format!("[{}]", rows.join(","))
}

#[test]
fn statutory_stream_boundaries() -> TestResult {
    // SHA-256 of independently specified CP1251 XML with consecutive A0 .. A(n-1) invoices.
    const EXPECT: [(usize, usize, &str); 4] = [
        (
            1999,
            117027,
            "04d8237f00b148defb9ff3c8ff0b56fd2a9b9e55adda36728bc4d8fe28735722",
        ),
        (
            2000,
            117086,
            "d1cd9eaacaede3b3efa188fbd9d93f2699fe3893bcd6b46bdb1351bf8ba33943",
        ),
        (
            2001,
            117145,
            "b3f2f27a0b4ddcb7577b96c61f19b12ef28f9bdbaef2e702738408a83621e099",
        ),
        (
            100_000,
            5989086,
            "de05364afb762404d1cd9efc28789a7e3690a09d7074d2e48f3f8d3a87921f8a",
        ),
    ];
    for (count, len, sha) in EXPECT {
        for size in [100, 1000, 2000] {
            let mut host = guest()?;
            let chunks = (0..count)
                .step_by(size)
                .map(|i| invoices(i, count.min(i + size)))
                .collect::<Vec<_>>();
            let mut digest = Sha256::new();
            let mut bytes = 0;
            let mut calls = 0;
            host.stream_return(
                "1151001",
                "5.12",
                "2026-Q1",
                "{}",
                &[],
                chunks.iter().map(|s| ("NO_NDS.81", s.as_str())),
                |part| {
                    digest.update(part);
                    bytes += part.len();
                    calls += 1;
                    Ok(())
                },
            )?;
            let peak = host.store.data().limiter.peak_memory_bytes;
            eprintln!("rows={count} chunk={size} peak={peak} bytes={bytes}");
            assert!((1..=11_534_336).contains(&peak));
            assert_eq!(calls, count.div_ceil(size) + 1);
            assert_eq!(bytes, len);
            assert_eq!(hex::encode(digest.finalize()), sha);
        }
        let mut host = guest()?;
        let input = format!(r#"{{"input":{{"rows":{}}}}}"#, invoices(0, count));
        let out = host.compile_filing("1151001", "5.12", "2026-Q1", &[], &input)?;
        assert_eq!(hex::encode(Sha256::digest(out)), sha);
        assert!(host.store.data().limiter.peak_memory_bytes <= 11_534_336);
    }
    Ok(())
}

#[test]
fn statutory_stream_refuses_bad_batches() -> TestResult {
    let mut host = guest()?;
    for count in [2001, 5000] {
        let raw = invoices(0, count);
        let mut bytes = 0;
        let err = host
            .stream_return(
                "1151001",
                "5.12",
                "2026-Q1",
                "{}",
                &[],
                [("NO_NDS.81", raw.as_str())],
                |b| {
                    bytes += b.len();
                    Ok(())
                },
            )
            .expect_err("oversized chunk");
        assert_eq!(err.to_string(), "chunk exceeds 2000 rows");
        assert_eq!(bytes, 0);
    }
    let malformed = r#"{"input":{"baseSnapshotId":"tax_01J0000000000000000000000I","sectionFlags":{"NO_NDS.81":1}}}"#;
    let err = host
        .compile_filing("1151001", "5.12", "2026-Q1", &[], malformed)
        .expect_err("invalid typed snapshot ID");
    assert_eq!(err.code, "aifina.tax.component_failed");
    assert_eq!(
        err.detail,
        "invalid Crockford Base32 ULID suffix in `tax_01J0000000000000000000000I`"
    );
    let header =
        r#"{"baseSnapshotId":"tax_01J00000000000000000000001","sectionFlags":{"NO_NDS.91":1}}"#;
    let purchase = invoices(0, 1);
    let sale = purchase.replace("NO_NDS.81", "NO_NDS.91");
    let mut digest = Sha256::new();
    host.stream_return(
        "1151001",
        "5.12",
        "2026-Q1",
        header,
        &[],
        [("NO_NDS.81", purchase.as_str())],
        |part| {
            digest.update(part);
            Ok(())
        },
    )?;
    assert_eq!(
        hex::encode(digest.finalize()),
        "ac21e340b03a3465b16db4c29d8043deecf48ad545b5a15ef3861987b9558d5a"
    );
    let err = host
        .stream_return(
            "1151001",
            "5.12",
            "2026-Q1",
            "{}",
            &[],
            [
                ("NO_NDS.91", sale.as_str()),
                ("NO_NDS.81", purchase.as_str()),
            ],
            |_| Ok(()),
        )
        .expect_err("reversed books");
    assert_eq!(err.to_string(), "VAT books must be in section order");
    let err = host
        .stream_return(
            "1151001",
            "5.12",
            "2026-Q1",
            header,
            &[],
            [("NO_NDS.91", sale.as_str())],
            |_| Ok(()),
        )
        .expect_err("carried book has rows");
    assert_eq!(
        err.to_string(),
        "unchanged book cannot carry replacement invoices"
    );
    let mut invalid = invoices(0, 2000);
    invalid.insert(1, ' ');
    let err = host
        .stream_return(
            "1151001",
            "5.12",
            "2026-Q1",
            "{}",
            &[],
            [("NO_NDS.81", invalid.as_str())],
            |_| Ok(()),
        )
        .expect_err("subdivision must not hide noncanonical input");
    assert_eq!(err.to_string(), "declaration input must be canonical JCS");
    for (minor, detail) in [
        ("-0", "noncanonical integer `-0`"),
        ("01", "noncanonical integer `01`"),
        (
            "1000000000000000",
            "monetary integer `1000000000000000` exceeds GL bounds",
        ),
        ("9223372036854775808", "i64 overflow `9223372036854775808`"),
    ] {
        for count in [1, 2001] {
            let mut rows = invoices(0, count);
            let start = rows.rfind("150").ok_or("missing minor")?;
            rows.replace_range(start..start + 3, minor);
            let input = format!(r#"{{"input":{{"rows":{rows}}}}}"#);
            let err = host
                .compile_filing("1151001", "5.12", "2026-Q1", &[], &input)
                .expect_err("invalid minor");
            assert_eq!(err.code, "aifina.tax.component_failed");
            assert_eq!(err.status, 422);
            assert_eq!(err.detail, detail);
        }
    }
    Ok(())
}
