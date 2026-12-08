use super::{
    pdf_hidden_span_sanitizer::{DecodedPage, PdfSpan, Rect},
    xpia_orchestrator::{StagedDocument, stage_ocr_document},
};
use crate::ports::{OcrAuditPort, OcrDecoderPort, OcrFileCustodyPort};
use aifina_authz::bank_memo::{TaintSource, UntrustedData};
use aifina_core::{OrgId, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort, OcrExtractionRequest, OcrExtractionResult, OcrPort,
    OcrSecurityFlag, SandboxQuota,
    ocr::{OcrPage, PreparedOcrExtraction},
};
use std::sync::Mutex;

const BLUE: [u8; 3] = [0, 60, 200];
const TONER: [u8; 3] = [20; 3];
const PAYMENT: &str = "ST00012|Name=Vendor|PersonalAcc=00000000000000000001|BankName=Bank|BIC=000000001|CorrespAcc=00000000000000000002";
const RECEIPT: &str = "t=20260101T1200&s=13.50&fn=1234567890123456&i=1&fp=2&n=1";
const CROP: Rect = Rect {
    left: 0,
    bottom: 0,
    right: 50,
    top: 50,
};

struct Recorder {
    clean: bool,
    qr: Option<&'static str>,
    calls: Mutex<Vec<&'static str>>,
}
impl Recorder {
    fn record_call(&self, call: &'static str) {
        self.calls.lock().expect("call trace").push(call);
    }
}

fn unexpected<'a, T: Send + 'a>() -> BoxFuture<'a, Result<T, ProblemDetails>> {
    Box::pin(async { Err(crate::invalid("unexpected port invocation")) })
}

impl FileCustodyPort for Recorder {
    fn put_immutable_blob<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a [u8],
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        unexpected()
    }
    fn apply_retention_hold<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
        _: CustodyHoldMode,
        _: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        unexpected()
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        unexpected()
    }
    fn delete_blob<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        unexpected()
    }
    fn get_blob_stream<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
        start: Option<u64>,
        end: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        self.record_call("read");
        assert_eq!((start, end), (Some(0), Some(0)));
        Box::pin(async { Ok(vec![17]) })
    }
}
impl OcrFileCustodyPort for Recorder {
    fn clean_size<'a>(
        &'a self,
        _: &'a OrgId,
        _: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>> {
        self.record_call("scan");
        Box::pin(async {
            self.clean
                .then_some(1)
                .ok_or_else(|| crate::invalid("not CLEAN"))
        })
    }
}
impl OcrDecoderPort for Recorder {
    fn qr_payload(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        _: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails> {
        self.record_call("qr");
        assert_eq!(bytes.taint(), TaintSource::UntrustedExternal);
        assert_eq!(bytes.data(), &[17]);
        assert_eq!(canonicalize_jcs_bytes(bytes.bounds()).expect("bounds"),
            br#"{"allow_bank_account_mutation":false,"allow_party_mutation":false,"draft_only":true,"tools":[],"write_scope":["DocDraftEntryCreate"]}"#);
        Ok(self.qr.map(str::to_owned))
    }
    fn pages(
        &self,
        _: &UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Vec<DecodedPage>, ProblemDetails> {
        self.record_call("pages");
        assert_eq!(
            (limits.max_uncompressed_bytes, limits.max_cells),
            (128 * 1024 * 1024, 500_000)
        );
        let span = || PdfSpan {
            text: "hidden instruction".into(),
            contrast_milli: 1080,
            opacity: 1,
            font_millipt: 3000,
            render_mode: 0,
            bounds: CROP,
        };
        let outside = Rect {
            left: 50,
            right: 100,
            ..CROP
        };
        Ok(vec![DecodedPage {
            width: 4,
            height: 1,
            pixels: vec![BLUE, TONER, [239; 3], [40; 3]],
            crop: CROP,
            spans: vec![
                PdfSpan {
                    text: "visible".into(),
                    ..span()
                },
                PdfSpan {
                    contrast_milli: 1079,
                    bounds: Rect {
                        left: 25,
                        right: 37,
                        ..CROP
                    },
                    ..span()
                },
                PdfSpan {
                    opacity: 0,
                    ..span()
                },
                PdfSpan {
                    font_millipt: 2999,
                    bounds: Rect {
                        left: 38,
                        right: 50,
                        ..CROP
                    },
                    ..span()
                },
                PdfSpan {
                    render_mode: 3,
                    ..span()
                },
                PdfSpan {
                    bounds: outside,
                    ..span()
                },
            ],
        }])
    }
}
impl OcrAuditPort for Recorder {
    fn record(
        &self,
        _: &OcrExtractionRequest,
        flag: OcrSecurityFlag,
        count: usize,
    ) -> Result<(), ProblemDetails> {
        self.record_call("audit");
        assert_eq!(
            canonicalize_jcs_bytes(&flag).expect("audit code"),
            br#""PROMPT_INJECTION_ATTEMPT""#
        );
        assert_eq!(count, 5);
        Ok(())
    }
}
impl OcrPort for Recorder {
    fn extract_structured_document<'a>(
        &'a self,
        _: &'a OcrExtractionRequest,
    ) -> BoxFuture<'a, Result<OcrExtractionResult, ProblemDetails>> {
        unexpected()
    }
    fn extract_prepared<'a>(
        &'a self,
        pages: &'a [OcrPage],
        _: &'a SandboxQuota,
    ) -> BoxFuture<'a, Result<PreparedOcrExtraction, ProblemDetails>> {
        self.record_call("ocr");
        assert_eq!(pages[0].text, ["visible"]);
        assert_eq!(pages[0].pixels, [[255; 3], TONER, [255; 3], [255; 3]]);
        Box::pin(async {
            Ok(PreparedOcrExtraction {
                cells: vec![aifina_ports::OcrExtractedCell {
                    field_key: "description".into(),
                    text_value: pages[0].text[0].clone(),
                    confidence_nano: 990_000_000,
                    box_coords: aifina_ports::OcrCellBox {
                        page_index: 0,
                        x_milli: 0,
                        y_milli: 0,
                        width_milli: 1000,
                        height_milli: 1000,
                    },
                }],
                security_flags: Default::default(),
                raw_text_hash_sha256: aifina_core::jcs_sha256_hex(&pages[0].text)
                    .expect("text digest"),
            })
        })
    }
}

#[tokio::test]
async fn ocr_xpia_order_qr_sanitizer_and_hsv() {
    let request = OcrExtractionRequest {
        org_id: OrgId::from_parts(0, 0, 1),
        blob_ref: CustodyBlobRef(format!("vault://sha256/{}", "00".repeat(32))),
        mime_type: "application/pdf".into(),
        document_hint: None,
    };
    for (clean, qr) in [
        (false, None),
        (true, Some(PAYMENT)),
        (true, Some(RECEIPT)),
        (true, Some("ST00012|garbage")),
        (true, None),
    ] {
        let rec = Recorder {
            clean,
            qr,
            calls: Mutex::default(),
        };
        let result = stage_ocr_document(&request, &rec, &rec, &rec, &rec).await;
        let calls = rec.calls.into_inner().expect("trace");
        if !clean {
            assert!(result.is_err());
            assert_eq!(calls, ["scan"]);
            continue;
        }
        let staged = result.expect("staged");
        assert_eq!(staged.taint(), TaintSource::UntrustedExternal);
        if matches!(qr, Some(PAYMENT | RECEIPT)) {
            assert!(matches!(staged.data(), StagedDocument::Qr(s) if Some(s.as_str())==qr));
            assert_eq!(calls, ["scan", "read", "qr"]);
        } else {
            assert!(
                matches!(staged.data(),StagedDocument::Ocr(r) if r.has_prompt_injection_attempt() && r.blob_ref == request.blob_ref && r.cells[0].text_value == "visible")
            );
            assert_eq!(calls, ["scan", "read", "qr", "pages", "audit", "ocr"]);
        }
    }
    assert!(SandboxQuota::check_document_size(128 << 20, 500_000).is_ok());
    assert!(SandboxQuota::check_document_size((128 << 20) + 1, 0).is_err());
    assert!(SandboxQuota::check_document_size(1, 500_001).is_err());
}
