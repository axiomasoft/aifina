use super::*;
use aifina_core::{CommandReceiptId, OrgId, PrefixedUlid, canonicalize_jcs_bytes};
use aifina_ports::*;
use std::sync::Mutex;

struct Trace(Mutex<Vec<String>>, bool);
impl Trace {
    fn log(&self, event: impl Into<String>) {
        self.0.lock().expect("trace").push(event.into());
    }
}

// These synchronous fixtures implement the same boxed-future ports as production.
macro_rules! scripted_port {
    ($port:ident { $(fn $method:ident(&$this:ident $(, $arg:tt: $ty:ty)*) -> $out:ty $body:block)* }) => {
        impl $port for Trace {
            $(fn $method(&$this, $($arg: $ty),*) -> BoxFuture<'_, Result<$out>> {
                let result = || -> Result<$out> { $body };
                Box::pin(std::future::ready(result()))
            })*
        }
    };
}
scripted_port!(FileCustodyPort {
    fn put_immutable_blob(&self, _: &OrgId, bytes: &[u8], _: &str, key: &str) -> CustodyPutReceipt {
        use sha2::{Digest, Sha256};
        self.log("put");
        assert_eq!(key, hex::encode(Sha256::digest(bytes)));
        Ok(CustodyPutReceipt { blob_ref: CustodyBlobRef(format!("vault://sha256/{key}")),
            sha256_hex: key.into(), size_bytes: bytes.len() as u64, deduplicated: false })
    }
    fn apply_retention_hold(&self, _: &OrgId, blob: &CustodyBlobRef, mode: CustodyHoldMode, until: i64) -> CustodyHoldReceipt {
        self.log("hold");
        Ok(CustodyHoldReceipt { blob_ref: blob.clone(), mode, retain_until_epoch_seconds: until,
            locked_http_423: !self.1 })
    }
    fn delete_blob(&self, _: &OrgId, _: &CustodyBlobRef) -> () { Err(invalid("unexpected delete")) }
    fn verify_custody_integrity(&self, _: &OrgId, _: &CustodyBlobRef) -> CustodyIntegrityVerdict {
        Err(invalid("unexpected integrity read"))
    }
    fn get_blob_stream(&self, _: &OrgId, _: &CustodyBlobRef, _: Option<u64>, _: Option<u64>) -> Vec<u8> {
        Err(invalid("unexpected blob read"))
    }
});
scripted_port!(CommandBus {
    fn dispatch(&self, _: &TenantCtx, cmd: CommandEnvelope) -> CommandReceipt {
        let count = cmd.payload["lines"].as_array().map_or(0, Vec::len);
        self.log(format!("batch {count}"));
        self.log(format!("ack {}", cmd.payload["complete"]));
        Ok(CommandReceipt { cmd_receipt_id: CommandReceiptId::generate(), status_code: 200,
            data: Value::Null, idempotency_replayed: false })
    }
});
fn source() -> Value {
    json!({"buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":"10.12","operationType":"SALE",
        "accrualDate":"2026-04-13","accrualId":"7","postingNumber":"8","ozonSku":"9","accrualTypeId":"10",
        "sheetName":"Sales","orderId":"2","shopSku":"3","rrdId":"1"})
}
scripted_port!(EgressPort {
    fn send_signed_or_pinned_request(&self, req: &EgressRequest) -> EgressResponse {
        self.log("egress");
        let body:Value = serde_json::from_slice(req.body_bytes.as_deref().expect("request")).map_err(invalid)?;
        let first = body["last_id"] == "";
        let rows: Vec<_> = (1..=if first {501} else {1}).map(|n| {
            let mut row = source();
            row["accrualId"] = json!(format!("{first}-{n}"));
            row
        }).collect();
        let data = json!({"accruals":rows,"last_id":if first {"second"} else {""}});
        Ok(EgressResponse { status_code: 200, headers: Default::default(),
            body_bytes: canonicalize_jcs_bytes(&data).map_err(invalid)? })
    }
});

#[tokio::test]
async fn custody_and_line_identity() -> Result<()> {
    let org = OrgId::from_parts(0, 0, 1);
    let ctx = serde_json::from_value(json!({"orgId":org,"actorKind":"human","activeRoleId":"seller",
        "tenantId":aifina_core::TenantId::generate(),"actorId":aifina_core::ActorId::generate(),
        "sessionId":aifina_core::SessionId::generate(),"correlationId":CommandReceiptId::generate(),"policyEpoch":0,"staffEpoch":0})).map_err(invalid)?;
    let mut cabinet = Cabinet {
        org,
        id: PrefixedUlid::generate("cab").map_err(invalid)?,
        tls_pin: "ab".repeat(32),
        profile: Profile::Wb,
        next_at: 0,
        columns: Default::default(),
        operations: Default::default(),
    };
    let money = json!({"currency":"RUB","minor":"0"});
    let mut report:Report=serde_json::from_value(json!({"id":"42",
        "dates":{"start":"2026-04-13","end":"2026-04-13"},"controls":{"forPay":money,"bankPayout":money}})).map_err(invalid)?;
    let ym = Profile::Ym("1".into(), "11".into(), "united-netting".into());
    let profiles = [Profile::Wb, ym, Profile::Ozon];
    let preimages = [
        "org_00000000000000000000000001|WB|42|RUB|1",
        "org_00000000000000000000000001|YM|11|Sales|2|3|SALE",
        "org_00000000000000000000000001|OZ|2026-04-13|7|8|9|10",
    ];
    for (profile, literal) in profiles.into_iter().zip(preimages) {
        cabinet.profile = profile;
        let expected = blake3::hash(literal.as_bytes()).to_hex().to_string();
        let mut row = source();
        let api = profiles::line(&cabinet, &report, row.clone(), None)?;
        assert_eq!(api.fingerprint, expected);
        row["paymentStatus"] = json!("paid");
        row["bankOrderDate"] = json!("2026-04-15");
        let tables = serde_json::from_value(json!([{"name":"Sales","columns":{},"rows":[row]}]))
            .map_err(invalid)?;
        let file = profiles::sheet_lines(&cabinet, &report, tables)?;
        assert_eq!(file[0].fingerprint, expected);
    }
    let quota = SandboxQuota::default_spreadsheet();
    let host = SandboxedParserHost::new(Default::default(), None);
    for failed in [false, true] {
        let trace = Trace(Mutex::default(), failed);
        let sdk = Intake {
            egress: &trace,
            bus: &trace,
            custody: &trace,
            sandbox: &host,
            quota: &quota,
        };
        let now = jiff::Timestamp::UNIX_EPOCH;
        let page = Cursor::Rows(String::new(), 0);
        let mut step = async |c: &Cursor| {
            sdk.step(&ctx, &mut cabinet, &mut report, c, None, now)
                .await
        };
        let first = step(&page).await;
        let expected = if failed {
            assert!(first.is_err());
            "egress put hold"
        } else {
            assert_eq!(step(&first?).await?, Cursor::Complete);
            "egress put hold batch 500 ack false batch 1 ack false egress put hold batch 1 ack true"
        };
        assert_eq!(trace.0.lock().expect("log").join(" "), expected);
    }
    Ok(())
}
