use super::*;
use aifina_core::{ActorId, money::MoneyError};
use std::num::NonZeroUsize;

fn evidence() -> Result<(VerifierInput<'static>, NormChange<'static>), MoneyError> {
    let date = BusinessDate::new(2026, 3, 1)?;
    let source = VerifierInput {
        host: "publication.pravo.gov.ru",
        published_on: date,
        text: "Ставка 5 процентов, за исключением льготной категории.",
    };
    let change = NormChange {
        rule_code: "municipal_rate",
        replacement: "5/100",
        verbatim_quote: source.text,
        effective_on: date,
        worsens_position: false,
        require_exclusion_pair_test: true,
        region: Some("RU-MOW"),
    };
    Ok((source, change))
}

fn pair() -> Option<ExclusionPair> {
    Some(ExclusionPair {
        included_profile: 0,
        excluded_profile: 1,
    })
}

#[test]
fn law_watch_cleanroom_quote_and_adversarial_gate() -> Result<(), Box<dyn std::error::Error>> {
    let (source, change) = evidence()?;
    let request = source
        .verifier_request()
        .map_err(|_| "official source blocked")?;
    let sent: serde_json::Value = serde_json::from_slice(&request)?;
    let keys: Vec<_> = sent
        .as_object()
        .ok_or("expected verifier request")?
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 3);
    assert!(
        ["host", "published_on", "text"]
            .iter()
            .all(|key| keys.contains(key))
    );
    assert_eq!(sent["text"], source.text);
    assert!(
        !request
            .windows(change.rule_code.len())
            .any(|w| w == change.rule_code.as_bytes())
    );
    let verify = |src: &VerifierInput<'_>,
                  extracted: &NormChange<'_>,
                  verifier,
                  reconstructed: &NormChange<'_>,
                  pair| {
        verify_change(src, "extractor", extracted, verifier, reconstructed, pair)
            .map(|c| c.digest())
    };
    assert!(verify(&source, &change, "verifier", &change, pair()).is_ok());
    for host in ["www.consultant.ru", "garant.ru", "pravo.gov.ru.example.org"] {
        let denied = VerifierInput { host, ..source };
        assert_eq!(denied.verifier_request(), Err(Hold::Source));
        assert_eq!(
            verify(&denied, &change, "verifier", &change, pair()),
            Err(Hold::Source)
        );
    }
    assert_eq!(
        verify(&source, &change, "extractor", &change, pair()),
        Err(Hold::Provider)
    );
    let wrong = NormChange {
        replacement: "6/100",
        ..change
    };
    assert_eq!(
        verify(&source, &change, "verifier", &wrong, pair()),
        Err(Hold::Disagreement)
    );
    let invented = NormChange {
        verbatim_quote: "Ставка 6 процентов",
        ..change
    };
    assert_eq!(
        verify(&source, &invented, "verifier", &invented, pair()),
        Err(Hold::Quote)
    );
    let retro = NormChange {
        effective_on: source.published_on.checked_add_days(-1)?,
        worsens_position: true,
        ..change
    };
    assert_eq!(
        verify(&source, &retro, "verifier", &retro, pair()),
        Err(Hold::RetroactiveBurden)
    );
    assert_eq!(
        verify(&source, &change, "verifier", &change, None),
        Err(Hold::ExclusionPair)
    );
    Ok(())
}

#[test]
fn law_watch_polygon_hitl_and_amendment_smoke() -> Result<(), Box<dyn std::error::Error>> {
    let (source, change) = evidence()?;
    let candidate = verify_change(&source, "extractor", &change, "verifier", &change, pair())
        .map_err(|_| "candidate rejected")?;
    let digest = candidate.digest();
    assert_eq!(
        digest,
        <[u8; 32]>::from(sha2::Sha256::digest(candidate.payload_jcs()))
    );
    let mut population: Vec<_> = (0..500)
        .map(|profile| ProfileResult {
            profile,
            region: if profile < 250 { "RU-MOW" } else { "RU-SPE" },
            candidate_digest: digest,
            applied: profile == 0,
            baseline: [1; 32],
            revised: [1; 32],
        })
        .collect();
    assert_eq!(
        candidate.shadow_run(&population[..499]).err(),
        Some(Hold::Polygon)
    );
    population[499].applied = true;
    assert_eq!(candidate.shadow_run(&population).err(), Some(Hold::Polygon));
    population[499].applied = false;
    population[1].applied = true;
    assert_eq!(
        candidate.shadow_run(&population).err(),
        Some(Hold::ExclusionPair)
    );
    population[1].applied = false;
    let ordinary = candidate.shadow_run(&population).map_err(|_| "polygon A")?;
    population[0].revised = [2; 32];
    let material = candidate.shadow_run(&population).map_err(|_| "polygon B")?;
    population[2].applied = true;
    population[2].revised = [2; 32];
    let broad = candidate.shadow_run(&population).map_err(|_| "polygon C")?;

    let actor = |n| ActorId::from_parts(1, 0, n);
    let two = NonZeroUsize::new(2).ok_or("threshold")?;
    let policy = ReviewPolicy {
        material_change_limit: 1,
        queue_a: ReviewRule::Quorum(NonZeroUsize::MIN),
        queue_b: ReviewRule::Quorum(two),
        queue_c: ReviewRule::Reject,
        reviewers: [actor(1), actor(2)].into(),
    };
    let vote = |n, queue, approve| ReviewVote {
        actor: actor(n),
        candidate_digest: digest,
        queue,
        approve,
    };
    let closed = ReleaseBreaker::new(two);
    let mut tripped = closed;
    tripped.record_decision(false);
    tripped.record_decision(false);
    tripped.record_decision(true);
    let (a, b, c) = (ReviewQueue::A, ReviewQueue::B, ReviewQueue::C);
    assert_eq!(
        (
            ordinary.queue(&policy),
            material.queue(&policy),
            broad.queue(&policy)
        ),
        (a, b, c)
    );
    assert!(
        ordinary
            .review(&policy, &[vote(1, a, true)], closed)
            .is_ok()
    );
    assert_eq!(
        material
            .review(&policy, &[vote(1, b, true), vote(1, b, true)], closed)
            .err(),
        Some(Hold::Review)
    );
    assert_eq!(
        material
            .review(&policy, &[vote(1, b, true), vote(2, b, false)], closed)
            .err(),
        Some(Hold::Review)
    );
    let approvals = [vote(1, b, true), vote(2, b, true)];
    assert_eq!(
        material.review(&policy, &approvals, tripped).err(),
        Some(Hold::Breaker)
    );
    assert_eq!(
        broad
            .review(&policy, &[vote(1, c, true), vote(2, c, true)], closed)
            .err(),
        Some(Hold::Review)
    );
    let release = material
        .review(&policy, &approvals, closed)
        .map_err(|_| "quorum rejected")?;
    let keys = [[1; 32], [2; 32]];
    let role = TargetsRole {
        key_ids: keys.into(),
        threshold: two,
        previous_version: 4,
    };
    let metadata = TargetsEvidence {
        candidate_digest: digest,
        version: 5,
        expires_at_ms: 100,
        verified_keys: &keys,
    };
    assert_eq!(
        release.authorize_release(&role, &metadata, 99, closed),
        Ok(())
    );
    assert_eq!(
        release.authorize_release(&role, &metadata, 100, closed),
        Err(Hold::Ceremony)
    );
    assert_eq!(
        release.authorize_release(&role, &metadata, 99, tripped),
        Err(Hold::Breaker)
    );
    let duplicate = TargetsEvidence {
        verified_keys: &[keys[0], keys[0]],
        ..metadata
    };
    assert_eq!(
        release.authorize_release(&role, &duplicate, 99, closed),
        Err(Hold::Ceremony)
    );
    Ok(())
}
