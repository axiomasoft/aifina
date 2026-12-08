use super::*;
const FIXTURE: &str = include_str!("../../../aifina-testkit/fixtures/primary_document/create.json");
#[tokio::test]
async fn primary_doc_http_post_read_and_render() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.register_bearer_session("operator", session);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str()),
    )?;
    tx.commit()?;
    let create: Value = serde_json::from_str(FIXTURE)?;
    let root = "/api/v1/docs/primary";
    let path = format!(
        "{root}/{}",
        create["document"]["header"]["id"].as_str().ok_or("id")?
    );
    let (status, bytes) =
        call_with_key(&f.app, root, Some(&create), "", "primary-draft-test").await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    let post: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/post.json"
    ))?;
    let send = || call_with_key(&f.app, &path, None, "", "primary-query-test");
    let (status, bytes) = call_with_key(
        &f.app,
        &format!("{path}/post"),
        Some(&post),
        "",
        "primary-post-test",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    for _ in 0..2 {
        let (status, bytes) = send().await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
        assert_eq!(
            canonicalize_jcs_bytes(&serde_json::from_slice::<Value>(&bytes)?["data"])?,
            canonicalize_jcs_bytes(&create["document"])?
        );
    }
    let tx = f.host.begin_immediate_write().await?;
    let row:(i64,i64,String)=tx.conn()?.query_row("SELECT m.qty_micro,m.amount_minor,h.status FROM accum_generic_movement m JOIN doc_header h ON h.org_id=m.org_id AND h.id=m.recorder_doc_id WHERE m.org_id=?1",[f.org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(row, (2_000_000, 12_200, "POSTED".into()));
    tx.commit()?;
    let render = format!("{path}/render-pdf");
    let stamp = json!({"stampMode":{"mode":"facsimile","signer_name":"A","signer_title":"B"}});
    let (status, raw) =
        call_with_key(&f.app, &render, Some(&stamp), "", "primary-facsimile-test").await?;
    assert_eq!(status, 422);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.render.facsimile_forbidden_on_statutory_doc"
    );
    let (status, pdf) =
        call_with_key(&f.app, &render, Some(&json!({})), "", "primary-render-test").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&pdf));
    assert!(pdf.starts_with(b"%PDF-"));
    Ok(())
}
