//! Resource ordering, exact scaling and adaptive balance distribution.
use aifina_core::{PrefixedUlid, ProblemDetails, QtyMicro, QtyScaled11};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Fixed number of independent stripes per resource.
pub const SLOT_COUNT: usize = 16;

/// Units represented by each slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ScopeKind {
    /// Cash in minor units.
    #[serde(rename = "CASH_DESK_50")]
    CashDesk50,
    /// Quota in micro units.
    QuotaLimit,
    /// Inventory in micro units.
    StockSku,
}
impl ScopeKind {
    /// Persistent discriminator, ordered as its C-collation encoding.
    pub const fn key(self) -> &'static str {
        match self {
            Self::CashDesk50 => "CASH_DESK_50",
            Self::QuotaLimit => "QUOTA_LIMIT",
            Self::StockSku => "STOCK_SKU",
        }
    }
}
/// Resource ordering matches database byte collation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Resource {
    /// Balance dimension.
    pub scope_kind: ScopeKind,
    /// Location or cash desk.
    pub warehouse_id: PrefixedUlid,
    /// Stock variant, currency account or quota.
    pub item_variant_id: PrefixedUlid,
}
/// Refuse fractional micro units and out-of-range quantities.
pub fn exact_micro(q: QtyScaled11) -> Result<QtyMicro, ProblemDetails> {
    let divisor = QtyScaled11::SCALE / i128::from(QtyMicro::SCALE);
    if q.raw() % divisor != 0 {
        return Err(invalid(
            "quantity is not exactly representable in micro units",
        ));
    }
    i64::try_from(q.raw() / divisor)
        .map(QtyMicro)
        .map_err(|_| invalid("quantity exceeds i64"))
}
pub(crate) fn invalid(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail)
}
/// Merge repeated resources and establish a common lock order before any probes.
pub fn aggregate(
    deltas: impl IntoIterator<Item = (Resource, QtyMicro)>,
) -> Result<Vec<(Resource, i64)>, ProblemDetails> {
    let mut keys = BTreeMap::<Resource, i128>::new();
    for (key, qty) in deltas {
        let sum = keys.entry(key).or_default();
        *sum = sum
            .checked_add(i128::from(qty.raw()))
            .ok_or_else(|| invalid("balance overflow"))?;
    }
    keys.into_iter()
        .filter(|(_, sum)| *sum != 0)
        .map(|(key, sum)| {
            Ok((
                key,
                i64::try_from(sum).map_err(|_| invalid("resource quantity exceeds i64"))?,
            ))
        })
        .collect()
}
/// First stripe probed for an expense.
pub fn probe_slot(command_key: &str, key: &Resource) -> usize {
    let bytes = format!(
        "{}:{}:{}:{}",
        command_key,
        key.scope_kind.key(),
        key.warehouse_id,
        key.item_variant_id
    );
    (twox_hash::XxHash3_64::oneshot(bytes.as_bytes()) as usize) & (SLOT_COUNT - 1)
}
/// Return the resulting stripes after locking all stripes in ascending order.
pub fn distribute(
    slots: [i64; SLOT_COUNT],
    delta: i64,
) -> Result<[i64; SLOT_COUNT], ProblemDetails> {
    if slots.iter().any(|v| *v < 0) {
        return Err(invalid("negative persisted stripe"));
    }
    let mut next = slots;
    if delta >= 0 {
        let width = SLOT_COUNT as i64;
        for (i, v) in next.iter_mut().enumerate() {
            *v = v
                .checked_add(delta / width + i64::from((i as i64) < delta % width))
                .ok_or_else(|| invalid("stripe overflow"))?;
        }
    } else {
        let mut need = -i128::from(delta);
        for v in &mut next {
            let take = i128::from(*v).min(need);
            *v -= take as i64;
            need -= take;
        }
        if need != 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.insufficient_stock",
                "Insufficient available balance",
            )
            .with_status(409));
        }
    }
    Ok(next)
}

/// Validated input for an accumulation register movement.
pub struct Movement {
    /// Ordered resource key.
    pub resource: Resource,
    /// Signed stock or cash movement.
    pub delta: QtyMicro,
    /// Signed monetary amount.
    pub amount: i64,
}
