use super::*;
use aifina_core::SessionId;
use aifina_ports::EdoBoxId;
use cms::cert::x509::attr::Attribute;
use cms::signed_data::{SignedAttributes, SignerInfo};
use der07::{
    Any, Tag,
    asn1::{ObjectIdentifier, OctetString, SetOfVec},
};

const GOST_FIXTURE: &[u8] =
    include_bytes!("../../../aifina-client-bridge/tests/fixtures/tax_return_signature.der");
// "Подпись" in Windows-1251, followed by the original CRLF.
const PAYLOAD: &[u8] = b"\xcf\xee\xe4\xef\xe8\xf1\xfc\r\n";
const T_SIG: i64 = 1_775_001_600_123;

fn attribute(oid: &str, value: Any) -> der07::Result<Attribute> {
    Ok(Attribute {
        oid: ObjectIdentifier::new(oid)?,
        values: [value].try_into()?,
    })
}

fn with_signer(sd: &SignedData, signer: SignerInfo) -> der07::Result<ContentInfo> {
    let mut sd = sd.clone();
    sd.signer_infos.0 = [signer].try_into()?;
    Ok(ContentInfo {
        content_type: ObjectIdentifier::new("1.2.840.113549.1.7.2")?,
        content: Any::encode_from(&sd)?,
    })
}

struct Profiles {
    bes: Vec<u8>,
    xlong: Vec<u8>,
    partial: Vec<u8>,
    without_ocsp: Vec<u8>,
    archive: Vec<u8>,
}

fn profiles() -> der07::Result<Profiles> {
    let outer = ContentInfo::from_der(GOST_FIXTURE)?;
    let sd: SignedData = outer.content.decode_as()?;
    let mut signer = sd
        .signer_infos
        .0
        .get(0)
        .ok_or_else(|| Tag::Set.value_error())?
        .clone();
    let mut signed = SignedAttributes::new();
    for a in signer.signed_attrs.iter().flat_map(|attrs| attrs.iter()) {
        signed.insert(if a.oid.to_string() == "1.2.840.113549.1.9.4" {
            attribute(
                "1.2.840.113549.1.9.4",
                Any::encode_from(&OctetString::new(streebog_256(PAYLOAD))?)?,
            )?
        } else {
            a.clone()
        })?;
    }
    signer.signed_attrs = Some(signed);
    let bes = with_signer(&sd, signer.clone())?.to_der()?;
    // Only the certified trust decision is simulated. The inspector parses real DER
    // structures, including nested SignedData and fractional RFC 3161 GeneralizedTime.
    let mut token = sd.clone();
    token.encap_content_info.econtent_type = ObjectIdentifier::new("1.2.840.113549.1.9.16.1.4")?;
    let mut fields = b"\x02\x01\x01\x06\x03\x2a\x03\x04\x30\x2e\x30\x0a\x06\x08\x2a\x85\x03\x07\x01\x01\x02\x02\x04\x20".to_vec();
    fields.extend_from_slice(&[0x1a; 32]);
    fields.extend_from_slice(b"\x02\x01\x01\x18\x1320260401000000.123Z");
    let info = Any::new(Tag::Sequence, fields)?.to_der()?;
    token.encap_content_info.econtent = Some(Any::encode_from(&OctetString::new(info)?)?);
    let ts = Any::encode_from(&with_signer(&token, signer.clone())?)?;
    let sequence = Any::from_der(&[0x30, 2, 0x30, 0])?;
    let revocation_der = hex::decode(concat!(
        "3081b1a181ae3081ab3081a8308195a21604140000000000000000000000000000000000000000180f323032",
        "36303430313030303030305a306a30683053300a06082a850307010102020420000000000000000000000000",
        "0000000000000000000000000000000000000000042000000000000000000000000000000000000000000000",
        "000000000000000000000201018000180f32303236303430313030303030305a300a06082a85030701010302",
        "03020001",
    ))
    .map_err(|_| Tag::Sequence.value_error())?;
    let ocsp = Any::from_der(&revocation_der)?;
    let mut unsigned = SetOfVec::new();
    for (n, val) in [
        (14, &ts),
        (21, &sequence),
        (22, &sequence),
        (23, &sequence),
        (24, &ocsp),
    ] {
        unsigned.insert(attribute(
            &format!("1.2.840.113549.1.9.16.2.{n}"),
            val.clone(),
        )?)?;
    }
    signer.unsigned_attrs = Some(unsigned.clone());
    let partial = with_signer(&sd, signer.clone())?.to_der()?;
    unsigned.insert(attribute("1.2.840.113549.1.9.16.2.25", ts)?)?;
    signer.unsigned_attrs = Some(unsigned.clone());
    let xlong = with_signer(&sd, signer.clone())?.to_der()?;
    let mut crl_only = signer.clone();
    let mut attrs = SetOfVec::new();
    for a in unsigned.iter() {
        attrs.insert(if a.oid.to_string() == "1.2.840.113549.1.9.16.2.24" {
            attribute(
                "1.2.840.113549.1.9.16.2.24",
                Any::from_der(b"\x30\x04\xa0\x02\x30\x00")?,
            )?
        } else {
            a.clone()
        })?;
    }
    crl_only.unsigned_attrs = Some(attrs);
    let without_ocsp = with_signer(&sd, crl_only)?.to_der()?;
    let mut tsa = signer.clone();
    tsa.unsigned_attrs = Some([attribute("0.4.0.19122.1.5", sequence)?].try_into()?);
    unsigned.insert(attribute(
        "0.4.0.1733.2.4",
        Any::encode_from(&with_signer(&token, tsa)?)?,
    )?)?;
    signer.unsigned_attrs = Some(unsigned);
    let archive = with_signer(&sd, signer)?.to_der()?;
    Ok(Profiles {
        bes,
        xlong,
        partial,
        without_ocsp,
        archive,
    })
}

struct TestSkzi<'a> {
    enhanced: &'a [u8],
    valid: bool,
}

impl CryptoProvider for TestSkzi<'_> {
    fn sign_detached(
        &self,
        _: SignRequest,
        _: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(invalid("BES is supplied by the token"))
    }

    fn verify_detached(
        &self,
        payload: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        let meta = self.inspect_cms_metadata(sig)?;
        Ok(VerificationReport {
            valid: self.valid && payload == PAYLOAD,
            status_code: u32::from(!self.valid),
            cades_level: meta.detected_level(),
            trusted_tsp_gen_time_ms: meta.t_sig_ms,
            min_tsa_cert_not_after_ms: None,
            signer_inn: String::new(),
            signer_snils: None,
            cert_serial_hex: meta.cert_serial_hex,
            skzi_product: "test".into(),
            skzi_version: "test".into(),
        })
    }

    fn enhance_cades(
        &self,
        _: &CmsSignature,
        target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        if self.enhanced.is_empty() {
            return Err(invalid("TSP unavailable"));
        }
        Ok(CmsSignature {
            der_bytes: self.enhanced.to_vec(),
            level: target,
            detached: true,
        })
    }

    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        inspect_cms_der(&sig.der_bytes)
    }
}

#[test]
fn ukep_prepare_submit_challenge_and_xlong_gate_test() -> Result<(), Box<dyn std::error::Error>> {
    let profiles = profiles().map_err(invalid)?;
    let issuer = SigningKey::from_bytes(&[17; 32]);
    let target = SigningTarget {
        actor: ActorId::generate(),
        org: OrgId::generate(),
        principal_inn: "7707083893".into(),
        cert_thumbprint: inspect_cms_der(&profiles.bes)?.signer_thumbprint,
        envelope: EdoEnvelopeRef {
            box_id: EdoBoxId("box".into()),
            message_id: "message".into(),
            entity_id: "entity".into(),
        },
    };
    let challenge = prepare_signature(&target, PAYLOAD, 100, &issuer)?;
    assert_eq!(challenge.ttl_seconds, 60);
    let proof = HumanActorProof {
        actor_user_id: target.actor.clone(),
        session_id: SessionId::generate(),
        proof_token: "step-up".into(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 300,
    };
    let submitted = SignatureSubmission {
        proof: &proof,
        payload: PAYLOAD,
        target: &target,
        session_org: &target.org,
        session_inn: &target.principal_inn,
        challenge: &challenge,
        now_seconds: 159,
    };
    let bes = DetachedCadesBesSignature {
        cms_bytes: profiles.bes,
        cert_thumbprint_stribog: target.cert_thumbprint.clone(),
        signed_at_epoch_seconds: 110,
    };
    let skzi = TestSkzi {
        enhanced: &profiles.xlong,
        valid: true,
    };
    let mut consumed = std::collections::BTreeSet::new();
    let mut submit = |s: &SignatureSubmission<'_>, mfa: bool| {
        submit_signature(
            s,
            &bes,
            &issuer.verifying_key(),
            |_| {
                if mfa {
                    Ok(())
                } else {
                    Err(invalid("MFA failed"))
                }
            },
            |id| Ok(consumed.insert(id.clone())),
            &skzi,
        )
    };
    assert!(submit(&submitted, false).is_err());
    let mut other = target.clone();
    other.envelope.entity_id.push('2');
    let wrong_actor = HumanActorProof {
        actor_user_id: ActorId::generate(),
        ..proof.clone()
    };
    let other_org = OrgId::generate();
    for rejected in [
        SignatureSubmission {
            now_seconds: 160,
            ..submitted
        },
        SignatureSubmission {
            proof: &wrong_actor,
            ..submitted
        },
        SignatureSubmission {
            session_inn: "other",
            ..submitted
        },
        SignatureSubmission {
            session_org: &other_org,
            ..submitted
        },
        SignatureSubmission {
            target: &other,
            ..submitted
        },
        SignatureSubmission {
            payload: "Подпись\r\n".as_bytes(),
            ..submitted
        },
    ] {
        assert!(submit(&rejected, true).is_err());
    }
    let verified = submit(&submitted, true)?;
    assert!(submit(&submitted, true).is_err());
    let (complete, time) = verified.enhance(PAYLOAD, &skzi)?;
    assert_eq!((complete.level, time), (CadesLevel::CadesXLongType1, T_SIG));
    for rejected in [
        TestSkzi {
            enhanced: &profiles.without_ocsp,
            valid: true,
        },
        TestSkzi {
            enhanced: &[],
            valid: true,
        },
        TestSkzi {
            enhanced: &profiles.xlong,
            valid: false,
        },
        TestSkzi {
            enhanced: &profiles.partial,
            valid: true,
        },
    ] {
        assert!(verified.enhance(PAYLOAD, &rejected).is_err());
    }
    let archive = inspect_cms_der(&profiles.archive)?;
    assert_eq!(archive.detected_level(), CadesLevel::CadesEA);
    assert_eq!(archive.archive_gen_times_ms, [T_SIG]);
    Ok(())
}

#[test]
fn archive_wiring_smoke_tsa_certificate() -> Result<(), Box<dyn std::error::Error>> {
    let profiles = profiles().map_err(invalid)?;
    assert!(crate::latest_tsa_window(&profiles.bes).is_err());
    let (stamp, expiry) = crate::latest_tsa_window(&profiles.archive)?;
    assert_eq!(stamp, T_SIG);
    assert!(
        crate::inspect_cms_der(&profiles.archive)?
            .tsa_cert_not_after_ms
            .contains(&expiry)
    );
    Ok(())
}
