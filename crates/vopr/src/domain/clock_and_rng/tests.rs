use super::*;
use aifina_core::PrefixedUlid;
use std::collections::BTreeSet;

#[test]
fn vopr_seed_sim_clock_ulid_sim_disk_and_all_15_dst_faults() -> Result<(), String> {
    let s1 = VoprSeed::parse_token("vopr1:a1f1aa2026000001:500", 60)?;
    assert_eq!((s1.seed, s1.steps), (0xA1F1_AA20_2600_0001, 500));
    assert_eq!(
        VoprSeed::parse_token("0x2a", 60)?,
        VoprSeed {
            seed: 42,
            steps: 60
        }
    );
    let mut b = Vec::new();
    s1.write_banner(&mut b).map_err(|e| e.to_string())?;
    assert_eq!(b, b"AIFINA_VOPR_SEED=vopr1:a1f1aa2026000001:500\n");
    assert_ne!(
        VoprSeed::derive_trace_seed(s1.seed, 0),
        VoprSeed::derive_trace_seed(s1.seed, 1)
    );

    let mut c = SimClock::new(1_767_225_600_000);
    c.set_skew_ms(95_000);
    let h1 = c.tick_hlc();
    c.set_skew_ms(-95_000);
    assert_eq!(c.skew_ms(), -30_000);
    assert!(c.tick_hlc() > h1);
    c.advance_ms(-10);
    c.advance_ms(250);
    assert_eq!(c.monotonic_ms(), 1_767_225_600_250);

    let (mut ua, mut ub) = (
        FixedPrefixedUlidGenerator::new(s1.seed),
        FixedPrefixedUlidGenerator::new(s1.seed),
    );
    for p in ["org", "doc", "jrn", "tax"] {
        let x = ua.next_id(p, c.monotonic_ms());
        assert_eq!(x, ub.next_id(p, c.monotonic_ms()));
        assert_eq!(
            PrefixedUlid::parse(&x).map_err(|e| e.to_string())?.prefix(),
            p
        );
    }

    let mut d = SimDisk {
        enospc_armed: true,
        ..SimDisk::default()
    };
    assert_eq!(
        (d.write_unflushed("w", vec![1]), d.fsync_file("w")),
        (Err("ENOSPC"), Err("EIO"))
    );
    d.enospc_armed = false;
    d.write_unflushed("cas", b"0123456789abcdef".to_vec())?;
    d.fsync_file("cas")?;
    let orig = d
        .read_durable("cas")
        .ok_or_else(|| "missing".to_owned())?
        .to_vec();
    let mut r1 = ChaCha8Rng::seed_from_u64(s1.seed);
    r1.set_stream(1);
    assert!(d.corrupt_one_byte("cas", &mut r1));
    let cur = d.read_durable("cas").ok_or_else(|| "missing".to_owned())?;
    assert_eq!(
        orig.iter()
            .zip(cur)
            .map(|(x, y)| (x ^ y).count_ones())
            .sum::<u32>(),
        1
    );

    let (mut loss, mut reord, mut torn) = (false, false, false);
    for t in 0u64..48 {
        let mut dm = SimDisk::default();
        dm.write_unflushed("sb", b"FIRST_FULL_PAYLOAD".to_vec())?;
        dm.write_unflushed("sb", b"SECOND_FULL_PAYLOAD".to_vec())?;
        let mut r = ChaCha8Rng::seed_from_u64(t + 100);
        r.set_stream(1);
        dm.simulate_power_loss(&mut r);
        match dm.read_durable("sb") {
            None => loss = true,
            Some(b"FIRST_FULL_PAYLOAD" | b"SECOND_FULL_PAYLOAD") => reord = true,
            Some(v) if !v.is_empty() && v.len() < 19 => torn = true,
            _ => return Err("unexpected torn state".into()),
        }
    }
    assert!(loss && reord && torn);

    let mut fr = ChaCha8Rng::seed_from_u64(s1.seed);
    fr.set_stream(2);
    let mut seen = BTreeSet::new();
    for _ in 0..80 {
        let sw = SwarmWeights::sample(&mut fr);
        assert!((3..=12).contains(&sw.active_count()));
        assert!((MIN_FAULT_PROB_BP..=MAX_FAULT_PROB_BP).contains(&sw.fault_probability_bp));
        for _ in 0..80 {
            if let Some(f) = sw.pick_fault(&mut fr) {
                seen.insert(f);
            }
        }
    }
    assert_eq!(seen.len(), 15);
    assert!(
        DstFaultCode::ALL
            .iter()
            .all(|f| f.code().starts_with("DST-F"))
    );
    let mut q: DeterministicEventQueue<u8> = DeterministicEventQueue::new();
    for (ms, seq, op) in [(20, 2, 2), (10, 3, 1), (10, 1, 0)] {
        q.push(Reverse(ScheduledEvent(ms, seq, op)));
    }
    assert_eq!(
        (0..3)
            .filter_map(|_| q.pop().map(|x| x.0.2))
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    Ok(())
}
