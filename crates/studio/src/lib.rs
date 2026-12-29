//! Studio metadata services (thin product facade over [`erp_sdk_studio`]).
#![forbid(unsafe_code)]

pub mod adapters;
pub mod axf_compiler;
pub use erp_sdk_studio::compat_catalog;
/// UI Plugin L1 facade adding AiFina document tab slots and remapping error prefixes to `aifina.ui_plugin.*`.
pub mod ui_plugin_l1 {
    pub use erp_sdk_studio::ui_plugin_l1::{
        FALLBACK_EXTRA_ATTRIBUTES_SLOT, FORBIDDEN_BOUNDARY_KEYS, FORBIDDEN_THIRD_PARTY_SLOT,
        KILL_SWITCH_HARD_REVOKED, ModuleEpochStatus, PlgModuleEpoch, PluginTrustTier,
        UiPluginContributionV1,
    };

    use aifina_core::ProblemDetails;
    use std::collections::BTreeMap;
    use std::sync::{Arc, atomic::AtomicU8};

    /// Known AiFina host slots accepted without fallback redirection.
    pub const KNOWN_SLOTS: &[&str] = &[
        "doc.sales_invoice.tabs",
        "doc.waybill.tabs",
        "doc.common.extra_attributes",
        "nav.extensions.hub",
        "nav.sidebar.after",
    ];

    fn remap(mut pd: ProblemDetails) -> ProblemDetails {
        if let Some(rest) = pd.code.strip_prefix("axioma.ui_plugin.") {
            pd.code = format!("aifina.ui_plugin.{rest}");
        }
        pd
    }

    /// Lock-free `plg_module_epoch`-fenced UI L1 contribution registry bound to AiFina slots.
    #[derive(Default)]
    pub struct ContributionRegistry(pub erp_sdk_studio::ui_plugin_l1::ContributionRegistry);

    impl ContributionRegistry {
        /// Associates a runtime WASM kill-switch atomic with `module_id`.
        pub fn bind_kill_flag(&self, module_id: impl Into<String>, flag: Arc<AtomicU8>) {
            self.0.bind_kill_flag(module_id, flag);
        }

        /// Validates `UiSchemaV2` against AiFina known slots and remaps error codes to `aifina.ui_plugin.*`.
        pub fn register(&self, c: UiPluginContributionV1) -> Result<String, ProblemDetails> {
            self.0.register_with_slots(c, KNOWN_SLOTS).map_err(remap)
        }

        /// Applies a `plg_module_epoch` update synchronously.
        pub fn apply_module_epoch(&self, ep: PlgModuleEpoch) {
            self.0.apply_module_epoch(ep);
        }

        /// Resolves active, deterministically sorted L1 contributions for `slot`.
        #[must_use]
        pub fn resolve_slot(
            &self,
            slot: &str,
            exp: &BTreeMap<String, i64>,
        ) -> Vec<UiPluginContributionV1> {
            self.0.resolve_slot(slot, exp)
        }
    }
}
pub mod ir_canonical;
pub mod product_shells;
/// Promotion cutover thresholds, version guards, parity verification, and REPACK space checks.
pub mod promote_cutover {
    pub use erp_sdk_studio::promote::cutover_policy::verify_cutover_sample_parity as verify_cutover_parity;
    pub use erp_sdk_studio::promote::cutover_policy::*;
}

pub use erp_sdk_studio::{domain, hooks};
pub use ir_canonical::CANONICAL_POSTING_HOOK_WORLD;
pub use personas::{chief_workbench_schema, owner_cockpit_schema};
/// Re-exported product-level persona shells moved out of generic `axioma-studio` core.
pub use product_shells::personas;

/// Studio application services bound to canonical `aifina:docs/doc-posting-hook@1.0.0`.
pub mod application {
    pub use erp_sdk_studio::application::{
        StudioConfig, StudioMetadataKernel, custom_report_compiler, form_session,
    };
    /// Canonical IR bundle parsing and attestation.
    pub mod bundle_service {
        pub use crate::ir_canonical::{AxiomaIrBundle, CANONICAL_POSTING_HOOK_WORLD};
        pub use erp_sdk_studio::application::bundle_service::DeclarativePostingRule;
    }
    /// Overlay sandbox commands and active revision notifications.
    pub mod overlay_sandbox {
        pub use crate::ir_canonical::{RevisionCommand, admit};
        pub use erp_sdk_studio::application::overlay_sandbox::*;
    }
    /// Synchronous revision admission gatekeeper.
    pub mod publish_gatekeeper {
        pub use crate::ir_canonical::prepare_revision;
        pub use erp_sdk_studio::application::publish_gatekeeper::ReferenceLock;
    }
}
/// Studio ports adapted for canonical [`application::bundle_service::AxiomaIrBundle`].
pub mod ports {
    pub use crate::ir_canonical::PublishGateValidator;
    pub use erp_sdk_studio::ports::{StudioRepository, domain_calculator};
}
/// Physical promotion services emitting canonical `aifina:docs/doc-posting-hook@1.0.0` contracts.
pub mod promote {
    pub use crate::ir_canonical::PluginPhysicalPackageEmitter;
    pub use erp_sdk_studio::promote::*;
}
/// Lossless source patching preserving canonical `aifina:docs/doc-posting-hook@1.0.0`.
pub mod sync {
    /// AST title patcher for Rust + YAML IR sources.
    pub mod ast_patcher {
        pub use crate::ir_canonical::patch_title;
        pub use erp_sdk_studio::sync::ast_patcher::PatchedSources;
    }
}
/// Constrained authoring agent operating on canonical IR bundles.
pub mod copilot {
    /// Schema-constrained Studio vibe agent.
    pub mod studio_vibe_agent {
        pub use crate::ir_canonical::{SandboxEdit, StudioEditPlan, StudioVibeAgent};
    }
}
