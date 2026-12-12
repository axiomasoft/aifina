use super::*;

#[test]
fn legal_evidence_catalog_validates_dates_and_party_scope() -> Result<(), Box<dyn std::error::Error>>
{
    let catalog = catalog::ToolCatalog::canonical()?;
    let search = catalog
        .get("aifina_skd_close_search_legal_rag_r0")
        .ok_or("missing 124")?;
    assert_eq!(search.ability, "tax.register.read");
    for q in [
        json!({"query":"act"}),
        json!({"query":"act","economic_date":"2026-02-29"}),
        json!({"query":"act","economic_date":"2026-03-01","knowledge_date":"tomorrow"}),
    ] {
        assert!(search.validate_arguments(&q).is_err());
    }
    for name in [
        "aifina_edo_check_counterparty_54_1",
        "aifina_federation_check_counterparty_compliance_54_1",
    ] {
        let t = catalog.get(name).ok_or("missing counterparty tool")?;
        assert!(t.annotations.read_only_hint);
        assert_eq!(t.ability, "org.party.read");
        assert!(
            t.validate_arguments(&json!({"party_id":aifina_core::OrgId::generate()}))
                .is_err()
        );
    }
    Ok(())
}
