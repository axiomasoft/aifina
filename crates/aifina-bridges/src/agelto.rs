//! Private producer vocabulary.
pub(super) fn matches(schema: &str, event: &str, kind: &str) -> bool {
    schema == "agelto.igk_contract.v1"
        && matches!(
            (event, kind),
            ("agelto.bid_security.locked.v1", "BID_SECURITY_LOCKED")
                | ("agelto.contract.awarded.v1", "CONTRACT_AWARDED")
                | ("agelto.eis_acceptance.signed.v1", "EIS_ACCEPTANCE_SIGNED")
        )
}
