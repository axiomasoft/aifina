//! Sanitized service contracts only. Native signatures and actual gateway peer
//! attestations are external. Ed25519 covers only the released normalized event.
#![forbid(unsafe_code)]
use aifina_pack_ru_transport_bank::{RuBankProfile as Bank, webhook_ingress::*};
use erp_sdk_banking::BankWebhookNotice;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use aifina_core::{OrgId, PaymentId, canonicalize_jcs_bytes};

#[test]
fn authenticated_profiles_rotate_independently_of_envelope_signing()
-> Result<(), Box<dyn std::error::Error>> {
    let signer = SigningKey::from_bytes(&[71; 32]);
    let cases = [
        (Bank::Tochka, "tochka", "jwt-jwk", Method::Rs256, None, None),
        (
            Bank::Tbank,
            "tbank",
            "signed-header",
            Method::Header,
            Some([91, 194, 227, 255]),
            None,
        ),
        (
            Bank::Modulbank,
            "modulbank",
            "hmac",
            Method::Sha1Hash,
            Some([185, 137, 76, 36]),
            None,
        ),
        (
            Bank::SberGost,
            "sber_gost",
            "mtls-jose",
            Method::GostJws,
            None,
            Some("CI00854520PROMCSYNGXExternal"),
        ),
        (
            Bank::Alfa,
            "alfa",
            "enrolled-a",
            Method::Provisioned,
            None,
            None,
        ),
        (
            Bank::VtbCbrFapi,
            "vtb_cbr_fapi",
            "enrolled-v",
            Method::Provisioned,
            None,
            None,
        ),
    ];
    let mut keys = std::collections::BTreeSet::new();
    for (bank, provider, profile, method, peer, san) in cases {
        let sub = Subscription {
            org: &OrgId::from_parts(1, 0, 1),
            connection: &PaymentId::from_parts(1, 0, 2),
            bank,
            profile,
            keys: &["new"],
        };
        let verified = || Verification {
            profile,
            key: "new",
            method,
            peer: peer.map(Into::into),
            client_san: san,
            event: BankWebhookNotice {
                provider: provider.into(),
                org_id: OrgId::from_parts(1, 0, 1),
                connection_id: PaymentId::from_parts(1, 0, 2),
                event_id: format!("event-{provider}-17"),
            },
        };
        let denied = |result: Result<BankWebhookNotice, _>| {
            let e: aifina_core::ProblemDetails = result.expect_err("rejected native evidence");
            assert_eq!(
                (e.status, e.code.as_str()),
                (401, "axioma.auth.unauthenticated")
            );
        };
        denied(admit(None, Some(verified())));
        denied(admit(Some(&sub), None));
        let check = |v| admit(Some(&sub), Some(v));
        denied(check(Verification {
            key: "retired",
            ..verified()
        }));
        denied(check(Verification {
            profile: "other",
            ..verified()
        }));
        denied(check(Verification {
            method: if method == Method::Rs256 {
                Method::Header
            } else {
                Method::Rs256
            },
            ..verified()
        }));
        let mut foreign = verified();
        foreign.event.org_id = OrgId::from_parts(1, 0, 3);
        denied(check(foreign));
        let mut foreign = verified();
        foreign.event.connection_id = PaymentId::from_parts(1, 0, 4);
        denied(check(foreign));
        let previous = Subscription {
            keys: &["retired", "new"],
            ..sub
        };
        admit(
            Some(&previous),
            Some(Verification {
                key: "retired",
                ..verified()
            }),
        )?;
        let ranges: &[([u8; 4], bool)] = match bank {
            Bank::Tbank => &[
                ([91, 194, 225, 255], false),
                ([91, 194, 226, 0], true),
                ([91, 194, 228, 0], false),
                ([91, 218, 131, 255], false),
                ([91, 218, 132, 0], true),
                ([91, 218, 135, 255], true),
                ([91, 218, 136, 0], false),
                ([212, 233, 79, 255], false),
                ([212, 233, 80, 0], true),
                ([212, 233, 83, 255], true),
                ([212, 233, 84, 0], false),
            ],
            Bank::Modulbank => &[
                ([185, 137, 76, 35], false),
                ([185, 137, 76, 39], true),
                ([185, 137, 76, 40], false),
            ],
            _ => &[],
        };
        for &(ip, pass) in ranges {
            let result = check(Verification {
                peer: Some(ip.into()),
                ..verified()
            });
            if pass {
                result?;
            } else {
                denied(result);
            }
        }
        if peer.is_some() || san.is_some() {
            denied(check(Verification {
                peer: None,
                client_san: None,
                ..verified()
            }));
            denied(check(Verification {
                peer: Some([185, 137, 76, 40].into()),
                client_san: Some("other"),
                ..verified()
            }));
        }
        let notice = check(verified())?;
        let signature =
            URL_SAFE_NO_PAD.encode(signer.sign(&canonicalize_jcs_bytes(&notice)?).to_bytes());
        let signed = notice.verify(&signer.verifying_key(), &signature, |code| code == provider)?;
        assert!(keys.insert(signed.idempotency_key().to_owned()));
        let mut tampered = notice;
        tampered.event_id.push('x');
        denied(
            tampered
                .verify(&signer.verifying_key(), &signature, |_| true)
                .map(|s| s.notice().to_owned()),
        );
    }
    assert_eq!(keys.len(), 6);
    Ok(())
}
