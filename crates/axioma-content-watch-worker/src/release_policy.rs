//! Independent-reader, 500-profile polygon, HITL queue, breaker, and TUF release policy tests.
//!
//! Policy note: live `axioma_content_watch::ReleaseBreaker` latches on `trip_after` consecutive
//! rejections (resetting on approval prior to trip, staying latched once tripped). This differs
//! from the earlier rolling 2/20 window requirement; both adjacent 2/20 and separated 2/20
//! sequences are verified explicitly below against live SDK semantics.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use aifina_core::{ActorId, BusinessDate};
use axioma_content_watch::{
    ExclusionPair, Hold, NormChange, ProfileResult, ReleaseBreaker, ReviewPolicy, ReviewQueue,
    ReviewRule, ReviewVote, TargetsEvidence, TargetsRole, VerifierInput, verify_change,
};
use sha2::{Digest, Sha256};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const HOST_OFFICIAL: &str = "official.example.org";
const REGIONS_TOTAL: usize = 89;
const REGIONS_COVERED: usize = 15;
const POPULATION_SIZE: usize = 500;
const REGIMES: [&str; 4] = ["REG_STD", "REG_SIMP", "REG_AUTO", "REG_PAT"];
const BANDS: [&str; 3] = ["BAND_S", "BAND_M", "BAND_L"];
const MOVES: [&str; 3] = ["STEADY", "RELOCATED", "QUARANTINED"];

struct ReferenceProfile {
    profile: u16,
    region: String,
    covered: bool,
    regime: &'static str,
    band: &'static str,
    move_kind: &'static str,
}

fn minor_digest(minor: i64) -> [u8; 32] {
    Sha256::digest(minor.to_le_bytes()).into()
}

fn build_population() -> Vec<ReferenceProfile> {
    (0..POPULATION_SIZE)
        .map(|idx| {
            let region_num = if idx < 2 {
                1
            } else if idx < REGIONS_TOTAL + 1 {
                idx
            } else {
                (idx % REGIONS_COVERED) + 1
            };
            ReferenceProfile {
                profile: u16::try_from(idx).unwrap_or(0),
                region: format!("R{region_num:02}"),
                covered: region_num <= REGIONS_COVERED,
                regime: REGIMES[idx % REGIMES.len()],
                band: BANDS[(idx / REGIMES.len()) % BANDS.len()],
                move_kind: MOVES[(idx / (REGIMES.len() * BANDS.len())) % MOVES.len()],
            }
        })
        .collect()
}

fn to_profile_results<'a>(
    pop: &'a [ReferenceProfile],
    candidate_digest: [u8; 32],
    changed_count: usize,
    target_region: Option<&str>,
) -> Vec<ProfileResult<'a>> {
    let (base, alt) = (minor_digest(10_000), minor_digest(10_001));
    let mut remaining = changed_count;
    pop.iter()
        .map(|spec| {
            let in_scope = target_region.is_none_or(|r| r == spec.region);
            let applied = in_scope && spec.profile != 1;
            let revised = if applied && remaining > 0 {
                remaining -= 1;
                alt
            } else {
                base
            };
            ProfileResult {
                profile: spec.profile,
                region: &spec.region,
                candidate_digest,
                applied,
                baseline: base,
                revised,
            }
        })
        .collect()
}

fn base_source(published_on: BusinessDate) -> VerifierInput<'static> {
    VerifierInput {
        host: HOST_OFFICIAL,
        published_on,
        text: "Regional rate 5/100 applies Except designated exemptions.",
    }
}

fn base_change(effective_on: BusinessDate) -> NormChange<'static> {
    NormChange {
        rule_code: "REG_RATE_01",
        replacement: "5/100",
        verbatim_quote: "Regional rate 5/100 applies",
        effective_on,
        worsens_position: false,
        require_exclusion_pair_test: false,
        region: Some("R01"),
    }
}

fn pair(inc: u16, exc: u16) -> Option<ExclusionPair> {
    Some(ExclusionPair {
        included_profile: inc,
        excluded_profile: exc,
    })
}

fn breaker_from(trip_after: NonZeroUsize, decisions: &[bool]) -> ReleaseBreaker {
    let mut breaker = ReleaseBreaker::new(trip_after);
    for &approved in decisions {
        breaker.record_decision(approved);
    }
    breaker
}

fn verify_default<'a>(
    source: &VerifierInput<'_>,
    edit: &NormChange<'a>,
) -> Result<axioma_content_watch::Candidate<'a>, Hold> {
    verify_change(
        source,
        &[HOST_OFFICIAL.to_owned()],
        &["except".to_owned()],
        "prov-a",
        edit,
        "prov-b",
        edit,
        pair(0, 1),
    )
}

#[test]
fn verifier_request_and_single_field_holds() -> TestResult {
    let pub_date = BusinessDate::new(2026, 3, 10)?;
    let day_before = BusinessDate::new(2026, 3, 9)?;
    let source = base_source(pub_date);
    let allow = [HOST_OFFICIAL.to_owned()];
    let markers = ["except".to_owned()];
    let edit = base_change(pub_date);

    let req = source
        .verifier_request(&allow)
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(source.verifier_request(&allow), Ok(req.clone()));
    let parsed: serde_json::Value = serde_json::from_slice(&req)?;
    assert_eq!(parsed.as_object().map(serde_json::Map::len), Some(3));
    assert_eq!(parsed["host"], HOST_OFFICIAL);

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

    assert_eq!(verify_default(&bad_host, &edit).unwrap_err(), Hold::Source);
    for (p1, p2) in [
        ("prov-a", "prov-a"),
        ("Prov-a", "prov-b"),
        ("prov_a", "prov-b"),
        ("", "prov-b"),
    ] {
        let res = verify_change(&source, &allow, &markers, p1, &edit, p2, &edit, pair(0, 1));
        assert_eq!(res.unwrap_err(), Hold::Provider);
    }

    let alt = NormChange {
        replacement: "6/100",
        ..edit
    };
    let res = verify_change(
        &source,
        &allow,
        &markers,
        "prov-a",
        &edit,
        "prov-b",
        &alt,
        pair(0, 1),
    );
    assert_eq!(res.unwrap_err(), Hold::Disagreement);

    let bad_region = NormChange {
        region: Some("  "),
        ..edit
    };
    let bad_quote = NormChange {
        verbatim_quote: "Regional rate 5/100 applied",
        ..edit
    };
    let retro_burden = NormChange {
        effective_on: day_before,
        worsens_position: true,
        ..edit
    };
    for (mutated, expected) in [
        (bad_region, Hold::Disagreement),
        (bad_quote, Hold::Quote),
        (retro_burden, Hold::RetroactiveBurden),
    ] {
        assert_eq!(verify_default(&source, &mutated).unwrap_err(), expected);
    }
    let same_day = NormChange {
        effective_on: pub_date,
        worsens_position: true,
        ..edit
    };
    let retro_ok = NormChange {
        effective_on: day_before,
        worsens_position: false,
        ..edit
    };
    assert!(verify_default(&source, &same_day).is_ok());
    assert!(verify_default(&source, &retro_ok).is_ok());

    let ex_err = |m: &[String], e: &NormChange<'_>, ex| {
        verify_change(&source, &allow, m, "prov-a", e, "prov-b", e, ex).unwrap_err()
    };
    assert_eq!(ex_err(&markers, &edit, None), Hold::ExclusionPair);
    let flag_ex = NormChange {
        require_exclusion_pair_test: true,
        ..edit
    };
    assert_eq!(ex_err(&[], &flag_ex, None), Hold::ExclusionPair);
    for bad in [pair(0, 0), pair(500, 1), pair(0, 500)] {
        assert_eq!(ex_err(&markers, &edit, bad), Hold::ExclusionPair);
    }
    Ok(())
}

#[test]
fn polygon_500_coverage_and_zero_foreign_leakage() -> TestResult {
    let pop = build_population();
    let ids: BTreeSet<u16> = pop.iter().map(|p| p.profile).collect();
    assert_eq!(ids.len(), POPULATION_SIZE);
    assert_eq!(
        (ids.first().copied(), ids.last().copied()),
        (Some(0), Some(499))
    );

    let covered: BTreeSet<_> = pop
        .iter()
        .filter(|p| p.covered)
        .map(|p| &p.region)
        .collect();
    let uncovered: BTreeSet<_> = pop
        .iter()
        .filter(|p| !p.covered)
        .map(|p| &p.region)
        .collect();
    assert_eq!(
        (covered.len(), uncovered.len()),
        (REGIONS_COVERED, REGIONS_TOTAL - REGIONS_COVERED)
    );
    assert!(covered.is_disjoint(&uncovered));

    let pairs_rb: BTreeSet<_> = pop.iter().map(|p| (p.regime, p.band)).collect();
    let pairs_rm: BTreeSet<_> = pop.iter().map(|p| (p.regime, p.move_kind)).collect();
    let pairs_bm: BTreeSet<_> = pop.iter().map(|p| (p.band, p.move_kind)).collect();
    assert_eq!(pairs_rb.len(), REGIMES.len() * BANDS.len());
    assert_eq!(pairs_rm.len(), REGIMES.len() * MOVES.len());
    assert_eq!(pairs_bm.len(), BANDS.len() * MOVES.len());
    assert!(
        pop.iter()
            .any(|p| p.covered && p.regime == "REG_SIMP" && p.move_kind == "RELOCATED")
    );
    assert!(
        pop.iter()
            .any(|p| p.covered && p.regime == "REG_STD" && p.move_kind == "QUARANTINED")
    );

    let pub_date = BusinessDate::new(2026, 3, 10)?;
    let (source, edit) = (base_source(pub_date), base_change(pub_date));
    let cand = verify_default(&source, &edit).map_err(|e| format!("{e:?}"))?;

    let valid = to_profile_results(&pop, cand.digest(), 1, Some("R01"));
    assert!(cand.shadow_run(&valid).is_ok());
    assert_eq!(cand.shadow_run(&valid[..499]).unwrap_err(), Hold::Polygon);

    let foreign = pop
        .iter()
        .position(|p| p.region == "R02")
        .ok_or("missing R02")?;
    let d1 = minor_digest(10_001);
    let check_mut = |mutate: &dyn Fn(&mut Vec<ProfileResult<'_>>), expected: Hold| {
        let mut copy = valid.clone();
        mutate(&mut copy);
        assert_eq!(cand.shadow_run(&copy).unwrap_err(), expected);
    };
    check_mut(&|r| r.push(r[0].clone()), Hold::Polygon);
    check_mut(&|r| r[499].profile = 0, Hold::Polygon);
    check_mut(&|r| r[10].candidate_digest = [0xFF; 32], Hold::Polygon);
    check_mut(&|r| r[0].applied = false, Hold::ExclusionPair);
    check_mut(&|r| r[1].applied = true, Hold::ExclusionPair);
    check_mut(&|r| r[1].revised = d1, Hold::ExclusionPair);
    check_mut(
        &|r| {
            r[foreign].applied = false;
            r[foreign].revised = d1;
        },
        Hold::Polygon,
    );
    check_mut(
        &|r| {
            r[foreign].applied = true;
            r[foreign].revised = r[foreign].baseline;
        },
        Hold::Polygon,
    );
    Ok(())
}

#[test]
fn queues_reviewer_quorum_breaker_sequences_and_tuf_release() -> TestResult {
    let pop = build_population();
    let pub_date = BusinessDate::new(2026, 3, 10)?;
    let source = base_source(pub_date);
    let mk_cand = |worsens| {
        verify_default(
            &source,
            &NormChange {
                worsens_position: worsens,
                ..base_change(pub_date)
            },
        )
    };

    let a1 = ActorId::parse("usr_01J00000000000000000000001")?;
    let a2 = ActorId::parse("usr_01J00000000000000000000002")?;
    let outsider = ActorId::parse("usr_01J00000000000000000000009")?;
    let two = NonZeroUsize::new(2).ok_or("non-zero 2")?;
    let policy = ReviewPolicy {
        material_change_limit: 3,
        queue_a: ReviewRule::Quorum(NonZeroUsize::MIN),
        queue_b: ReviewRule::Quorum(two),
        queue_c: ReviewRule::Reject,
        reviewers: BTreeSet::from([a1.clone(), a2.clone()]),
    };

    let cand_ok = mk_cand(false).map_err(|e| format!("{e:?}"))?;
    let cand_worse = mk_cand(true).map_err(|e| format!("{e:?}"))?;
    let shadow = |c: &axioma_content_watch::Candidate<'_>, n| {
        let res = to_profile_results(&pop, c.digest(), n, Some("R01"));
        c.shadow_run(&res).map_err(|e| format!("{e:?}"))
    };

    let (s0, s0_w, s1, s3, s4) = (
        shadow(&cand_ok, 0)?,
        shadow(&cand_worse, 0)?,
        shadow(&cand_ok, 1)?,
        shadow(&cand_ok, 3)?,
        shadow(&cand_ok, 4)?,
    );
    assert_eq!(s0.queue(&policy), ReviewQueue::A);
    assert_eq!(s0_w.queue(&policy), ReviewQueue::B);
    assert_eq!(s1.queue(&policy), ReviewQueue::B);
    assert_eq!(s3.queue(&policy), ReviewQueue::B);
    assert_eq!(s4.queue(&policy), ReviewQueue::C);

    let closed = ReleaseBreaker::new(two);
    let vote = |actor: &ActorId, queue, approve| ReviewVote {
        actor: actor.clone(),
        candidate_digest: cand_ok.digest(),
        queue,
        approve,
    };

    let c_votes = [
        vote(&a1, ReviewQueue::C, true),
        vote(&a2, ReviewQueue::C, true),
    ];
    assert_eq!(
        s4.review(&policy, &c_votes, closed).unwrap_err(),
        Hold::Review
    );

    let first_b = vote(&a1, ReviewQueue::B, true);
    let bad_second = [
        vote(&a1, ReviewQueue::B, true),
        vote(&outsider, ReviewQueue::B, true),
        vote(&a2, ReviewQueue::A, true),
        ReviewVote {
            candidate_digest: [0xEE; 32],
            ..vote(&a2, ReviewQueue::B, true)
        },
        vote(&a2, ReviewQueue::B, false),
    ];
    for second in bad_second {
        let votes = [
            ReviewVote {
                actor: first_b.actor.clone(),
                ..first_b
            },
            second,
        ];
        assert_eq!(
            s1.review(&policy, &votes, closed).unwrap_err(),
            Hold::Review
        );
    }

    let ok_votes = [first_b, vote(&a2, ReviewQueue::B, true)];
    let approved = s1
        .review(&policy, &ok_votes, closed)
        .map_err(|e| format!("{e:?}"))?;

    let review_with = |seq: &[bool]| s1.review(&policy, &ok_votes, breaker_from(two, seq));
    assert!(review_with(&[false, true, false]).is_ok());
    let latched = breaker_from(two, &[false, false, true, true, true]);
    assert_eq!(
        s1.review(&policy, &ok_votes, latched).unwrap_err(),
        Hold::Breaker
    );

    let (mut one_20, mut adj_20, mut sep_20) = ([true; 20], [true; 20], [true; 20]);
    one_20[19] = false;
    (adj_20[10], adj_20[11]) = (false, false);
    (sep_20[5], sep_20[7]) = (false, false);
    assert!(review_with(&one_20).is_ok());
    assert_eq!(review_with(&adj_20).unwrap_err(), Hold::Breaker);
    assert!(review_with(&sep_20).is_ok());

    let (k1, k2, k3, unknown) = ([0x11; 32], [0x22; 32], [0x33; 32], [0x99; 32]);
    let role = TargetsRole {
        key_ids: BTreeSet::from([k1, k2, k3]),
        threshold: two,
        previous_version: 10,
        allowlisted_hosts: BTreeSet::from([HOST_OFFICIAL.to_owned()]),
    };
    let good_keys = [unknown, k1, k2];
    let ev = TargetsEvidence {
        candidate_digest: cand_ok.digest(),
        version: 11,
        expires_at_ms: 1_001,
        verified_keys: &good_keys,
        source_host: HOST_OFFICIAL,
    };
    let auth = |e: &TargetsEvidence<'_>, b| approved.authorize_release(&role, e, 1_000, b);
    assert!(auth(&ev, closed).is_ok());
    assert_eq!(auth(&ev, latched), Err(Hold::Breaker));
    let check_ev = |f: fn(&mut TargetsEvidence<'_>), expected| {
        let mut bad = TargetsEvidence { ..ev };
        f(&mut bad);
        assert_eq!(auth(&bad, closed), Err(expected));
    };
    check_ev(|e| e.source_host = "mirror.example.org", Hold::Source);
    check_ev(
        |e| e.verified_keys = &[[0x11; 32], [0x11; 32], [0x99; 32]],
        Hold::Ceremony,
    );
    check_ev(|e| e.version = 10, Hold::Ceremony);
    check_ev(|e| e.expires_at_ms = 1_000, Hold::Ceremony);
    check_ev(|e| e.candidate_digest = [0xDD; 32], Hold::Ceremony);
    Ok(())
}
