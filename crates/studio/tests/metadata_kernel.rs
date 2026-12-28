//! Metadata vocabulary compatibility.
use aifina_studio::domain::metadata_kernel::{PRIMITIVES, Primitive};
#[test]
fn six_distinct_primitives_include_the_balance_guard() {
    assert_eq!(PRIMITIVES.len(), 6);
    for (i, p) in PRIMITIVES.iter().enumerate() {
        assert!(!PRIMITIVES[..i].contains(p));
    }
    assert!(PRIMITIVES.contains(&Primitive::BalanceGuard));
}
