//! Independent-reader canonical request and single-field hold tests.

use erp_sdk_content_watch::{Hold, NormChange, VerifierInput, verify_change};
use aifina_core::{BusinessDate, canonicalize_jcs_bytes};
use serde::Deserialize;

use super::{HOST_OFFICIAL, TestResult, base_change, base_source, pair, verify_default};

fn reader_primary(req: &[u8]) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    #[derive(Deserialize)]
    struct Req {
        host: String,
        published_on: BusinessDate,
        text: String,
    }
    let p: Req = serde_json::from_slice(req)?;
    assert_eq!(p.host, HOST_OFFICIAL);
    let quote = p.text.split(" Except").next().ok_or("missing quote")?;
    let rate = quote.split_whitespace().nth(2).ok_or("missing rate")?;
    Ok(serde_json::to_value(NormChange {
        replacement: rate,
        verbatim_quote: quote,
        ..base_change(p.published_on)
    })?)
}

fn reader_secondary(
    req: &[u8],
    rate_override: Option<&str>,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let raw: serde_json::Value = serde_json::from_slice(req)?;
    assert_eq!(raw["host"], HOST_OFFICIAL);
    let published_on = BusinessDate::deserialize(&raw["published_on"])?;
    let text = raw["text"].as_str().ok_or("missing text")?;
    let end = text.find(" applies").ok_or("missing applies")? + " applies".len();
    let quote = &text[..end];
    let rate = rate_override.unwrap_or_else(|| {
        quote
            .strip_prefix("Regional rate ")
            .and_then(|s| s.strip_suffix(" applies"))
            .unwrap_or("")
    });
    Ok(serde_json::to_value(NormChange {
        replacement: rate,
        verbatim_quote: quote,
        ..base_change(published_on)
    })?)
}

#[test]
fn verifier_request_and_single_field_holds() -> TestResult {
    let (pub_date, day_before) = (
        BusinessDate::new(2026, 3, 10)?,
        BusinessDate::new(2026, 3, 9)?,
    );
    let source = base_source(pub_date);
    let (allow, markers) = ([HOST_OFFICIAL.to_owned()], ["except".to_owned()]);
    let edit = base_change(pub_date);
    let verify = |m: &[String], p1, e1: &NormChange<'_>, p2, e2: &NormChange<'_>, ex| {
        verify_change(&source, &allow, m, p1, e1, p2, e2, ex).map(|_| ())
    };

    let req = source
        .verifier_request(&allow)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(source.verifier_request(&allow), Ok(req.clone()));
    let expected_jcs = canonicalize_jcs_bytes(&serde_json::json!({
        "host": source.host,
        "published_on": source.published_on,
        "text": source.text,
    }))?;
    assert_eq!(req, expected_jcs);

    let (val_a, val_b) = (reader_primary(&req)?, reader_secondary(&req, None)?);
    let (edit_a, edit_b) = (
        NormChange::deserialize(&val_a)?,
        NormChange::deserialize(&val_b)?,
    );
    assert!(verify(&markers, "prov-a", &edit_a, "prov-b", &edit_b, pair(0, 1)).is_ok());

    let bad_host = VerifierInput {
        host: "mirror.example.org",
        ..source
    };
    assert_eq!(bad_host.verifier_request(&allow), Err(Hold::Source));
    assert_eq!(
        VerifierInput {
            text: " \t\n",
            ..source
        }
        .verifier_request(&allow),
        Err(Hold::Source)
    );
    assert_eq!(
        verify_default(&bad_host, &edit_a).unwrap_err(),
        Hold::Source
    );
    for (p1, p2) in [
        ("prov-a", "prov-a"),
        ("Prov-a", "prov-b"),
        ("prov_a", "prov-b"),
        ("", "prov-b"),
    ] {
        assert_eq!(
            verify(&markers, p1, &edit_a, p2, &edit_b, pair(0, 1)).unwrap_err(),
            Hold::Provider
        );
    }

    let alt_val = reader_secondary(&req, Some("6/100"))?;
    let alt_b = NormChange::deserialize(&alt_val)?;
    assert_eq!(
        verify(&markers, "prov-a", &edit_a, "prov-b", &alt_b, pair(0, 1)).unwrap_err(),
        Hold::Disagreement
    );

    for (mutated, expected) in [
        (
            NormChange {
                region: Some("  "),
                ..edit
            },
            Hold::Disagreement,
        ),
        (
            NormChange {
                verbatim_quote: "Regional rate 5/100 applied",
                ..edit
            },
            Hold::Quote,
        ),
        (
            NormChange {
                effective_on: day_before,
                worsens_position: true,
                ..edit
            },
            Hold::RetroactiveBurden,
        ),
    ] {
        assert_eq!(verify_default(&source, &mutated).unwrap_err(), expected);
    }
    assert!(
        verify_default(
            &source,
            &NormChange {
                effective_on: pub_date,
                worsens_position: true,
                ..edit
            }
        )
        .is_ok()
    );
    assert!(
        verify_default(
            &source,
            &NormChange {
                effective_on: day_before,
                worsens_position: false,
                ..edit
            }
        )
        .is_ok()
    );

    let ex_err =
        |m: &[String], e: &NormChange<'_>, ex| verify(m, "prov-a", e, "prov-b", e, ex).unwrap_err();
    assert_eq!(ex_err(&markers, &edit, None), Hold::ExclusionPair);
    assert_eq!(
        ex_err(
            &[],
            &NormChange {
                require_exclusion_pair_test: true,
                ..edit
            },
            None
        ),
        Hold::ExclusionPair
    );
    for bad in [pair(0, 0), pair(500, 1), pair(0, 500)] {
        assert_eq!(ex_err(&markers, &edit, bad), Hold::ExclusionPair);
    }
    Ok(())
}
