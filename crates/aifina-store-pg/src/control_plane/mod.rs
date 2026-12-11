//! Control Plane (`aifina_cp`) migrations, repositories, `AffinityAllocator`,
//! and PG 19 `REPACK (CONCURRENTLY)` pod maintenance coordinator.

pub mod affinity_allocator;
pub mod migrations;
pub mod pod_maintenance;
pub mod tenant_pod_repo;

pub use affinity_allocator::{
    AffinityAllocator, EvacuationTrigger, OrgMetrics, PlacementAllocationRequest,
    PlacementDecision, TierPlan, allocate_and_persist_placement,
};
pub use migrations::{
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
    apply_data_plane_p26_licensing_migrations,
};
pub use pod_maintenance::{Pg19PodMaintenanceCoordinator, RepackOutcome};
pub use tenant_pod_repo::{
    CpPartnerClientGrantRow, CpPartnerEpochs, PodCatalogEntry, PodStatus, PodTierKind,
    TenantAccountRecord, TenantPlacementRecord, TenantPodRepo,
};
