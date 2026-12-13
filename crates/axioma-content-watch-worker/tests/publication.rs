//! Detached release approvals and TUF role credentials are independent authorities.
use aifina_tax::application::trust::{BundleMetadata, TrustState};
use ed25519_dalek::Signer;
use serde_json::{Value, json};
#[path = "../../aifina-testkit/src/tax_bundle/signing.rs"]
pub mod signing;
use signing::*;

type Res<T> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_767_225_600_000;
const INVALID: (u16, &str, &str) = (422, "aifina.tax.tuf_invalid", "role signature threshold");
const ROLLBACK: (u16, &str, &str) = (
    409,
    "aifina.tax.tuf_rollback_detected",
    "metadata version or digest regressed",
);

fn anchors() -> Res<(String, Value)> {
    let mut keys = json!({});
    for (id, n) in [("a", 11), ("b", 12), ("c", 13)] {
        keys[id] = json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":public(n)}});
    }
    let one = json!({"threshold":1,"keyids":["a"]});
    let (old, next) = roots(&canonical(&json!({"signed":{
        "_type":"root","version":1,"expires":"2026-03-01T00:00:00Z","keys":keys,
        "roles":{"root":{"threshold":2,"keyids":["a","b","c"]},"timestamp":one,"snapshot":one}
    }}))?)?;
    let mut replacement = signed(&json!(next))?;
    // Retire a only for targets. Its timestamp and snapshot signatures remain valid.
    replacement["roles"]["targets"] = json!({"threshold":2,"keyids":["b","c","d"]});
    Ok((old, replacement))
}

fn sign(body: Value, ids: &[(&str, u8)]) -> Res<String> {
    let keys: Vec<_> = ids.iter().map(|(id, n)| (*id, key(*n))).collect();
    Ok(envelope(
        body,
        &keys.iter().map(|(id, k)| (*id, k)).collect::<Vec<_>>(),
    )?)
}

fn roles(version: u32, signers: &[(&str, u8)]) -> Res<BundleMetadata> {
    let digest = sha(b"archive");
    let expires = "2026-01-02T00:00:00Z";
    let targets = sign(
        json!({"_type":"targets","version":version,"expires":expires,
        "targets":{"general.atcp":{"length":7,"hashes":{"sha256":digest}}}}),
        signers,
    )?;
    let parent = |kind, name: &str, child: &str| {
        sign(
            json!({"_type":kind,"version":version,"expires":expires,
            "meta":{name:link(child,version)}}),
            &[("a", 11)],
        )
    };
    let snapshot = parent("snapshot", "targets.json", &targets)?;
    let timestamp = parent("timestamp", "snapshot.json", &snapshot)?;
    let export = sign(
        json!({"exportedAtUtc":"2026-01-01T00:00:00Z","targetSha256":digest}),
        signers,
    )?;
    Ok(BundleMetadata {
        roots: vec![],
        targets,
        snapshot,
        timestamp,
        export,
        delegated: None,
    })
}

#[test]
fn consecutive_roots_require_both_quorums_and_remove_old_targets_authority() -> Res<()> {
    let (old, mut next) = anchors()?;
    let anchor = TrustState::from_anchor(&old)?;
    let verify = |state: &TrustState, b: &BundleMetadata, now, manifest_key| {
        state.verify(
            b,
            now,
            0,
            "general.atcp",
            b"archive",
            b"manifest",
            &key(manifest_key).sign(b"manifest").to_bytes(),
        )
    };
    let first = verify(&anchor, &roles(2, &[("a", 11)])?, NOW, 11)?;
    let deny = |state: &TrustState, b: &BundleMetadata, now, k, expected| {
        let error = verify(state, b, now, k).expect_err("publication must be refused");
        assert_eq!(
            (error.status, error.code.as_str(), error.detail.as_str()),
            expected
        );
    };
    let eligible = [("b", 12), ("c", 13)];
    let mut transition = roles(3, &eligible)?;
    let both = [("a", 11), ("b", 12), ("d", 14), ("e", 15)];
    for signers in [
        &both[..2],
        &both[2..],
        &both[1..],
        &both[..3],
        &[("a", 11), ("a", 11), ("d", 14), ("e", 15)],
        &[("a", 11), ("b", 12), ("d", 14), ("d", 14)],
        &[("a", 21), ("b", 22), ("d", 14), ("e", 15)],
    ] {
        transition.roots = vec![sign(next.clone(), signers)?];
        deny(&first, &transition, NOW, 12, INVALID);
    }
    for version in [1, 3] {
        next["version"] = json!(version);
        transition.roots = vec![sign(next.clone(), &both)?];
        deny(&first, &transition, NOW, 12, ROLLBACK);
    }
    next["version"] = json!(2);
    transition.roots = vec![sign(next, &both)?];
    let active = verify(&first, &transition, NOW, 12)?;
    deny(&active, &transition, NOW, 12, ROLLBACK);
    let valid = roles(4, &eligible)?;
    for signers in [
        &[][..],
        &eligible[..1],
        &[("b", 12), ("b", 12)],
        &[("a", 11), ("b", 12)],
        &[("b", 21), ("c", 22)],
    ] {
        let mut bad = roles(4, signers)?;
        // Reach the targets signature check independently of export verification.
        bad.export.clone_from(&valid.export);
        deny(&active, &bad, NOW, 12, INVALID);
    }
    deny(
        &active,
        &valid,
        NOW,
        11,
        (422, "aifina.tax.tuf_invalid", "manifest signature"),
    );
    deny(&active, &roles(2, &eligible)?, NOW, 12, ROLLBACK);
    let expiry = NOW + 86_400_000;
    verify(&active, &valid, expiry - 1, 12)?;
    deny(
        &active,
        &valid,
        expiry,
        12,
        (
            422,
            "aifina.tax.tuf_invalid",
            "role type, version or lifetime",
        ),
    );
    Ok(())
}
