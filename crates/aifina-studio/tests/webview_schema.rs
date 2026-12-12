//! Exercise the facade's actual Studio schema and named-slot composition.
use aifina_studio::domain::schema_builder::{Contribution, FormSchema};
use serde_json::{Value, json};

const EXT: &str = "ext_01J00000000000000000000051";
const SLOT: &str = "doc.preview.tabs";

fn compose(
    extension: &str,
    resource: &str,
    height: i32,
    slot: &str,
) -> Result<Vec<u8>, aifina_core::ProblemDetails> {
    let nodes = json!([{
        "id":"widget","component":"AfWebViewSlot","extensionId":extension,
        "resourceUri":resource,"minHeightPx":height
    }]);
    let contribution = Contribution::new(
        EXT.into(),
        0,
        slot.into(),
        &aifina_core::canonicalize_jcs_bytes(&nodes).map_err(aifina_studio::domain::invalid)?,
    )?;
    FormSchema::new(
        "docs.preview",
        "cst_01J00000000000000000000052"
            .parse()
            .map_err(aifina_studio::domain::invalid)?,
        "docs.preview",
    )
    .title("Preview")
    .slot(SLOT)
    .compose(vec![contribution])
}

#[test]
fn shared_schema_binds_webview_to_declared_section() {
    for (resource, height, expected) in [
        (
            "ui://widget/main",
            120,
            json!({"id":"widget","component":"AfWebViewSlot",
            "extensionId":"ext_01J00000000000000000000051","resourceUri":"ui://widget/main","minHeightPx":120}),
        ),
        (
            "axioma-ext://widget/view.html",
            2400,
            json!({"id":"widget","component":"AfWebViewSlot",
            "extensionId":"ext_01J00000000000000000000051","resourceUri":"axioma-ext://widget/view.html","minHeightPx":2400}),
        ),
    ] {
        let bytes = compose(EXT, resource, height, SLOT).unwrap();
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            doc["root"]["children"],
            json!([{"id":"slot_0","component":"AfSection",
            "title":"doc.preview.tabs","children":[expected]}])
        );
    }
}

#[test]
fn invalid_slot_bindings_fail_before_rendering() {
    for (extension, resource, height, slot) in [
        (
            "org_01J00000000000000000000051",
            "ui://widget/main",
            120,
            SLOT,
        ),
        (
            "ext_81J00000000000000000000051",
            "ui://widget/main",
            120,
            SLOT,
        ),
        (
            "ext_01I00000000000000000000051",
            "ui://widget/main",
            120,
            SLOT,
        ),
        ("ext_", "ui://widget/main", 120, SLOT),
        (EXT, "https://widget/main", 120, SLOT),
        (EXT, "file:///widget/main", 120, SLOT),
        (EXT, "ui://", 120, SLOT),
        (EXT, "ui://widget/main#fragment", 120, SLOT),
        (EXT, "ui://widget/main", 119, SLOT),
        (EXT, "ui://widget/main", 2401, SLOT),
        (EXT, "ui://widget/main", 120, "doc.other.tabs"),
    ] {
        let problem = compose(extension, resource, height, slot).unwrap_err();
        assert_eq!(problem.status, 400);
        assert_eq!(problem.code, "axioma.validation.invalid_payload");
        assert_eq!(
            problem.problem_type,
            "urn:axioma:problem:validation:invalid-payload"
        );
    }
}
