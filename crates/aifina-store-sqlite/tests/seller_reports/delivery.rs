use super::*;
use crate::engines::marketplaces::{Cabinet, Cursor, Intake, Profile};
use aifina_parser_sandbox::{
    SandboxedParserHost, resolve_parser_worker_binary, tabular_batch::WorkbookFormat,
};
use aifina_ports::{EgressPort, EgressRequest, EgressResponse, FileCustodyPort, SandboxQuota};
use aifina_render::xlsx_writer::{XlsxCell, write_xlsx_constant_memory};
use sha2::{Digest, Sha256};

pub(super) fn rejected<T>(r: Result<T>, status: u16) -> Test {
    let e = r.err().ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (status, "aifina.validation.invalid_payload"),
        "{e:?}"
    );
    Ok(())
}

pub(super) fn statement(f: &Fixture, entry: &str, minor: i64, payer: &str) -> Test<PrefixedUlid> {
    let db = f.writer.0.lock().map_err(invalid)?;
    let org = f.ctx.org_id.as_str();
    let row = PrefixedUlid::generate("bnk")?;
    db.execute_batch(&format!("INSERT OR IGNORE INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','bnk_01J00000000000000000000001','bank','vault:bank');
        INSERT OR IGNORE INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','acc_01J00000000000000000000001','bnk_01J00000000000000000000001','00000000000000000000','000000000','RUB');
        INSERT OR IGNORE INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','imp_01J00000000000000000000001','acc_01J00000000000000000000001','{}','{DAY}','{DAY}')","a".repeat(64)))?;
    db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,journal_entry_id,counterparty_name,counterparty_inn,purpose)
        VALUES(?1,?2,'acc_01J00000000000000000000001','imp_01J00000000000000000000001',?3,?4,'RUB',1,0,?5,0,?2,'POSTED_SETTLED',?6,'Seller',?7,'Payout')",params![org,row.as_str(),DAY,minor,jcs_sha256_hex(&row)?,entry,payer])?;
    Ok(row)
}

#[tokio::test]
async fn transferred_saturday_and_two_settled_credits() -> Test {
    let f = Fixture::new()?;
    f.stage(10000, 10000, "pending", true, false).await?;
    let basis = f.journal(false)?;
    f.write(POST, json!({"journalEntryId":basis})).await?;
    f.writer.0.lock().map_err(invalid)?.execute(
        "UPDATE mkt_seller_account SET calendar_jcs=?1",
        [r#"{"2026-03-07":true,"2026-03-09":false,"2026-03-12":false}"#],
    )?;
    let entry = f.journal_amount(true, 4000)?;
    let link = async |id: PrefixedUlid| f.write(PAYOUT, json!({"bankStatementRowId":id})).await;
    for (amt, payer, status) in [(4000, "other", 400), (4001, "12345", 422)] {
        rejected(link(statement(&f, &entry, amt, payer)?).await, status)?;
    }
    for (change, status) in [
        ("currency_code='USD'", 400),
        ("is_credit=FALSE", 400),
        ("booking_date='2026-03-07'", 422),
        ("journal_entry_id=NULL,status='PENDING_HOLD'", 400),
        ("journal_entry_id=NULL,status='EXPIRED_HOLD'", 400),
    ] {
        let id = statement(&f, &entry, 4000, "12345")?;
        f.writer.0.lock().map_err(invalid)?.execute(
            &format!("UPDATE bnk_statement_tx SET {change} WHERE id=?1"),
            [id.as_str()],
        )?;
        rejected(link(id).await, status)?;
    }
    let first = statement(&f, &entry, 4000, "12345")?;
    for _ in 0..2 {
        assert_eq!(
            link(first.clone()).await?["payout"]["settled"]["minor"],
            "4000"
        );
    }
    let transit = "PARTIAL_PAYOUT_IN_TRANSIT";
    let alert = "DISCREPANCY_ALERT";
    for (day, status) in [
        (7, transit),
        (9, transit),
        (15, transit),
        (16, transit),
        (17, alert),
    ] {
        let at = format!("2026-03-{day:02}T00:00:00Z").parse::<jiff::Timestamp>()?;
        let data = f
            .writer
            .with(|db| tax::query(db, &f.ctx, GET, &f.filter(), at.as_millisecond()))?
            .data;
        assert_eq!(data["payout"]["status"], status, "{day}");
        assert_eq!(
            data["payout"]["residual"],
            json!({"currency":"RUB","minor":"6000"})
        );
    }
    rejected(link(statement(&f, &entry, 4000, "12345")?).await, 409)?;
    for (amt, status, minor) in [(6000, "MATCHED_ZERO_DELTA", "0"), (1, alert, "-1")] {
        let id = f.journal_amount(true, amt)?;
        let result = link(statement(&f, &id, amt, "12345")?).await?;
        assert_eq!(result["payout"]["status"], status);
        assert_eq!(result["payout"]["residual"]["minor"], minor);
    }
    Ok(())
}

// Route the connector request to a loopback operator with a scripted response.
struct Endpoint<'a> {
    path: &'a str,
    bytes: &'a [u8],
    status: u16,
    calls: std::sync::atomic::AtomicUsize,
}
impl EgressPort for Endpoint<'_> {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse>> {
        Box::pin(async move {
            use tokio::{
                io::{AsyncReadExt, AsyncWriteExt},
                net::TcpListener,
            };
            assert!(r.target_uri.ends_with(self.path), "{}", r.target_uri);
            assert_eq!(r.headers["Idempotency-Key"].len(), 64);
            assert_eq!(r.tls_pin_sha256.as_deref(), Some("test-pin"));
            let body = r.body_bytes.as_deref().unwrap_or_default();
            if self.path.ends_with("by-day") {
                let data: Value = serde_json::from_slice(body).map_err(invalid)?;
                assert_eq!(data["last_id"], "");
            }
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let tcp = TcpListener::bind("127.0.0.1:0").await.map_err(invalid)?;
            let url = format!("http://{}/gateway", tcp.local_addr().map_err(invalid)?);
            let client = reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(invalid)?;
            let req = client
                .post(url)
                .header("Idempotency-Key", &r.headers["Idempotency-Key"])
                .body(body.to_vec());
            let respond = async {
                let (mut socket, _) = tcp.accept().await?;
                let mut packet = Vec::new();
                while !packet.ends_with(b"\r\n\r\n") {
                    packet.push(socket.read_u8().await?);
                }
                assert!(String::from_utf8_lossy(&packet).contains(&r.headers["Idempotency-Key"]));
                let mut data = vec![0; body.len()];
                socket.read_exact(&mut data).await?;
                assert_eq!(data, body);
                let header = format!(
                    "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    self.status,
                    self.bytes.len()
                );
                socket.write_all(header.as_bytes()).await?;
                socket.write_all(self.bytes).await
            };
            let (response, served) =
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(req.send(), respond)
                })
                .await
                .map_err(invalid)?;
            served.map_err(invalid)?;
            let response = response.map_err(invalid)?;
            Ok(EgressResponse {
                status_code: response.status().as_u16(),
                body_bytes: response.bytes().await.map_err(invalid)?.to_vec(),
                headers: Default::default(),
            })
        })
    }
}

fn workbook() -> Test<Vec<u8>> {
    let cells =
        ["1", "SALE", "1", "1.00", "sku", "order"].map(|v| XlsxCell::Text { value: v.into() });
    Ok(write_xlsx_constant_memory(
        "Sales",
        &[
            "rrdId",
            "operationType",
            "quantity",
            "forPay",
            "shopSku",
            "orderId",
        ]
        .map(str::to_string),
        &[cells.to_vec()],
        None,
    )?)
}

#[tokio::test]
async fn retained_workbooks_and_api_pages() -> Test {
    let sandbox = SandboxedParserHost::new(resolve_parser_worker_binary().ok_or("parser")?, None);
    let date = BusinessDate::parse(DAY)?;
    let period = DateRange::new(date, date)?;
    let now = jiff::Timestamp::from_millisecond(NOW)?;
    let xlsx = workbook()?;
    for (profile, tag, n) in [
        (Profile::Wb, "WB", 1),
        (Profile::Wb, "WB", 501),
        (Profile::Ozon, "OZ", 500),
        (
            Profile::Ym("7".into(), "9".into(), "goods-realization".into()),
            "YM",
            1,
        ),
    ] {
        let f = Fixture::new()?;
        f.writer
            .0
            .lock()
            .map_err(invalid)?
            .execute("UPDATE mkt_seller_account SET profile=?1", [tag])?;
        let mut cab = Cabinet {
            profile,
            org: f.ctx.org_id.clone(),
            id: f.cab.clone(),
            next_at: 0,
            tls_pin: "test-pin".into(),
            columns: Default::default(),
            operations: Default::default(),
        };
        let total = WireMoney::new(100 * n, CurrencyCode::RUB);
        let mut report = Report {
            id: "73".into(),
            dates: period,
            default_segment: Some("B2C_KVO26".into()),
            controls: Controls {
                for_pay: total,
                bank_payout: total,
            },
        };
        let rows:Vec<_>=(1..=n).map(|i|json!({"rrdId":i,"operationType":"SALE","quantity":1,"forPay":"1.00","accrualId":i,"postingNumber":"p","ozonSku":"sku","accrualTypeId":"SALE"})).collect();
        let (path, current, bytes) = match tag {
            "WB" => (
                "/detailed/73",
                Cursor::Rows("0".into(), 0),
                canonicalize_jcs_bytes(&rows)?,
            ),
            "OZ" => (
                "/accrual/by-day",
                Cursor::Rows("expired".into(), now.as_second()),
                canonicalize_jcs_bytes(&json!({"last_id":"","accruals":rows}))?,
            ),
            _ => (
                "/book",
                Cursor::Download("https://storage.yandexcloud.net/book".into()),
                xlsx.clone(),
            ),
        };
        let identities = (1..=n)
            .map(|i| match tag {
                "WB" => vec!["73".into(), "RUB".into(), i.to_string()],
                "OZ" => vec![
                    DAY.into(),
                    i.to_string(),
                    "p".into(),
                    "sku".into(),
                    "SALE".into(),
                ],
                _ => ["9", "Sales", "order", "sku", "SALE"]
                    .map(str::to_owned)
                    .to_vec(),
            })
            .collect();
        let mut source = SourcePage {
            custody_sha256: hex::encode(Sha256::digest(&bytes)),
            document_id: f.doc.clone(),
            period,
            payout_due_on: date,
            identities,
            previous_next_cursor: None,
            retention_code: None,
        };
        let mut step = async |source: &SourcePage,
                              gateway: &Endpoint<'_>,
                              cursor: &Cursor,
                              manual: bool,
                              delay: i64| {
            let bus = SourcePageBus {
                writer: &f.writer,
                custody: &f.cas,
                signer: &f.key,
                source,
            };
            let intake = Intake {
                bus: &bus,
                custody: &f.cas,
                egress: gateway,
                sandbox: &sandbox,
                quota: &SandboxQuota::default_spreadsheet(),
            };
            let at = jiff::Timestamp::from_second(now.as_second() + delay).map_err(invalid)?;
            let file = manual.then_some((WorkbookFormat::Xlsx, xlsx.as_slice()));
            let outcome = intake
                .step(&f.ctx, &mut cab, &mut report, cursor, file, at)
                .await;
            if tag == "WB" && delay == 0 {
                assert_eq!(cab.next_at, now.as_second() + 60);
            }
            outcome
        };
        let mut gateway = Endpoint {
            path,
            bytes: &bytes,
            status: 200,
            calls: Default::default(),
        };
        if tag == "WB" {
            gateway.status = 429;
            rejected(step(&source, &gateway, &current, false, 0).await, 400)?;
            assert_eq!(
                step(&source, &gateway, &current, false, 0).await?,
                Cursor::Rows("0".into(), 0)
            );
            assert_eq!(gateway.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
            gateway.status = 200;
            if n == 1 {
                let file = SourcePage {
                    custody_sha256: hex::encode(Sha256::digest(&xlsx)),
                    ..source.clone()
                };
                assert_eq!(
                    step(&file, &gateway, &Cursor::Start, true, 0).await?,
                    Cursor::Complete
                );
            }
        }
        let next = step(&source, &gateway, &current, false, 60).await?;
        let blob =
            aifina_ports::CustodyBlobRef(format!("vault://sha256/{}", source.custody_sha256));
        assert_eq!(
            f.cas
                .get_blob_stream(&f.ctx.org_id, &blob, None, None)
                .await?,
            bytes
        );
        let view = || {
            f.writer.with(|db| {
                tax::query(
                    db,
                    &f.ctx,
                    GET,
                    &json!({"cabinetId":f.cab,"externalReportId":"73"}),
                    NOW,
                )
            })
        };
        if tag == "WB" {
            assert_eq!(next, Cursor::Rows(n.to_string(), 0));
            step(&source, &gateway, &current, false, 120).await?;
            if n == 501 {
                let saved = view()?.data;
                assert_eq!(saved["nextCursor"], "501");
                assert_eq!(saved["complete"], false);
                let batch: (i64, String) = f.writer.0.lock().map_err(invalid)?.query_row(
                    "SELECT batch_index,custody_ref FROM mkt_seller_report",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                assert_eq!(batch, (1, blob.0));
                source.previous_next_cursor = serde_json::from_value(saved["nextCursor"].clone())?;
                source.identities.clear();
                gateway.bytes = b"[]";
                source.custody_sha256 = hex::encode(Sha256::digest(gateway.bytes));
                assert_eq!(
                    step(&source, &gateway, &next, false, 180).await?,
                    Cursor::Complete
                );
            }
        } else {
            assert_eq!(next, Cursor::Complete);
        }
        let data = view()?.data;
        assert_eq!(data["complete"], true);
        assert_eq!(
            data["lines"].as_array().ok_or("lines")?.len(),
            usize::try_from(n)?
        );
        assert_eq!(
            data["reconciliationDelta"],
            json!({"minor":"0","currency":"RUB"})
        );
    }
    Ok(())
}
