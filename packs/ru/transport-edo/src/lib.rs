//! RU EDO transport plugins (`DiadocV8Plugin`, `Saby4TuplePlugin`, `GisEpdPlugin`) and
//! `.atcp`-driven [`RuUsCutoffPolicy`] implementing [`erp_sdk_edo`] SPI traits.

#![forbid(unsafe_code)]

pub mod diadoc_v8;
pub mod gis_epd;
pub mod policy;
pub mod saby_4tuple;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use erp_sdk_edo::EdoOperatorRegistry;

pub use diadoc_v8::DiadocV8Plugin;
pub use gis_epd::GisEpdPlugin;
pub use policy::{RuEdoPolicy, RuUsCutoffPolicy};
pub use saby_4tuple::Saby4TuplePlugin;

/// Registers all RU EDO transport plugins into an [`EdoOperatorRegistry`] using `policy`.
pub fn register_ru_edo_plugins(registry: &mut EdoOperatorRegistry, policy: Arc<RuEdoPolicy>) {
    registry
        .register(Arc::new(DiadocV8Plugin::new(Arc::clone(&policy))))
        .register(Arc::new(Saby4TuplePlugin::new(Arc::clone(&policy))))
        .register(Arc::new(GisEpdPlugin::new(policy)));
}
