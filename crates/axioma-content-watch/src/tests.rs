//! Unit tests for `axioma-content-watch`.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use aifina_core::{ActorId, BusinessDate};

use crate::{
    ExclusionPair, Hold, NormChange, ProfileResult, ReleaseBreaker, ReviewPolicy, ReviewQueue,
    ReviewRule, ReviewVote, TargetsEvidence, TargetsRole, VerifierInput, verify_change,
};

fn allowlist() -> Vec<String> {
    vec!["official.example.org".to_owned()]
}

#[test]
fn clean_room_and_dual_reader_disagreement_hold() -> Result<(), Box<dyn std::error::Error>> {
    let pub_date = BusinessDate::new(2026, 1, 10)?;
    let eff_date = BusinessDate::new(2026, 2, 1)?;

    let bad_source = VerifierInput {
        host: "mirror.example.org",
        published_on: pub_date,
        text: "Standard rate 20/100.",
    };
    assert_eq!(bad_source.clean_room(&allowlist()), Err(Hold::Source));

    let source = VerifierInput {
        host: "official.example.org",
        published_on: pub_date,
        text: "Standard rate 20/100.",
    };
    let extracted = NormChange {
        rule_code: "STD_RATE",
        replacement: "20/100",
        verbatim_quote: "Standard rate 20/100.",
        effective_on: eff_date,
        worsens_position: false,
        require_exclusion_pair_test: false,
        region: None,
    };
    let disagreed = NormChange {
        replacement: "18/100",
        ..extracted
    };
    assert_eq!(
        verify_change(
            &source,
            &allowlist(),
            &[],
            "provider-a",
            &extracted,
            "provider-b",
            &disagreed,
            None
        )
        .unwrap_err(),
        Hold::Disagreement
    );
    assert_eq!(
        verify_change(
            &source,
            &allowlist(),
            &[],
            "provider-a",
            &extracted,
            "provider-a",
            &extracted,
            None
        )
        .unwrap_err(),
        Hold::Provider
    );
    Ok(())
}

#[test]
fn polygon_review_and_tuf_release_breaker() -> Result<(), Box<dyn std::error::Error>> {
    let pub_date = BusinessDate::new(2026, 1, 10)?;
    let eff_date = BusinessDate::new(2026, 2, 1)?;
    let source = VerifierInput {
        host: "official.example.org",
        published_on: pub_date,
        text: "Standard rate 20/100 except exports.",
    };
    let change = NormChange {
        rule_code: "STD_RATE",
        replacement: "20/100",
        verbatim_quote: "Standard rate 20/100",
        effective_on: eff_date,
        worsens_position: false,
        require_exclusion_pair_test: false,
        region: None,
    };
    let candidate = verify_change(
        &source,
        &allowlist(),
        &["except".to_owned()],
        "provider-a",
        &change,
        "provider-b",
        &change,
        Some(ExclusionPair {
            included_profile: 0,
            excluded_profile: 1,
        }),
    )
    .map_err(|e| format!("hold: {e:?}"))?;

    let results: Vec<_> = (0..500)
        .map(|i| ProfileResult {
            profile: i,
            region: "BASE",
            candidate_digest: candidate.digest(),
            applied: i != 1,
            baseline: [0; 32],
            revised: if i == 0 { [1; 32] } else { [0; 32] },
        })
        .collect();
    let shadow = candidate
        .shadow_run(&results)
        .map_err(|e| format!("shadow hold: {e:?}"))?;

    let reviewer = ActorId::parse("usr_01J00000000000000000000001")?;
    let policy = ReviewPolicy {
        material_change_limit: 5,
        queue_a: ReviewRule::Quorum(NonZeroUsize::MIN),
        queue_b: ReviewRule::Quorum(NonZeroUsize::MIN),
        queue_c: ReviewRule::Reject,
        reviewers: BTreeSet::from([reviewer.clone()]),
    };
    assert_eq!(shadow.queue(&policy), ReviewQueue::B);

    let mut breaker = ReleaseBreaker::new(NonZeroUsize::MIN);
    let votes = [ReviewVote {
        actor: reviewer,
        candidate_digest: candidate.digest(),
        queue: ReviewQueue::B,
        approve: true,
    }];
    let approved = shadow
        .review(&policy, &votes, breaker)
        .map_err(|e| format!("review hold: {e:?}"))?;

    let key = [7_u8; 32];
    let role = TargetsRole {
        key_ids: BTreeSet::from([key]),
        threshold: NonZeroUsize::MIN,
        previous_version: 1,
        allowlisted_hosts: BTreeSet::from(["official.example.org".to_owned()]),
    };
    let evidence = TargetsEvidence {
        candidate_digest: candidate.digest(),
        version: 2,
        expires_at_ms: 2_000,
        verified_keys: &[key],
        source_host: "official.example.org",
    };
    assert!(
        approved
            .authorize_release(&role, &evidence, 1_000, breaker)
            .is_ok()
    );

    breaker.record_decision(false);
    assert_eq!(
        approved.authorize_release(&role, &evidence, 1_000, breaker),
        Err(Hold::Breaker)
    );
    Ok(())
}
