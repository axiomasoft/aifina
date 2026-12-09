use super::*;
use aifina_core::SessionId;
use sha2::{Digest, Sha256};

fn date(day: i8) -> BusinessDate {
    BusinessDate::new(2026, 1, day).unwrap()
}

fn period(start: i8, end: Option<i8>, published: i8) -> LegalPeriod {
    LegalPeriod {
        valid_from: date(start),
        valid_to: end.map(date),
        published_at: date(published),
    }
}

#[derive(Default)]
struct Fixture {
    revisions: Vec<SignedRevision>,
    norms: Vec<LegalNorm>,
    headings: Vec<LegalHeading>,
    edges: Vec<LegalEdge>,
}

const PASSAGE: &str = "«Tax»\u{a0}is\n 17 units.";

impl Fixture {
    fn add(&mut self, id: u64, norm: u64, window: LegalPeriod) -> NormKey {
        let revision = DocumentId::from_parts(1, 0, id);
        let id = PrefixedUlid::from_parts("norm", 1, 0, norm).unwrap();
        let key = NormKey::new(revision.clone(), id.as_str()).unwrap();
        let text = format!("🌏é|{PASSAGE}|Annex 99");
        self.revisions.push(SignedRevision {
            revision,
            source_ref: "pack/extract".into(),
            signing_key_ref: "publisher".into(),
            sha256: Sha256::digest(&text).into(),
            period: window,
            text,
        });
        self.norms.push(LegalNorm {
            key: key.clone(),
            period: window,
            start: 3,
            end: 3 + PASSAGE.chars().count(),
            verbatim: PASSAGE.into(),
        });
        self.headings.push(LegalHeading {
            key: key.clone(),
            period: window,
            heading: format!("Section {norm}"),
        });
        key
    }
    fn corpus(&self) -> LegalCorpus<'_> {
        LegalCorpus {
            revisions: &self.revisions,
            norms: &self.norms,
            headings: &self.headings,
            edges: &self.edges,
        }
    }
    fn ask(
        &self,
        day: i8,
        seeds: &[NormKey],
        scores: &[(NormKey, i64)],
        limit: usize,
        generate: impl FnOnce(LegalPrompt) -> Vec<LegalAssertion>,
    ) -> LegalAnswer<'_> {
        let scores = scores
            .iter()
            .map(|(key, score)| (key.clone(), VerifiedScore::try_from(*score).unwrap()))
            .collect();
        self.corpus().answer(
            LegalAsOf {
                economic_date: date(day),
                knowledge_date: Some(date(day)),
            },
            seeds,
            &scores,
            limit,
            &mut PiiScrubber::new(SessionId::from_parts(1, 0, 1), &["Alice Example"]).unwrap(),
            generate,
        )
    }
}

fn assertion(p: &ModelPassage, quote: &str) -> LegalAssertion {
    LegalAssertion {
        text: "The rate is 17 units.".into(),
        citation: Some(LegalCitationClaim {
            norm: p.norm.clone(),
            revision_sha256: p.revision_sha256,
            quote: quote.into(),
        }),
    }
}
fn no_generation(_: LegalPrompt) -> Vec<LegalAssertion> {
    panic!("generator reached")
}

#[test]
fn legal_evidence_slices_three_revisions_before_dedup_and_limit() {
    let mut f = Fixture::default();
    let seeds = [
        f.add(1, 1, period(1, Some(4), 1)),
        f.add(2, 1, period(4, Some(7), 3)),
        f.add(3, 1, period(7, None, 7)),
    ];
    for (day, expected) in [(1, 0), (3, 0), (4, 1), (6, 1), (7, 2), (25, 2)] {
        let LegalAnswer::DirectCards(cards) = f.ask(day, &seeds, &[], 1, no_generation) else {
            panic!()
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].norm.key, seeds[expected]);
    }
    assert!(matches!(f.ask(5, &[], &[], 1, no_generation),
        LegalAnswer::AbstainInsufficientEvidence { headings } if headings == ["Section 1"]));
}

#[test]
fn legal_evidence_two_dated_hops_filter_before_ranking() {
    let mut f = Fixture::default();
    let w = period(1, None, 1);
    let keys = [
        f.add(1, 1, w),
        f.add(2, 2, w),
        f.add(3, 3, w),
        f.add(4, 4, w),
    ];
    for pair in keys.windows(2) {
        f.edges.push(LegalEdge {
            from: pair[0].clone(),
            to: pair[1].clone(),
            period: w,
        });
    }
    let scores = [
        (keys[0].clone(), 720_000_000),
        (keys[1].clone(), 800_000_000),
        (keys[2].clone(), 900_000_000),
        (keys[3].clone(), 1_000_000_000),
    ];
    let check = |f: &Fixture, expected: usize| {
        let answer = f.ask(4, &keys[..1], &scores, 1, |prompt| {
            let p = &prompt.passages.data()[0];
            assert_eq!(p.norm, keys[expected]);
            vec![assertion(p, "17 units")]
        });
        assert!(matches!(answer, LegalAnswer::Answer { .. }));
    };
    check(&f, 2);
    f.edges[1].period.published_at = date(5);
    check(&f, 1);
    f.revisions[1].period.published_at = date(5);
    check(&f, 0);
    f.revisions[1].period = w;
    f.headings[1].period.valid_to = Some(date(4));
    check(&f, 0);
    f.headings[1].period = w;
    f.norms[1].period.valid_from = date(5);
    check(&f, 0);
    f.norms[1].period = w;
    let LegalAnswer::DirectCards(cards) = f.ask(4, &keys[..1], &[], 8, no_generation) else {
        panic!()
    };
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].norm.key, keys[0]);
}

#[test]
fn legal_evidence_score_threshold_and_scrubbed_tool_free_generation() {
    let mut f = Fixture::default();
    let key = f.add(1, 1, period(1, None, 1));
    f.headings[0].heading = "Alice Example".into();
    let ask = |score, generate: fn(LegalPrompt) -> Vec<LegalAssertion>| {
        f.ask(
            1,
            std::slice::from_ref(&key),
            &[(key.clone(), score)],
            1,
            generate,
        )
    };
    assert!(VerifiedScore::try_from(-1).is_err());
    assert!(VerifiedScore::try_from(1_000_000_001).is_err());
    assert!(
        matches!(ask(719_999_999, no_generation), LegalAnswer::AbstainInsufficientEvidence { headings } if headings == ["Alice Example"])
    );
    assert!(matches!(
        ask(720_000_000, |prompt| {
            assert!(prompt.tools.is_empty());
            let passage = &prompt.passages.data()[0];
            assert!(!passage.heading.contains("Alice Example"));
            vec![assertion(passage, "\"Tax\" is 17 units.")]
        }),
        LegalAnswer::Answer { .. }
    ));
}

#[test]
fn legal_evidence_one_failed_assertion_discards_entire_draft() {
    let mut f = Fixture::default();
    let keys = [
        f.add(1, 1, period(1, None, 1)),
        f.add(2, 2, period(1, None, 1)),
    ];
    for defect in 0..8 {
        let answer = f.ask(
            1,
            &keys[..1],
            &[(keys[0].clone(), 720_000_000)],
            2,
            |prompt| {
                let p = &prompt.passages.data()[0];
                let mut bad = assertion(p, "17 units");
                let cite = bad.citation.as_mut().unwrap();
                match defect {
                    0 => cite.quote = "18 units".into(),
                    1 => cite.norm.norm_id = keys[1].norm_id.clone(),
                    2 => bad.citation = None,
                    3 => cite.revision_sha256[0] ^= 1,
                    4 => cite.quote = "Annex 99".into(),
                    5 => cite.norm.revision = keys[1].revision.clone(),
                    6 => cite.quote = "units. ".into(),
                    _ => cite.quote = " \t".into(),
                }
                vec![assertion(p, "17 units"), bad]
            },
        );
        let LegalAnswer::AbstainWithDirectR0Cards { cards, problem } = answer else {
            panic!()
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].norm.verbatim, PASSAGE);
        assert_eq!(problem.code, "aifina.ai.legal_quote_not_in_r0");
        assert_eq!(problem.status, 422);
        assert!(problem.hint.is_some());
    }
}

#[test]
fn legal_evidence_only_verified_originals_survive_bad_digest_or_scalar_bounds() {
    let mut f = Fixture::default();
    let keys = [
        f.add(1, 1, period(1, None, 1)),
        f.add(2, 2, period(1, None, 1)),
    ];
    let text = f.revisions[0].text.clone();
    for defect in 0..3 {
        f.revisions[0].text = text.clone();
        match defect {
            0 => f.revisions[0].text.push('!'),
            1 => f.norms[0].end += 1,
            _ => f.norms[0].end = usize::MAX,
        }
        let answer = f.ask(
            1,
            &keys,
            &[(keys[0].clone(), 800_000_000)],
            2,
            no_generation,
        );
        assert!(
            matches!(answer, LegalAnswer::AbstainWithDirectR0Cards { cards, .. }
            if cards.len() == 1 && cards[0].norm.key == keys[1])
        );
    }
}
