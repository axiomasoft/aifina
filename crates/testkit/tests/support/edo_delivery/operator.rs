use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Barrier;

/// Synchronize inside the provider, so both consumers must have released their writers.
pub(super) struct Operator {
    pub n: usize,
    pub inn: &'static str,
    pub race: Option<Barrier>,
    pub effects: Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
    pub posts: std::sync::Mutex<Vec<String>>,
    pub missing: Option<&'static str>,
}

impl Operator {
    pub(super) fn new(n: usize) -> Self {
        Self {
            n,
            inn: "77",
            race: None,
            effects: Default::default(),
            posts: Default::default(),
            missing: None,
        }
    }
}
impl EgressPort for Operator {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let n = self.n;
            let path = r
                .target_uri
                .strip_prefix("https://operator.test")
                .expect("pinned host");
            assert_eq!(r.tls_pin_sha256.as_deref(), Some("1".repeat(64).as_str()));
            let mut reply = EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: vec![],
            };
            let body = match path.split('?').next().expect("path") {
                "/V8/GetNewEvents" => {
                    if let Some(b) = &self.race {
                        b.wait().await;
                    }
                    let mut ids = Vec::new();
                    if n == 0 {
                        ids.push("bad".to_string());
                        ids.extend((1..10).map(|i| format!("next{i}")));
                    }
                    ids.push(format!("title{n}"));
                    let rows=ids.into_iter().map(|id|json!({"IndexKey":if id.starts_with("title"){format!("k{n}")}else{id.to_string()},"EventId":format!("event-{id}"),
                        "Message":{"MessageId":format!("d{n}"),"FromBoxId":"sender","Entities":[{"EntityId":id}]}})).collect::<Vec<_>>();
                    json!({"Events":rows})
                }
                "/V4/GetEntityContent" => {
                    let id = path.split_once("entityId=").expect("attachment").1;
                    if id == "bad" {
                        reply.status_code = 410;
                        reply
                            .headers
                            .insert("X-Diadoc-ErrorCode".into(), "Quarantine".into());
                    } else {
                        reply.body_bytes = format!("file-{id}").into_bytes();
                    }
                    return Ok(reply);
                }
                "/service/" => {
                    let req: Value = serde_json::from_slice(r.body_bytes.as_deref().expect("rpc"))
                        .expect("JSON");
                    let filter = &req["params"]["Фильтр"];
                    let (time, doc, event) = if n == 0 {
                        (
                            "01.01.2026 00.00.00".to_owned(),
                            String::new(),
                            String::new(),
                        )
                    } else {
                        (
                            format!("01.01.2026 00.{:02}.{:02}", 1 + (n - 1) / 60, (n - 1) % 60),
                            format!("s{}", n - 1),
                            format!("event{}", n - 1),
                        )
                    };
                    assert_eq!(filter["ДатаВремяС"], time);
                    assert_eq!(filter["ИдентификаторДокумента"], doc);
                    assert_eq!(filter["ИдентификаторСобытия"], event);
                    assert_eq!(
                        filter["НашаОрганизация"],
                        json!({"СвЮЛ":{"ИНН":self.inn,"КПП":"01","КодФилиала":"B"}})
                    );
                    let mut attachment = json!({"Идентификатор":format!("a{n}"),"Файл":{"Ссылка":"/xml"},"Подпись":[{"Файл":{"Ссылка":"/sig"}}]});
                    if let Some(pointer) = self.missing {
                        *attachment.pointer_mut(pointer).expect("fixture") = Value::Null;
                    }
                    let mut events = vec![
                        json!({"Идентификатор":format!("event{n}"),"ДатаВремя":time,"Вложение":[attachment]}),
                    ];
                    if n > 0 && n % 3 == 1 {
                        // Duplicate at the exact inclusive lower bound of the overlap.
                        events.push(json!({"Идентификатор":format!("event{n}"),"ДатаВремя":time,"Вложение":[
                            {"Идентификатор":format!("a{n}"),"Файл":{"Ссылка":"/xml"},"Подпись":[{"Файл":{"Ссылка":"/sig"}}]}
                        ]}));
                    }
                    json!({"id":"changes","result":{"ДатаВремяПо":format!("01.01.2026 00.{:02}.{:02}",2+n/60,n%60),
                        "Документ":[{"Идентификатор":format!("s{n}"),"Контрагент":{"СвЮЛ":{"ИНН":"123"}},
                        "Событие":events}],
                        "Навигация":{"ЕстьЕще":"Нет"}}})
                }
                "/xml" | "/sig" => {
                    reply.body_bytes = format!("{}-{n}", &path[1..]).into_bytes();
                    return Ok(reply);
                }
                "/titles" => {
                    let number = n % 6 + 1;
                    json!({"titles":[{"title":format!("T{number}"),"entityId":format!("t{n}"),"messageId":format!("g{n}"),
                        "participant":"sender","content":STANDARD.encode(format!("<T{number}/>"))}],
                        "nextCursor":{"cursorToken":format!("g{n}"),"overlapWindowSeconds":60},"hasMore":false})
                }
                "/V4/PostMessagePatch" => {
                    let patch: Value =
                        serde_json::from_slice(r.body_bytes.as_deref().expect("post"))
                            .expect("JSON");
                    assert_eq!(patch["MessageId"], "d0");
                    assert_eq!(
                        patch["Receipts"],
                        json!([{"ParentEntityId":"title0","SignedContent":{"Content":"PGxlZ2FjeS8+","Signature":"Y21z"}}])
                    );
                    let id = path
                        .strip_prefix("/V4/PostMessagePatch?operationId=")
                        .expect("operation");
                    let bytes = r.body_bytes.as_deref().expect("wire");
                    assert_eq!(canonicalize_jcs_bytes(&patch).expect("patch"), bytes);
                    assert_eq!(patch["UniversalMessages"][0]["ParentEntityId"], "title0");
                    {
                        let mut effects = self.effects.lock().expect("remote effects");
                        let stored = effects.entry(id.into()).or_insert_with(|| bytes.to_vec());
                        assert_eq!(
                            stored, bytes,
                            "operation key reused with different wire bytes"
                        );
                    }
                    self.posts.lock().expect("posts").push(id.to_owned());
                    if let Some(b) = &self.race {
                        b.wait().await;
                    } else {
                        return Err(
                            ProblemDetails::from_code("operator.timeout", "response lost")
                                .with_status(504),
                        );
                    }
                    json!({"MessageId":"accepted","Entities":[{"EntityId":"reply"}]})
                }
                _ => return Err(ProblemDetails::from_code("unexpected", "unknown request")),
            };
            reply.body_bytes = canonicalize_jcs_bytes(&body).expect("canonical response");
            Ok(reply)
        })
    }
}

/// Fail a single custody write. Completed writes go to the host's immutable CAS.
pub(super) struct Cut<'a>(pub &'a dyn FileCustodyPort, pub AtomicUsize);
impl FileCustodyPort for Cut<'_> {
    fn put_immutable_blob<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a [u8],
        t: &'a str,
        k: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        if self.1.fetch_add(1, Ordering::SeqCst) == 1 {
            return Box::pin(async {
                Err(
                    ProblemDetails::from_code("aifina.storage.unavailable", "custody offline")
                        .with_status(503),
                )
            });
        }
        self.0.put_immutable_blob(o, b, t, k)
    }
    fn get_blob_stream<'a>(
        &'a self,
        o: &'a OrgId,
        r: &'a CustodyBlobRef,
        s: Option<u64>,
        e: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        self.0.get_blob_stream(o, r, s, e)
    }
    fn apply_retention_hold<'a>(
        &'a self,
        o: &'a OrgId,
        r: &'a CustodyBlobRef,
        m: CustodyHoldMode,
        t: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        self.0.apply_retention_hold(o, r, m, t)
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        o: &'a OrgId,
        r: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        self.0.verify_custody_integrity(o, r)
    }
    fn delete_blob<'a>(
        &'a self,
        o: &'a OrgId,
        r: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        self.0.delete_blob(o, r)
    }
}
