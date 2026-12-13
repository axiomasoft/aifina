//! Shared delivery schedule. Host adapters supply real command, read, writer and custody ports.
use aifina_core::{OrgId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};
use aifina_ports::{
    edo::{EdoBoxId, EdoProviderPort, EdoSyncCursor},
    *,
};
use aifina_store_sqlite::engines::{
    edo_commands::{Change, EdoWorkStore},
    edo_sync_worker::EdoRuntime,
};
use aifina_testkit::{document_scenario::Call, edo_delivery_scenario::*};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use tokio::sync::Barrier;
#[path = "edo_delivery/operator.rs"]
mod operator;
use operator::{Cut, Operator};

pub(super) struct Ports<'a> {
    pub ctx: &'a TenantCtx,
    pub bus: &'a dyn CommandBus,
    pub store: &'a dyn EdoWorkStore,
    pub cas: &'a dyn FileCustodyPort,
    pub root: &'a Path,
}
pub(super) struct ReceiptSchema;
impl XsdValidator for ReceiptSchema {
    fn validate(&self, xml: &[u8], schema: &str) -> Result<XsdValidationReport, ProblemDetails> {
        assert_eq!(schema, "ON_UNIVSOOB_1_997_00_05_01_01");
        assert!(xml.windows(4).any(|s| s == b"1999"));
        Ok(XsdValidationReport {
            schema_id: schema.into(),
            valid: true,
            engine: "fixture".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}
impl Ports<'_> {
    fn runtime(&self, operator: Arc<Operator>) -> Res<EdoRuntime> {
        self.mailbox(operator, "box")
    }
    fn mailbox(&self, operator: Arc<Operator>, name: &str) -> Res<EdoRuntime> {
        let inn = if name == "serial" { "88" } else { "77" };
        let cursors = [
            json!({"afterIndexKey":""}),
            json!({"dateTimeFromUtc":"2026-01-01T00:00:00Z","lastDocumentId":"","lastEventId":"","ourOrg":{"inn":inn,"kpp":"01","branchCode":"B"}}),
            json!(""),
            json!(""),
        ];
        let boxes=OPS.into_iter().zip(cursors).map(|(op,c)|json!({
            "orgId":self.ctx.org_id,"mailbox":{"operatorCode":op,"boxId":name},"pin":"1".repeat(64),
            "endpoint":"https://operator.test","initialCursor":c.to_string(),"spool":self.root
        })).collect::<Vec<_>>();
        Ok(EdoRuntime {
            mailboxes: serde_json::from_value(json!(boxes))?,
            validator: Arc::new(ReceiptSchema),
            egress: operator,
        })
    }
    // Run the same first group serially in a separate mailbox with the
    // original ZIP. The operator event ID is visible only on the provider port.
    async fn serial(&self) -> Res {
        let dir = self.root.join(self.ctx.org_id.as_str());
        let target = dir.join(hex::encode("serial")).join("in");
        std::fs::create_dir_all(&target)?;
        std::fs::copy(dir.join("626f78/in/000.zip"), target.join("000.zip"))?;
        let rt = self.mailbox(
            Arc::new(Operator {
                inn: "88",
                ..Operator::new(0)
            }),
            "serial",
        )?;
        for (op, config) in OPS.into_iter().zip(&rt.mailboxes) {
            let mut call = sync(op, 126);
            call.body["boxId"] = json!("serial");
            stage(self.bus, self.ctx, &call, false).await?;
            self.run(&rt, &call, self.cas).await?;
            let worker = aifina_store_sqlite::engines::edo_sync_worker::EdoSyncWorker {
                ctx: self.ctx,
                custody: self.cas,
                config,
                egress: rt.egress.as_ref(),
                validator: rt.validator.as_ref(),
                now: "2026-01-01T00:05:00Z".parse()?,
                legacy_receipt: None,
                evidence: None,
            };
            let cursor = EdoSyncCursor {
                cursor_token: config.initial_cursor.clone(),
                overlap_window_seconds: 60,
            };
            let page = worker
                .pull_new_events(&self.ctx.org_id, &EdoBoxId("serial".into()), &cursor, 250)
                .await?;
            let actual = page
                .events
                .iter()
                .map(|e| format!("{}|{}|{}", e.event_id, e.message_id, e.entity_id))
                .collect::<Vec<_>>();
            let expected: &[&str] = match op {
                "DIADOC" => &[
                    "event-bad|d0|bad",
                    "event-next1|d0|next1",
                    "event-next2|d0|next2",
                    "event-next3|d0|next3",
                    "event-next4|d0|next4",
                    "event-next5|d0|next5",
                    "event-next6|d0|next6",
                    "event-next7|d0|next7",
                    "event-next8|d0|next8",
                    "event-next9|d0|next9",
                    "event-title0|d0|title0",
                ],
                "SABY" => &["event0|s0|a0"],
                "GIS_EPD" => &["t0|g0|t0"],
                _ => &[
                    "cmd_01J00000000000000000000000|cmd_01J00000000000000000000000|cmd_01J00000000000000000000000",
                ],
            };
            assert_eq!(actual, expected);
            let e = worker
                .pull_new_events(&self.ctx.org_id, &EdoBoxId("box".into()), &cursor, 0)
                .await
                .expect_err("foreign mailbox before limit");
            assert_eq!(
                (e.status, e.code.as_str()),
                (403, "aifina.authz.access_denied")
            );
        }
        Ok(())
    }
    async fn run(
        &self,
        runtime: &EdoRuntime,
        c: &Call,
        cas: &dyn FileCustodyPort,
    ) -> Result<(), ProblemDetails> {
        runtime
            .deliver(
                self.ctx,
                &c.idempotency,
                self.store,
                cas,
                "2026-01-01T00:05:00Z".parse().expect("fixed time"),
            )
            .await
    }
    async fn race(&self, op: &Arc<Operator>, a: &Call, b: &Call) -> Res {
        let rt = self.runtime(op.clone())?;
        let (left, right) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(self.run(&rt, a, self.cas), self.run(&rt, b, self.cas))
        })
        .await?;
        if a.idempotency == b.idempotency {
            left?;
            right?;
        } else {
            let (err, retry) = match (left, right) {
                (Ok(()), Err(e)) => (e, b),
                (Err(e), Ok(())) => (e, a),
                pair => return Err(format!("expected one stale cursor: {pair:?}").into()),
            };
            assert_eq!(
                (err.status, err.code.as_str()),
                (409, "aifina.edo.cursor_changed")
            );
            self.run(&self.runtime(Arc::new(Operator::new(0)))?, retry, self.cas)
                .await?;
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Suite {
    first: Option<(String, String)>,
    reply: Option<(Call, String, String)>,
    log: Log,
    remote: Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
    last: std::collections::BTreeMap<&'static str, (String, String)>,
    pickup: Option<Vec<u8>>,
}
impl Suite {
    pub(super) async fn step(
        &mut self,
        step: usize,
        h: Ports<'_>,
        query: impl AsyncFn(&str, Value) -> Result<Value, String>,
        rows: impl AsyncFn(&'static str) -> Res<Vec<String>>,
    ) -> Res {
        let org = &h.ctx.org_id;
        let call = sync("SABY", 0);
        let fresh = || {
            Arc::new(Operator {
                effects: self.remote.clone(),
                ..Operator::new(0)
            })
        };
        let race = || {
            Arc::new(Operator {
                race: Some(Barrier::new(2)),
                effects: self.remote.clone(),
                ..Operator::new(0)
            })
        };
        if step <= 3 {
            let receipt = stage(h.bus, h.ctx, &call, step != 0).await?;
            if step == 0 {
                self.first = Some(receipt);
            } else {
                assert_eq!(Some(&receipt), self.first.as_ref());
            }
            assert!(
                h.store
                    .apply(h.ctx, &call.idempotency, Change::Load)
                    .await?
                    .is_some()
            );
            if step == 1 {
                for pointer in ["/Файл", "/Подпись/0/Файл"] {
                    let rt = h.runtime(Arc::new(Operator {
                        missing: Some(pointer),
                        ..Operator::new(0)
                    }))?;
                    let e = h.run(&rt, &call, h.cas).await.expect_err("missing file");
                    assert_eq!((e.status, e.code.as_str()), (502, "aifina.edo.upstream"));
                }
            }
            if step < 3 {
                let cut = Cut(h.cas, usize::from(step == 0).into());
                let cas = if step == 2 { h.cas } else { &cut };
                let e = h
                    .run(&h.runtime(fresh())?, &call, cas)
                    .await
                    .expect_err("interrupted");
                let expected = if step == 2 {
                    (500, "aifina.tax.storage_error")
                } else {
                    (503, "aifina.storage.unavailable")
                };
                assert_eq!((e.status, e.code.as_str()), expected, "{e}");
                assert!(rows(ROWS).await?.is_empty());
                assert!(rows(CURSORS).await?.is_empty());
                assert_eq!(rows(PENDING).await?, [call.idempotency]);
                return Ok(());
            }
            h.run(&h.runtime(fresh())?, &call, h.cas).await?;
            self.log.record(0, archive(h.root, org, 0)?);
            let a = sync("DIADOC", 0);
            let b = sync("DIADOC", 125);
            for c in [&a, &b] {
                stage(h.bus, h.ctx, c, false).await?;
            }
            h.race(&race(), &a, &b).await?;
            for c in [
                sync("GIS_EPD", 0),
                sync("OFFLINE_ZIP", 0),
                sync("OFFLINE_ZIP", 125),
            ] {
                stage(h.bus, h.ctx, &c, false).await?;
                h.run(&h.runtime(fresh())?, &c, h.cas).await?;
            }
            let listing = query("edo.envelopes", json!({})).await?;
            let items = listing.as_array().ok_or("projection")?;
            assert_eq!(items.iter().filter(|r| r["box_id"] == "box").count(), 14);
            let title = items
                .iter()
                .find(|r| r["entity_id"] == "title0")
                .ok_or("title0")?;
            let mut pair = vec![];
            for (key, bytes) in [("legacy", b"<legacy/>".as_slice()), ("signature", b"cms")] {
                let r = h
                    .cas
                    .put_immutable_blob(org, bytes, "application/octet-stream", key)
                    .await?;
                assert_eq!(r.blob_ref.0, reference(bytes));
                pair.push(r.blob_ref);
            }
            let c = Call::new(
                "edo.envelope.universal_message",
                "legacy",
                json!({"envelopeId":title["id"],"code":"US1999","legacyReceipt":pair}),
            );
            let (receipt, id) = stage(h.bus, h.ctx, &c, false).await?;
            let op = fresh();
            let e = h
                .run(&h.runtime(op.clone())?, &c, h.cas)
                .await
                .expect_err("lost response");
            assert_eq!((e.status, e.code.as_str()), (504, "operator.timeout"));
            assert_eq!(rows(PENDING).await?, [c.idempotency.as_str()]);
            let posts = op.posts.lock().expect("requests");
            assert_eq!(posts.as_slice(), [id.as_str()]);
            assert_eq!(self.remote.lock().expect("remote").len(), 1);
            self.reply = Some((c, receipt, id));
        } else {
            let (c, receipt, id) = self.reply.as_ref().ok_or("missing receipt")?;
            let replay = stage(h.bus, h.ctx, c, true).await?;
            assert_eq!((&replay.0, &replay.1), (receipt, id));
            if step == 4 {
                let op = race();
                h.race(&op, c, c).await?;
                let posts = op.posts.lock().expect("requests");
                assert_eq!(posts.as_slice(), [id.as_str(), id.as_str()]);
                assert_eq!(self.remote.lock().expect("remote").len(), 1);
            } else {
                let op = fresh();
                h.run(&h.runtime(op.clone())?, c, h.cas).await?;
                assert!(op.posts.lock().expect("requests").is_empty());
            }
            if step != 6 {
                assert!(rows(PENDING).await?.is_empty());
            }
        }
        if step == 4 {
            h.serial().await?;
            assert_eq!(rows(SERIAL_ROWS).await?, rows(ROWS).await?);
            let mut expected = cursors(0);
            expected[3] = expected[3].replace(r#""inn":"77""#, r#""inn":"88""#);
            assert_eq!(rows(SERIAL_CURSORS).await?, expected);
        }
        if step == 5 {
            for n in 1..124 {
                self.log.record(n, archive(h.root, org, n)?);
                let rt = h.runtime(Arc::new(Operator::new(n)))?;
                for op in OPS {
                    let c = sync(op, n);
                    stage(h.bus, h.ctx, &c, false).await?;
                    h.run(&rt, &c, h.cas).await?;
                }
                assert_eq!(rows(CURSORS).await?, cursors(n));
            }
        }
        if matches!(step, 5 | 6) {
            let rt = h.runtime(Arc::new(Operator::new(124)))?;
            if step == 5 {
                self.pickup = Some(archive(h.root, org, 124)?);
            } else {
                self.log
                    .record(124, self.pickup.take().ok_or("ZIP fixture")?);
            }
            for op in OPS {
                let call = sync(op, 124);
                let receipt = stage(h.bus, h.ctx, &call, step == 6).await?;
                if step == 5 {
                    self.last.insert(op, receipt);
                    let cut = Cut(h.cas, usize::from(op != "SABY").into());
                    let e = h
                        .run(&rt, &call, &cut)
                        .await
                        .expect_err("custody cut after checkpoint");
                    assert_eq!(
                        (e.status, e.code.as_str()),
                        (503, "aifina.storage.unavailable")
                    );
                } else {
                    assert_eq!(self.last.get(op), Some(&receipt));
                    h.run(&rt, &call, h.cas).await?;
                }
            }
            assert_eq!(rows(PENDING).await?.len(), if step == 5 { 4 } else { 0 });
        }
        if step == 7 {
            let last = sync("OFFLINE_ZIP", 124);
            assert_eq!(
                stage(h.bus, h.ctx, &last, true).await?,
                self.last["OFFLINE_ZIP"]
            );
            h.run(&h.runtime(fresh())?, &last, h.cas).await?;
            // Fresh commands must also tolerate the last provider page and spool reappearing.
            let repeat = h.runtime(Arc::new(Operator::new(124)))?;
            for op in ["GIS_EPD", "OFFLINE_ZIP"] {
                let call = sync(op, 127);
                stage(h.bus, h.ctx, &call, false).await?;
                h.run(&repeat, &call, h.cas).await?;
            }
            assert!(rows(PENDING).await?.is_empty());
        }
        assert_eq!(
            rows(CURSORS).await?,
            cursors(match step {
                5 => 123,
                6 | 7 => 124,
                _ => 0,
            })
        );
        let effects = rows(LEGACY).await?;
        assert_eq!(effects.len(), 1);
        let effect: Value = serde_json::from_str(&effects[0])?;
        assert_eq!(
            effect["legacy_receipt"],
            json!([reference(b"<legacy/>"), reference(b"cms")])
        );
        for bytes in [b"<legacy/>".as_slice(), b"cms"] {
            assert_eq!(
                h.cas
                    .get_blob_stream(org, &CustodyBlobRef(reference(bytes)), None, None)
                    .await?,
                bytes
            );
        }
        self.log.verify(&rows(ROWS).await?, h.cas, org).await
    }
}
