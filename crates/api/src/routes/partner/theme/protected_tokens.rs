use super::*;

#[tokio::test]
async fn owner_theme_write_rejects_protected_paths() -> Result<(), Box<dyn std::error::Error>> {
    let request = || json!({"partnerFirmId":"prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0","brandName":"Atlas","primaryHex":"#113399"});
    for key in [
        "ax.color.accounting.red_storno",
        "ax.color.accounting.red_storno.fg",
        "ax.color.status.danger",
        "ax.color.accounting.debit",
        "ax.color.accounting.credit",
        "ax.color.tax.urgent",
        "ax.color.accounting.red_storno.$root",
    ] {
        let mut body = request();
        body["tokens"][key] = json!("#FFFFFF");
        let response = compile_theme(&serde_json::from_value(body)?)
            .err()
            .ok_or("override accepted")?;
        assert_eq!(response.status(), 422);
        let bytes = axum::body::to_bytes(response.into_body(), 4096).await?;
        let problem: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(problem["code"], "axioma.validation.invalid_payload");
        assert_eq!(problem["status"], 422);
    }
    let compiled =
        compile_theme(&serde_json::from_value(request())?).map_err(|_| "legacy write")?;
    let doc: Value = serde_json::from_str(&compiled.dtcg_brand_tokens_jcs)?;
    let red = &doc["ax"]["color"]["accounting"]["red_storno"];
    assert_eq!(red["$root"]["$value"], "#D40C1A");
    assert_eq!(red["fg"]["$extensions"]["ax.dark"], "#FF9892");
    assert_eq!(red["$value"]["css"], "oklch(0.5500 0.2200 27.00)");
    Ok(())
}
