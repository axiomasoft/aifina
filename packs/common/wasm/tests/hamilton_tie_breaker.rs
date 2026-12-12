//! Appendix 5 orders equal remainders by weight before the headquarters key.
#![forbid(unsafe_code)]

use aifina_pack_common_wasm::math::allocate_keyed_i64;

#[test]
fn larger_weight_beats_head_office_on_equal_remainders() {
    assert_eq!(
        allocate_keyed_i64(2, &[("0:770101001", 1), ("1:780101001", 3)]),
        Ok(vec![("0:770101001".into(), 0), ("1:780101001".into(), 2)])
    );
}
