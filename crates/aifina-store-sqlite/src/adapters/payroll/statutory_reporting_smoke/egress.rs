use super::*;

pub(super) struct LostAckEgress {
    pub(super) posts: AtomicUsize,
    pub(super) lookups: AtomicUsize,
    pub(super) receipts: Mutex<BTreeMap<String, Vec<u8>>>,
}
impl EgressPort for LostAckEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.posts.fetch_add(1, Ordering::SeqCst);
            let k = req
                .headers
                .get("Idempotency-Key")
                .cloned()
                .unwrap_or_default();
            self.receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    k,
                    br#"{"delivered":true,"deliveryReceiptId":"sfr-rcpt-2026-001"}"#.to_vec(),
                );
            Err(
                ProblemDetails::from_code("aifina.egress.lost_ack", "lost ACK after external POST")
                    .with_status(503),
            )
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        _: &'a aifina_core::OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .cloned()
                .map(|body_bytes| EgressResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body_bytes,
                }))
        })
    }
}
