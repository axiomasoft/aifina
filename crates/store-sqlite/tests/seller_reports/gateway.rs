//! Loopback operator and restart boundaries for both seller transports.
use super::*;
use crate::{
    engines::marketplaces::{Cabinet, Cursor, Intake, Profile, Report},
    local_vault_cas_adapter::LocalVaultCasAdapter,
};
use aifina_core::{CurrencyCode, canonicalize_jcs_bytes};
use aifina_parser_sandbox::{
    SandboxedParserHost, resolve_parser_worker_binary, tabular_batch::WorkbookFormat,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, EgressPort, EgressRequest,
    EgressResponse, FileCustodyPort, SandboxQuota,
};
use aifina_render::xlsx_writer::{XlsxCell, write_xlsx_constant_memory};
use sha2::{Digest, Sha256};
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

struct Pause<'a>(&'a dyn CommandBus, usize);
impl CommandBus for Pause<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        if cmd.payload["batchIndex"] == self.1 && self.1 < 2 {
            return Box::pin(async { Err(invalid("checkpoint")) });
        }
        self.0.dispatch(ctx, cmd)
    }
}

/// Recreate the connector on each open, replaying acknowledged batches and the terminal page.
pub async fn resume(
    writer: &dyn CommandBus,
    ctx: &TenantCtx,
    dir: &std::path::Path,
    signer: &ed25519_dalek::SigningKey,
    checkpoint: usize,
    saved: Option<String>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let custody = LocalVaultCasAdapter::new(dir, [4; 32].into())?;
    let cab = "cab_01J00000000000000000000001".parse()?;
    let doc = "doc_01J00000000000000000000014".parse()?;
    let input = (Profile::Wb, cab, doc, "2026-04-10", 501);
    let pause = Pause(writer, checkpoint);
    let result = page(&pause, ctx, &custody, signer, input, saved).await;
    if checkpoint < 2 {
        assert_eq!(
            result.err().ok_or("missing interruption")?.to_string(),
            invalid("checkpoint").to_string()
        );
    } else {
        result?;
    }
    Ok(())
}

pub(super) async fn page(
    writer: &dyn CommandBus,
    ctx: &TenantCtx,
    custody: &LocalVaultCasAdapter,
    signer: &ed25519_dalek::SigningKey,
    (profile, id, document_id, day, count): (Profile, PrefixedUlid, DocumentId, &str, usize),
    saved: Option<String>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let date = BusinessDate::parse(day)?;
    let period = DateRange::new(date, date)?;
    let total = WireMoney::new(100 * i64::try_from(count)?, CurrencyCode::RUB);
    let mut report: Report = serde_json::from_value(
        json!({"id":"73","dates":period,"default_segment":"B2C_KVO26","controls":{"forPay":total,"bankPayout":total}}),
    )?;
    let n = if saved.is_some() { 0 } else { count };
    let now = jiff::Timestamp::from_millisecond(1772755200000)?;
    let cells =
        ["1", "SALE", "1", "1.00", "sku", "order"].map(|v| XlsxCell::Text { value: v.into() });
    let headers: Vec<_> = "rrdId operationType quantity forPay shopSku orderId"
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let xlsx = write_xlsx_constant_memory("Sales", &headers, &[cells.to_vec()], None)?;
    let rows:Vec<_>=(1..=n).map(|i|json!({"rrdId":i,"operationType":"SALE","quantity":1,"forPay":"1.00","accrualId":i,"postingNumber":"p","ozonSku":"sku","accrualTypeId":"SALE"})).collect();
    let (path, current, bytes) = match &profile {
        Profile::Wb => (
            "/detailed/73",
            Cursor::Rows(saved.clone().unwrap_or_else(|| "0".into()), 0),
            canonicalize_jcs_bytes(&rows)?,
        ),
        Profile::Ozon => (
            "/accrual/by-day",
            Cursor::Rows("expired".into(), 0),
            canonicalize_jcs_bytes(&json!({"last_id":"","accruals":rows}))?,
        ),
        _ => (
            "/book",
            Cursor::Download("https://storage.yandexcloud.net/book".into()),
            xlsx.clone(),
        ),
    };
    let identities = (1..=n)
        .map(|i| match &profile {
            Profile::Wb => vec!["73".into(), "RUB".into(), i.to_string()],
            Profile::Ozon => [day, &i.to_string(), "p", "sku", "SALE"]
                .map(str::to_owned)
                .to_vec(),
            _ => ["9", "Sales", "order", "sku", "SALE"]
                .map(str::to_owned)
                .to_vec(),
        })
        .collect();
    let mut cab = Cabinet {
        org: ctx.org_id.clone(),
        id,
        profile,
        tls_pin: "test-pin".into(),
        next_at: 0,
        columns: Default::default(),
        operations: Default::default(),
    };
    let source = SourcePage {
        custody_sha256: hex::encode(Sha256::digest(&bytes)),
        document_id,
        period,
        payout_due_on: date,
        identities,
        previous_next_cursor: saved,
        retention_code: None,
    };
    let mut gateway = Endpoint {
        path,
        bytes: &bytes,
        status: 200,
        calls: Default::default(),
    };
    let sandbox = SandboxedParserHost::new(resolve_parser_worker_binary().ok_or("parser")?, None);
    let mut step = async |source: &SourcePage,
                          gateway: &Endpoint<'_>,
                          cursor: &Cursor,
                          manual: bool,
                          delay: i64| {
        let bus = SourcePageBus {
            writer,
            custody,
            signer,
            source,
        };
        let intake = Intake {
            bus: &bus,
            custody,
            egress: gateway,
            sandbox: &sandbox,
            quota: &SandboxQuota::default_spreadsheet(),
        };
        let at = jiff::Timestamp::from_second(now.as_second() + delay).map_err(invalid)?;
        let file = manual.then_some((WorkbookFormat::Xlsx, xlsx.as_slice()));
        let result = intake
            .step(ctx, &mut cab, &mut report, cursor, file, at)
            .await;
        if path == "/detailed/73" {
            assert_eq!(cab.next_at, at.as_second() + 60);
        }
        result
    };
    if path == "/detailed/73" && count == 1 {
        gateway.status = 429;
        let err = step(&source, &gateway, &current, false, 0)
            .await
            .err()
            .ok_or("429")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (400, "aifina.validation.invalid_payload")
        );
        assert_eq!(step(&source, &gateway, &current, false, 0).await?, current);
        assert_eq!(gateway.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        gateway.status = 200;
        let file = SourcePage {
            custody_sha256: hex::encode(Sha256::digest(&xlsx)),
            ..source.clone()
        };
        assert_eq!(
            step(&file, &gateway, &Cursor::Start, true, 0).await?,
            Cursor::Complete
        );
    }
    let result = step(&source, &gateway, &current, false, 60).await;
    let blob = aifina_ports::CustodyBlobRef(format!("vault://sha256/{}", source.custody_sha256));
    assert_eq!(
        custody
            .get_blob_stream(&ctx.org_id, &blob, None, None)
            .await?,
        bytes
    );
    let expected = if path == "/detailed/73" && n > 0 {
        Cursor::Rows(n.to_string(), 0)
    } else {
        Cursor::Complete
    };
    assert_eq!(result?, expected);
    Ok(())
}
