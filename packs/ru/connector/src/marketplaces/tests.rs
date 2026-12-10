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

#[test]
fn points_at_redemption_date() -> Result<()> {
    use ed25519_dalek::{Signer, SigningKey};
    let mut candidate = crate::release_candidate::prepare_release("2026.10.0", vec![])?;
    let oz = &candidate.parse()?.1.catalog_attrs["seller_tax_ozon"]["policy"];
    assert_eq!(oz["points_offset_until"], "2026-11-30");
    assert_eq!(oz["direct_discount_from"], "2026-12-01");
    let signer = SigningKey::from_bytes(&[7u8; 32]);
    let pubkey = hex::encode(signer.verifying_key().to_bytes());
    assert!(InstalledSellerTaxPack::from_signed_archive(&candidate, &pubkey).is_err());

    candidate.signature = signer.sign(&candidate.manifest).to_bytes().to_vec();
    let pack = InstalledSellerTaxPack::from_signed_archive(&candidate, &pubkey)?;

    let mut broken = candidate;
    let key = "catalogs/catalog_attributes.json";
    let mut attrs: Value = serde_json::from_slice(&broken.files[key]).map_err(invalid)?;
    attrs.as_object_mut().expect("a").remove("seller_tax_ozon");
    let raw = canonicalize_jcs_bytes(&attrs).map_err(invalid)?;
    let mut mf: Value = serde_json::from_slice(&broken.manifest).map_err(invalid)?;
    for f in mf["files"].as_array_mut().expect("files") {
        if f["path"] == key {
            f["sha256"] = json!(hex::encode(Sha256::digest(&raw)));
            f["size_bytes"] = json!(raw.len());
        }
    }
    broken.files.insert(key.into(), raw);
    broken.manifest = canonicalize_jcs_bytes(&mf).map_err(invalid)?;
    broken.signature = signer.sign(&broken.manifest).to_bytes().to_vec();
    assert!(InstalledSellerTaxPack::from_signed_archive(&broken, &pubkey).is_err());

    let cabinet = Cabinet {
        org: OrgId::from_parts(0, 0, 1),
        id: PrefixedUlid::generate("cab").map_err(invalid)?,
        tls_pin: "ab".repeat(32),
        profile: Profile::Ozon,
        next_at: 0,
        columns: Default::default(),
        operations: Default::default(),
    };
    let z = json!({"currency":"RUB","minor":"0"});
    let report: Report = serde_json::from_value(json!({"id":"dec-2026","dates":{"start":"2026-12-01","end":"2026-12-31"},"controls":{"forPay":z,"bankPayout":z}})).map_err(invalid)?;
    let norm = |row: Value| normalize_line(&cabinet, &report, &row.to_string());
    let nov30 = norm(
        json!({"buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":"445000.00","operationType":"SALE","accrualDate":"2026-12-01","accrualId":"nov30","postingNumber":"p-1","ozonSku":"sku-1","accrualTypeId":"1","economicDate":"2026-12-05","redemptionDate":"2026-11-30","buyerPaid":"500000.00","servicesBeforeDiscount":"90000.00","redeemedPoints":"35000.00","vatRateCode":"22/122"}),
    )?;
    let dec01 = norm(
        json!({"buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":"112000.00","operationType":"SALE","accrualDate":"2026-12-01","accrualId":"dec01","postingNumber":"p-2","ozonSku":"sku-2","accrualTypeId":"1","economicDate":"2026-12-05","redemptionDate":"2026-12-01","buyerPaid":"122000.00","servicesAfterDiscount":"10000.00","redeemedPoints":"0.00","vatRateCode":"22/122"}),
    )?;
    let req = SellerTaxRequest {
        currency: CurrencyCode::RUB,
        input_vat_deductible: true,
        marketplace_inn: "7704217370".into(),
        wb_netting_period: None,
        ozon_premium_policy: None,
        lines: vec![nov30.clone(), dec01.clone()],
        wb_reward: None,
    };
    let deltas = pack.run_native(&req)?;
    assert_eq!(deltas.len(), 4);
    let meta = |d: &SellerTaxDelta| serde_json::from_str::<Value>(&d.metadata_json).expect("meta");
    let find = |fp: &str, k: &str| {
        deltas
            .iter()
            .find(|d| meta(d)["fingerprint"] == fp && meta(d)["base_kind"] == k)
            .expect("d")
    };
    assert_eq!(find(&nov30.fingerprint, "SALE").base_minor, 50_000_000);
    let n = find(&nov30.fingerprint, "OZON_SERVICES_UPD");
    let nm = meta(n);
    assert_eq!(
        (n.base_minor, nm["upd_expense_minor"].as_str()),
        (5_500_000, Some("5500000"))
    );
    assert_eq!(
        (nm["points_income_minor"].as_str(), nm["regime"].as_str()),
        (Some("0"), Some("POINTS_OFFSET"))
    );
    let d = find(&dec01.fingerprint, "OZON_SERVICES_UPD");
    let dm = meta(d);
    assert_eq!(
        (d.base_minor, dm["points_income_minor"].as_str()),
        (1_000_000, Some("0"))
    );
    assert_eq!(dm["regime"], "DIRECT_DISCOUNT");
    let mut bad = dec01;
    bad.redeemed_points = Some(aifina_core::Money::new(100, CurrencyCode::RUB).map_err(invalid)?);
    assert!(
        pack.run_native(&SellerTaxRequest {
            lines: vec![bad],
            ..req
        })
        .is_err()
    );
    Ok(())
}
