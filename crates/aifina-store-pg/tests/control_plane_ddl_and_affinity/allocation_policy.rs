use super::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(320))]

    #[test]
    fn proptest_affinity_allocator_300_cases(
        holding_hex in "[0-9a-f]{8}",
        holding_orgs_count in 1usize..=5,
        partner_id in "prt_01J0000000000000000000[0-9A-H]{3}",
        partner_orgs_count in 1usize..=6,
        shared_loads in proptest::collection::vec(0i32..=4005, 3..=6),
    ) {
        let dedicated_pod_id = format!("aifina_acc_{holding_hex}");
        let mut pods = vec![PodCatalogEntry {
            pod_id: dedicated_pod_id.clone(),
            tier_kind: PodTierKind::DedicatedDb,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: "postgres://rw".to_owned(),
            odyssey_ro_endpoint: "postgres://ro".to_owned(),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 100,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        }];

        for (i, load) in shared_loads.iter().enumerate() {
            pods.push(PodCatalogEntry {
                pod_id: format!("aifina_pod_{i:04}"),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: "postgres://rw".to_owned(),
                odyssey_ro_endpoint: "postgres://ro".to_owned(),
                direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
                capacity_max_orgs: 4_000,
                active_orgs_count: *load,
                approx_journal_lines: if *load >= 4_000 { 150_000_000 } else { 10_000 },
                status: PodStatus::OnlineAccepting,
            });
        }
        // Guarantee at least one shared pod has capacity
        pods.push(PodCatalogEntry {
            pod_id: "aifina_pod_9999".to_owned(),
            tier_kind: PodTierKind::SharedPod,
            region_code: "ru-msk".to_owned(),
            odyssey_rw_endpoint: "postgres://rw".to_owned(),
            odyssey_ro_endpoint: "postgres://ro".to_owned(),
            direct_pg_migrator_dsn_ref: "vault://mig".to_owned(),
            capacity_max_orgs: 4_000,
            active_orgs_count: 0,
            approx_journal_lines: 0,
            status: PodStatus::OnlineAccepting,
        });

        // 1. All orgs of a holding (including VIRTUAL_ELIMINATION) land on the same dedicated pod
        let mut assigned_holding_pod: Option<String> = None;
        for idx in 0..holding_orgs_count {
            let dec = AffinityAllocator::plan_placement(
                &PlacementAllocationRequest {
                    org_id: format!("org_01J00000000000000000000{idx:02}"),
                    tenant_account_id: format!("ten_{holding_hex}"),
                    tier_plan: TierPlan::Holding,
                    holding_affinity_hex: Some(holding_hex.clone()),
                    partner_firm_id: None,
                    partner_affinity_bucket: None,
                    existing_holding_pod_id: assigned_holding_pod.clone(),
                    existing_partner_pod_ids: Vec::new(),
                },
                &pods,
            );
            prop_assert!(dec.is_ok());
            if let Ok(d) = dec {
                prop_assert_eq!(&d.pod_id, &dedicated_pod_id);
                prop_assert_eq!(d.tier_kind, PodTierKind::DedicatedDb);
                assigned_holding_pod = Some(d.pod_id);
            }
        }

        // 2. Partner affinity colocates shared clients and never exceeds 4000 orgs or 150M lines
        let mut partner_pods = Vec::new();
        for idx in 0..partner_orgs_count {
            let dec = AffinityAllocator::plan_placement(
                &PlacementAllocationRequest {
                    org_id: format!("org_01J00000000000000000001{idx:02}"),
                    tenant_account_id: format!("ten_01J00000000000000000001{idx:02}"),
                    tier_plan: TierPlan::Standard,
                    holding_affinity_hex: None,
                    partner_firm_id: Some(partner_id.clone()),
                    partner_affinity_bucket: None,
                    existing_holding_pod_id: None,
                    existing_partner_pod_ids: partner_pods.clone(),
                },
                &pods,
            );
            prop_assert!(dec.is_ok());
            if let Ok(d) = dec {
                let chosen = pods.iter_mut().find(|p| p.pod_id == d.pod_id);
                prop_assert!(chosen.is_some());
                if let Some(pod) = chosen {
                    prop_assert!(pod.active_orgs_count < 4_000);
                    prop_assert!(pod.approx_journal_lines < 150_000_000);
                    pod.active_orgs_count += 1;
                }
                if !partner_pods.contains(&d.pod_id) {
                    partner_pods.push(d.pod_id);
                }
            }
        }
        prop_assert!(partner_pods.len() <= 2);
    }
}

#[test]
fn evacuation_thresholds_exact_boundaries() {
    let base = OrgMetrics {
        approx_fin_lines: 4_999_999,
        approx_storage_bytes: 16_106_127_359, // 15 GiB - 1
        sustained_write_tps_15m: 30,
        tier_plan: TierPlan::Standard,
    };
    assert_eq!(AffinityAllocator::evaluate_evacuation_need(&base), None);

    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            approx_fin_lines: 5_000_000,
            ..base.clone()
        }),
        Some(EvacuationTrigger::JournalLinesThreshold)
    );
    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            approx_storage_bytes: 16_106_127_360,
            ..base.clone()
        }),
        Some(EvacuationTrigger::StorageBytesThreshold)
    );
    assert_eq!(
        AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
            sustained_write_tps_15m: 31,
            ..base.clone()
        }),
        Some(EvacuationTrigger::SustainedWriteTpsThreshold)
    );
    for tier in [TierPlan::Pro, TierPlan::Holding, TierPlan::Enterprise] {
        assert_eq!(
            AffinityAllocator::evaluate_evacuation_need(&OrgMetrics {
                tier_plan: tier,
                ..base.clone()
            }),
            Some(EvacuationTrigger::TierPlanUpgrade)
        );
    }
}
