use super::*;
use aifina_ports::BoxFuture;
use std::{future::ready, sync::Mutex};

#[derive(Default)]
struct Gateway {
    sends: Mutex<Vec<EgressRequest>>,
    lookups: Mutex<Vec<(OrgId, String)>>,
}

impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.sends.lock().map_err(invalid)?.push(request.clone());
            Ok(EgressResponse {
                status_code: 202,
                headers: BTreeMap::new(),
                body_bytes: vec![],
            })
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            self.lookups
                .lock()
                .map_err(invalid)?
                .push((org.clone(), key.into()));
            Ok(None)
        })
    }
}

#[tokio::test]
async fn invalid_endpoint_leaves_the_first_send_available() -> Result<(), ProblemDetails> {
    let org = OrgId::from_parts(0, 0, 1);
    let id = TaxId::from_parts(0, 0, 2);
    let gateway = Gateway::default();
    let uri = "https://operator.test/tks?version=1";
    let pin = "ab".repeat(32);
    let operators = |uri: &str, pin: &str| Operators {
        astral: None,
        kontur: OperatorEndpoint {
            uri: uri.into(),
            pin: pin.into(),
        },
    };
    let payload = r#"{"xmlB64":"eG1s","signatureB64":"c2ln"}"#;
    let claimed = Cell::new(false);
    let submit = async |ops: &Operators, verified| {
        submit_or_lookup(&org, &id, ops, &gateway, verified, |provider| {
            assert_eq!(provider, "KONTUR_EXTERN");
            ready(Ok(if claimed.replace(true) {
                Claim::Lookup
            } else {
                Claim::Send(payload.into())
            }))
        })
        .await
    };
    for (uri, pin) in [
        ("https://", pin.as_str()),
        ("https:///operator.test/tks", &pin),
        ("https://operator.test:invalid/tks", &pin),
        (uri, "ab"),
        (uri, &"zz".repeat(32)),
    ] {
        let err = submit(&operators(uri, pin), Some(payload.into()))
            .await
            .expect_err("bad endpoint");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.tax.invalid_input")
        );
        assert!(!claimed.get());
    }
    let valid = operators(uri, &pin);
    assert_eq!(
        submit(&valid, Some(payload.into()))
            .await?
            .expect("first send")
            .status_code,
        202
    );
    let invalid = operators(uri, "");
    for (config, inspected) in [(&valid, Some(payload.into())), (&invalid, None)] {
        let err = submit(config, inspected)
            .await
            .expect_err("pending operator receipt");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.tks.ack_unresolved")
        );
    }
    let completed = submit_or_lookup(&org, &id, &invalid, &gateway, None, |_| {
        ready(Ok(Claim::Complete))
    })
    .await?;
    assert!(completed.is_none());
    let sends = gateway.sends.lock().expect("requests");
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].target_uri, uri);
    assert_eq!(sends[0].tls_pin_sha256.as_deref(), Some(pin.as_str()));
    assert_eq!(sends[0].headers["Idempotency-Key"], id.as_str());
    assert_eq!(sends[0].body_bytes.as_deref(), Some(payload.as_bytes()));
    assert_eq!(
        *gateway.lookups.lock().expect("lookups"),
        vec![(org, id.to_string()); 2]
    );
    Ok(())
}
