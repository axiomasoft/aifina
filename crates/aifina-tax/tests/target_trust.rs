//! Exercise the real metadata verifier with a fixed clock, including equality boundaries.
use aifina_tax::application::trust::{BundleMetadata, TrustState};
use ed25519_dalek::Signer;
use serde_json::{Value, json};
#[path = "../../aifina-testkit/src/tax_bundle/signing.rs"]
pub mod signing;
use signing::*;

type Res<T> = Result<T, Box<dyn std::error::Error>>;
const AT: i64 = 1_767_225_600_000;
const EXPIRES: &str = "2026-01-02T00:00:00Z";
const INVALID: (u16, &str) = (422, "aifina.tax.tuf_invalid");
const ROLLBACK: (u16, &str) = (409, "aifina.tax.tuf_rollback_detected");

fn chain(rev: u32, rotated: bool, custom: Value) -> Res<BundleMetadata> {
    let (a, b) = (key(11), key(12));
    let signers = [("a", &a), ("b", &b)];
    let targets = &signers[..if rotated { 2 } else { 1 }];
    let digest = sha(b"archive");
    let export = envelope(
        json!({"exportedAtUtc":"2026-01-01T00:00:00Z","targetSha256":digest}),
        targets,
    )?;
    let targets = envelope(
        json!({"_type":"targets","version":rev,"expires":EXPIRES,
        "targets":{"pack":{"length":7,"hashes":{"sha256":digest},"custom":custom}}}),
        targets,
    )?;
    let meta = |role, name: &str, raw: &str| {
        envelope(
            json!({"_type":role,"version":rev,"expires":EXPIRES,"meta":{name:link(raw,rev)}}),
            &signers[..1],
        )
    };
    let snapshot = meta("snapshot", "targets.json", &targets)?;
    let timestamp = meta("timestamp", "snapshot.json", &snapshot)?;
    Ok(BundleMetadata {
        roots: vec![],
        export,
        targets,
        timestamp,
        snapshot,
        delegated: None,
    })
}

#[test]
fn targets_require_both_root_quorums_and_a_monotone_clock() -> Res<()> {
    let mut keys = json!({});
    for (name, n) in [("a", 11), ("b", 12), ("c", 13)] {
        keys[name] = json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":public(n)}});
    }
    let one = json!({"threshold":1,"keyids":["a"]});
    let (old, new) = roots(
        &json!({"signed":{"_type":"root","version":1,"expires":"2026-02-01T00:00:00Z","keys":keys,
        "roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":one,"snapshot":one}}})
        .to_string(),
    )?;
    let anchor = TrustState::from_anchor(&old)?;
    let verify = |state: &TrustState, b: &BundleMetadata, now| {
        state.verify(
            b,
            now,
            0,
            "pack",
            b"archive",
            b"manifest",
            &key(11).sign(b"manifest").to_bytes(),
        )
    };
    let first = verify(&anchor, &chain(2, false, json!({}))?, AT)?;
    let mut transition = chain(3, true, json!({}))?;
    let mut root: Value = serde_json::from_str(&new)?;
    for remove in [0, 3] {
        let mut partial = root.clone();
        partial["signatures"]
            .as_array_mut()
            .ok_or("sigs")?
            .remove(remove);
        transition.roots = vec![canonical(&partial)?];
        let e = verify(&first, &transition, AT).expect_err("old or new quorum missing");
        assert_eq!((e.status, e.code.as_str()), INVALID);
    }
    root["signed"]["version"] = json!(3);
    transition.roots = vec![canonical(&root)?];
    let e = verify(&first, &transition, AT).expect_err("skipped root");
    assert_eq!((e.status, e.code.as_str()), ROLLBACK);
    transition.roots = vec![new];
    let active = verify(&first, &transition, AT)?;
    let mut bad = chain(4, true, json!({}))?;
    let mut signed: Value = serde_json::from_str(&bad.targets)?;
    signed["signatures"][1]["sig"] = json!("00".repeat(64));
    bad.targets = canonical(&signed)?;
    for (metadata, now, expected) in [
        (chain(4, false, json!({}))?, AT, INVALID),
        (bad, AT, INVALID),
        (chain(2, true, json!({}))?, AT, ROLLBACK),
        (chain(3, true, json!({"change":1}))?, AT, ROLLBACK),
        (chain(4, true, json!({}))?, AT + 86_400_000, INVALID),
        (
            chain(4, true, json!({}))?,
            AT - 1,
            (403, "aifina.license.clock_rollback_detected"),
        ),
        (
            chain(
                4,
                true,
                json!({"revocationAdvisory":{"revokedPackSha256":sha(b"archive")}}),
            )?,
            AT,
            INVALID,
        ),
        (
            chain(
                4,
                true,
                json!({"revocationAdvisory":{"revokedPackSha256":"AA".repeat(32)}}),
            )?,
            AT,
            INVALID,
        ),
    ] {
        let e = verify(&active, &metadata, now).expect_err("refused target");
        assert_eq!((e.status, e.code.as_str()), expected, "{e:?}");
    }
    Ok(())
}
