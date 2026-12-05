import 'dart:convert';
import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:axioma_utils/axioma_utils.dart';

import 'package:aifina_ports/src/compute/rust_compute_port.dart';
import 'package:aifina_ports/src/domain/bank_connector_port.dart';
import 'package:aifina_ports/src/domain/edo_provider_port.dart';
import 'package:aifina_ports/src/domain/gost_signer_port.dart';
import 'package:aifina_ports/src/domain/human_actor_proof.dart';
import 'package:aifina_ports/src/domain/tax_submission_port.dart';
import 'package:aifina_ports/src/infra/document_render_port.dart';
import 'package:aifina_ports/src/infra/egress_port.dart';
import 'package:aifina_ports/src/infra/entitlement_port.dart';
import 'package:aifina_ports/src/infra/file_custody_port.dart';
import 'package:aifina_ports/src/infra/ocr_port.dart';
import 'package:aifina_ports/src/infra/tabular_parser_port.dart';

/// Deterministic in-memory fake for [FileCustodyPort] with WORM `HTTP 423 Locked` simulation.
final class InMemoryFileCustodyPort implements FileCustodyPort {
  final Map<String, Uint8List> _blobs = {};
  final Map<String, CustodyHoldReceipt> _holds = {};

  /// Attempts to mutate or delete a blob; returns `Err` with HTTP 423 if held.
  Future<Result<void>> tryDeleteBlob({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
  }) async {
    final key = '${orgId.value}:${blobRef.value}';
    final hold = _holds[key];
    if (hold != null && hold.lockedHttp423) {
      return Err<void>(
        InfraFailure(
          message: 'HTTP 423 Locked: blob ${blobRef.value} is under retention hold',
          retryable: false,
          details: {'status_code': 423, 'blob_ref': blobRef.value},
        ),
      );
    }
    _blobs.remove(key);
    return const Ok<void>(null);
  }

  @override
  Future<Result<CustodyPutReceipt>> putImmutableBlob({
    required OrgId orgId,
    required Uint8List bytes,
    required String contentType,
    required String idempotencyKey,
  }) async {
    final hash = sha256Hex(bytes);
    final ref = CustodyBlobRef('vault://sha256/$hash');
    final key = '${orgId.value}:${ref.value}';
    final existed = _blobs.containsKey(key);
    _blobs.putIfAbsent(key, () => Uint8List.fromList(bytes));
    return Ok<CustodyPutReceipt>(
      CustodyPutReceipt(
        blobRef: ref,
        sha256Hex: hash,
        sizeBytes: bytes.length,
        deduplicated: existed,
      ),
    );
  }

  @override
  Stream<Uint8List> getBlobStream({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
  }) async* {
    final data = _blobs['${orgId.value}:${blobRef.value}'];
    if (data != null) {
      yield Uint8List.fromList(data);
    }
  }

  @override
  Future<Result<CustodyHoldReceipt>> applyRetentionHold({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
    required CustodyHoldMode mode,
    required int retainUntilEpochSeconds,
  }) async {
    final key = '${orgId.value}:${blobRef.value}';
    if (!_blobs.containsKey(key)) {
      return Err<CustodyHoldReceipt>(
        NotFoundFailure(entityType: 'custody.blob', entityId: blobRef.value),
      );
    }
    final receipt = CustodyHoldReceipt(
      blobRef: blobRef,
      mode: mode,
      retainUntilEpochSeconds: retainUntilEpochSeconds,
      lockedHttp423: true,
    );
    _holds[key] = receipt;
    return Ok<CustodyHoldReceipt>(receipt);
  }

  @override
  Future<Result<CustodyIntegrityVerdict>> verifyCustodyIntegrity({
    required OrgId orgId,
    required CustodyBlobRef blobRef,
  }) async {
    final key = '${orgId.value}:${blobRef.value}';
    final data = _blobs[key];
    if (data == null) {
      return Err<CustodyIntegrityVerdict>(
        NotFoundFailure(entityType: 'custody.blob', entityId: blobRef.value),
      );
    }
    final actual = sha256Hex(data);
    final expected = blobRef.value.replaceFirst('vault://sha256/', '');
    return Ok<CustodyIntegrityVerdict>(
      CustodyIntegrityVerdict(
        blobRef: blobRef,
        intact: actual == expected,
        expectedSha256Hex: expected,
        actualSha256Hex: actual,
      ),
    );
  }
}

/// Deterministic in-memory fake for [OcrPort].
final class InMemoryOcrPort implements OcrPort {
  /// Optional flag to simulate prompt-injection detection.
  bool simulatePromptInjection = false;

  @override
  Future<Result<OcrExtractionResult>> extractStructuredDocument(
    OcrExtractionRequest request,
  ) async {
    final flags = simulatePromptInjection
        ? {OcrSecurityFlag.promptInjectionAttempt}
        : <OcrSecurityFlag>{OcrSecurityFlag.none};
    return Ok<OcrExtractionResult>(
      OcrExtractionResult(
        blobRef: request.blobRef,
        cells: const [
          OcrExtractedCell(
            fieldKey: 'doc_number',
            textValue: 'UPD-001',
            confidenceNano: 990000000,
            box: OcrCellBox(
              pageIndex: 0,
              xMilli: 100,
              yMilli: 50,
              widthMilli: 200,
              heightMilli: 30,
            ),
          ),
        ],
        securityFlags: flags,
        rawTextHashSha256: sha256Hex(utf8.encode(request.blobRef.value)),
      ),
    );
  }
}

/// Deterministic in-memory fake for [TabularParserPort].
final class InMemoryTabularParserPort implements TabularParserPort {
  /// Rows to emit for each parse request.
  List<TabularRow> cannedRows = const [
    TabularRow(rowIndex: 0, cells: ['SKU', 'Qty', 'Amount']),
    TabularRow(rowIndex: 1, cells: ['A-01', '2', '100.00']),
  ];

  @override
  Stream<Result<TabularRow>> streamSpreadsheetRows(
    TabularParseRequest request,
  ) async* {
    if (cannedRows.length > request.limits.maxRows) {
      yield Err<TabularRow>(
        ValidationFailure(
          message: 'Row count exceeds limit ${request.limits.maxRows}',
        ),
      );
      return;
    }
    for (final row in cannedRows) {
      yield Ok<TabularRow>(row);
    }
  }
}

/// Deterministic in-memory fake for [EntitlementPort].
final class InMemoryEntitlementPort implements EntitlementPort {
  final Map<String, EntitlementEnvelope> _envelopes = {};
  final Map<String, int> _usage = {};

  /// Seeds an entitlement envelope for tests.
  void seedEnvelope(EntitlementEnvelope envelope) {
    _envelopes['${envelope.orgId.value}'] = envelope;
  }

  /// Seeds current usage for a quota key.
  void seedQuotaUsage(OrgId orgId, String quotaKey, int used) {
    _usage['${orgId.value}:$quotaKey'] = used;
  }

  @override
  Future<Result<EntitlementEnvelope>> resolveActiveEnvelope(OrgId orgId) async {
    final env = _envelopes['${orgId.value}'];
    if (env == null) {
      return Ok<EntitlementEnvelope>(
        EntitlementEnvelope(
          orgId: orgId,
          planCode: 'starter',
          mode: EntitlementMode.active,
          enabledSlots: const {'core-org-parties', 'ledger-accounting'},
          quotas: const {'max_users': 10},
          expiresAtEpochSeconds: 2000000000,
        ),
      );
    }
    return Ok<EntitlementEnvelope>(env);
  }

  @override
  Future<Result<EntitlementEnvelope>> activateOfflineAxlic({
    required OrgId orgId,
    required String axlicPayload,
  }) async {
    if (axlicPayload.trim().isEmpty) {
      return Err<EntitlementEnvelope>(
        ValidationFailure(message: 'Empty .axlic payload'),
      );
    }
    final env = EntitlementEnvelope(
      orgId: orgId,
      planCode: 'offline-axlic',
      mode: EntitlementMode.active,
      enabledSlots: const {'core-org-parties', 'ledger-accounting'},
      quotas: const {'max_users': 25},
      expiresAtEpochSeconds: 2000000000,
    );
    _envelopes['${orgId.value}'] = env;
    return Ok<EntitlementEnvelope>(env);
  }

  @override
  Future<Result<bool>> checkSlotEnabled({
    required OrgId orgId,
    required String slotKey,
  }) async {
    final resolved = await resolveActiveEnvelope(orgId);
    return switch (resolved) {
      Ok(:final value) => Ok<bool>(value.enabledSlots.contains(slotKey)),
      Err(:final failure) => Err<bool>(failure),
    };
  }

  @override
  Future<Result<QuotaCheckVerdict>> checkQuota({
    required OrgId orgId,
    required String quotaKey,
    int delta = 1,
  }) async {
    final resolved = await resolveActiveEnvelope(orgId);
    return switch (resolved) {
      Ok(:final value) => () {
          final limit = value.quotas[quotaKey] ?? 0;
          final used = _usage['${orgId.value}:$quotaKey'] ?? 0;
          return Ok<QuotaCheckVerdict>(
            QuotaCheckVerdict(
              quotaKey: quotaKey,
              allowed: used + delta <= limit,
              used: used,
              limit: limit,
            ),
          );
        }(),
      Err(:final failure) => Err<QuotaCheckVerdict>(failure),
    };
  }
}

/// Deterministic in-memory fake for [EgressPort] with RFC 1918 / loopback SSRF guard.
final class InMemoryEgressPort implements EgressPort {
  /// Recorded outbound requests for test assertions.
  final List<EgressRequest> recordedRequests = [];

  @override
  Future<Result<EgressResponse>> sendSignedOrPinnedRequest(
    EgressRequest request,
  ) async {
    final host = request.targetUri.host.toLowerCase();
    if (host == 'localhost' ||
        host == '127.0.0.1' ||
        host == '::1' ||
        host.startsWith('10.') ||
        host.startsWith('192.168.') ||
        host.startsWith('169.254.')) {
      return Err<EgressResponse>(
        PermissionFailure(
          message: 'SSRF blocked for private/loopback host: $host',
          action: 'egress.send',
          resource: request.targetUri.toString(),
        ),
      );
    }
    recordedRequests.add(request);
    return Ok<EgressResponse>(
      EgressResponse(
        statusCode: 200,
        headers: const {'content-type': 'application/json'},
        bodyBytes: Uint8List.fromList(utf8.encode('{"ok":true}')),
      ),
    );
  }
}

/// Deterministic in-memory fake for [DocumentRenderPort].
final class InMemoryDocumentRenderPort implements DocumentRenderPort {
  @override
  Future<Result<StatutoryPdfArtifact>> renderStatutoryPdf(
    StatutoryPdfRenderRequest request,
  ) async {
    final bytes = Uint8List.fromList(utf8.encode('%PDF-1.7\n%${request.template.name}\n'));
    return Ok<StatutoryPdfArtifact>(
      StatutoryPdfArtifact(
        pdfBytes: bytes,
        sha256Hex: sha256Hex(bytes),
        profile: request.pdfA3uHybrid ? 'PDF/A-3u' : 'PDF/A-2u',
        renderDurationMs: 5,
      ),
    );
  }

  @override
  Stream<Uint8List> exportTabularXlsx(
    TabularExportSpec spec,
    Stream<List<String>> rows,
  ) async* {
    yield Uint8List.fromList(utf8.encode('PK\x03\x04${spec.sheetTitle}'));
    await for (final row in rows) {
      yield Uint8List.fromList(utf8.encode('${row.join(',')}\n'));
    }
  }
}

/// Deterministic in-memory fake for [RustComputePort] (simulates `StorageUnsafeFs` on cloud paths).
final class InMemoryRustComputePort implements RustComputePort {
  /// Substrings treated as unsafe network/cloud-synced storage paths.
  Set<String> unsafePathMarkers = const {
    'onedrive',
    'icloud',
    'dropbox',
    'yandex.disk',
    '//',
    'smb:',
  };

  @override
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  ) async {
    final bytes = Uint8List.fromList(utf8.encode('%PDF-1.7\n${request.templateId}'));
    return Ok<RenderedPdfArtifact>(
      RenderedPdfArtifact(
        pdfBytes: bytes,
        sha256Hex: sha256Hex(bytes),
        pageCount: 1,
        elapsedMicros: 1200,
      ),
    );
  }

  @override
  Stream<Uint8List> streamXlsxZip64(
    XlsxStreamSpec spec,
    Stream<XlsxRowBatch> rows,
  ) async* {
    yield Uint8List.fromList(utf8.encode('PK\x03\x04'));
    await for (final batch in rows) {
      yield batch.ndjsonBytes;
    }
  }

  @override
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(
    XmlXsdValidationRequest request,
  ) async {
    final text = utf8.decode(request.xmlBytes, allowMalformed: true);
    if (text.contains('<!DOCTYPE') || text.contains('<!ENTITY')) {
      return const Ok<XmlXsdValidationReport>(
        XmlXsdValidationReport(
          valid: false,
          detectedEncoding: 'utf-8',
          diagnostics: [
            XmlXsdDiagnostic(
              line: 1,
              column: 1,
              xpath: '/',
              message: 'XXE / DOCTYPE forbidden',
            ),
          ],
        ),
      );
    }
    return Ok<XmlXsdValidationReport>(
      XmlXsdValidationReport(
        valid: true,
        detectedEncoding: request.expectedEncoding,
        diagnostics: const [],
      ),
    );
  }

  @override
  Stream<Unpacked1cRecordBatch> unpack1cContainer(Unpack1cRequest request) async* {
    yield const Unpacked1cRecordBatch(
      batchIndex: 0,
      recordsJcs: '[]',
      recordCount: 0,
      detectedEncoding: 'utf-8',
    );
  }

  @override
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(
    CadesEnhanceRequest request,
  ) async {
    return Ok<EnhancedCadesContainer>(
      EnhancedCadesContainer(
        enhancedCmsBytes: request.detachedCadesBesBytes,
        profile: request.upgradeToCadesA ? 'CAdES-A' : 'CAdES-X-Long-Type-1',
        tspTimestampEpochSeconds: 1767225600,
      ),
    );
  }

  @override
  Future<Result<MchdCryptoVerdict>> validateMchd003(
    MchdValidationRequest request,
  ) async {
    return const Ok<MchdCryptoVerdict>(
      MchdCryptoVerdict(
        status: MchdVerdictStatus.valid,
        mchdGuid: '00000000-0000-0000-0000-000000000001',
        validFromEpochSeconds: 1700000000,
        validToEpochSeconds: 1900000000,
        reasonCode: 'OK',
      ),
    );
  }

  @override
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(
    StorageSafetyCheckRequest request,
  ) async {
    final lower = request.databasePath.toLowerCase();
    for (final marker in unsafePathMarkers) {
      if (lower.contains(marker)) {
        return Err<StorageSafetyVerdict>(
          InfraFailure(
            message: 'StorageUnsafeFs: cloud/network path rejected ($marker)',
            retryable: false,
            details: const {'code': 'StorageUnsafeFs'},
          ),
        );
      }
    }
    return Ok<StorageSafetyVerdict>(
      StorageSafetyVerdict(
        status: StorageSafetyStatus.safeLocal,
        filesystemKind: 'ext4',
        lockAcquired: request.acquireLock,
      ),
    );
  }

  @override
  Future<Result<WasmHookOutput>> runWasmHook(WasmHookInvocation invocation) async {
    return const Ok<WasmHookOutput>(
      WasmHookOutput(
        resultJcs: '{}',
        fuelConsumed: 1024,
        elapsedMicros: 250,
      ),
    );
  }

  @override
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(
    ArrowOlapQueryRequest request,
  ) async {
    return Ok<ArrowIpcBatchResult>(
      ArrowIpcBatchResult(
        arrowIpcStreamBytes: Uint8List(0),
        rowCount: 0,
        elapsedMicros: 500,
      ),
    );
  }
}

/// Deterministic in-memory fake for [EdoProviderPort].
final class InMemoryEdoProviderPort implements EdoProviderPort {
  @override
  Future<Result<CounterpartyRoutingInfo>> checkCounterpartyRouting({
    required OrgId orgId,
    required EdoBoxId senderBoxId,
    required String counterpartyParticipantId,
  }) async {
    final isRoaming = !counterpartyParticipantId.startsWith('2BM-');
    return Ok<CounterpartyRoutingInfo>(
      CounterpartyRoutingInfo(
        counterpartyParticipantId: counterpartyParticipantId,
        operatorCode: isRoaming ? 'sbis' : 'diadoc',
        isRoaming: isRoaming,
        roamingRequiresSingleDocumentPerEnvelope: isRoaming,
      ),
    );
  }

  @override
  Future<Result<EdoEventBatch>> pullNewEvents({
    required OrgId orgId,
    required EdoBoxId boxId,
    required EdoSyncCursor cursor,
    int limit = 100,
  }) async {
    return Ok<EdoEventBatch>(
      EdoEventBatch(
        events: const [],
        nextCursor: cursor,
        hasMore: false,
      ),
    );
  }

  @override
  Future<Result<EdoDispatchReceipt>> sendFormalizedEnvelope({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required OutboundEdoPackage package,
  }) async {
    return Ok<EdoDispatchReceipt>(
      EdoDispatchReceipt(
        messageId: 'msg-$idempotencyUuid',
        entityId: 'ent-$idempotencyUuid',
        dispatchedAtEpochSeconds: 1767225600,
        dualReceiptPolicyApplied: true,
      ),
    );
  }

  @override
  Future<Result<EdoDispatchReceipt>> sendUniversalMessage({
    required OrgId orgId,
    required Ulid idempotencyUuid,
    required EdoEnvelopeRef targetEnvelope,
    required UniversalMessageCode code,
    required String? reasonText,
  }) async {
    return Ok<EdoDispatchReceipt>(
      EdoDispatchReceipt(
        messageId: targetEnvelope.messageId,
        entityId: 'us-${code.name}-$idempotencyUuid',
        dispatchedAtEpochSeconds: 1767225600,
        dualReceiptPolicyApplied: true,
      ),
    );
  }
}

/// Deterministic in-memory fake for [TaxSubmissionPort] enforcing [HumanActorProof].
final class InMemoryTaxSubmissionPort implements TaxSubmissionPort {
  /// Creates an in-memory tax submission port with configurable clock epoch.
  InMemoryTaxSubmissionPort({this.nowEpochSeconds = 1767225600});

  /// Current simulated Unix epoch seconds.
  int nowEpochSeconds;

  @override
  Future<Result<PreparedTksSubmission>> prepareTransportContainer({
    required OrgId orgId,
    required TaxAgency agency,
    required String formKnd,
    required Uint8List validatedXmlWin1251,
    required MchdAttachment? mchd,
  }) async {
    final id = Ulid.parse('01ARZ3NDEKTSV4RRFFQ69G5FAV');
    return Ok<PreparedTksSubmission>(
      PreparedTksSubmission(
        submissionId: id,
        transportContainerBytes: validatedXmlWin1251,
        digestToSignBytes: Uint8List.fromList(utf8.encode(sha256Hex(validatedXmlWin1251))),
        digestAlgorithmOid: '1.2.643.7.1.1.2.2',
      ),
    );
  }

  @override
  Future<Result<TksPdoReceipt>> submitSignedContainer({
    required OrgId orgId,
    required Ulid submissionId,
    required HumanActorProof humanProof,
    required Uint8List clientDetachedCadesBes,
  }) async {
    if (!humanProof.isValidAt(nowEpochSeconds)) {
      return Err<TksPdoReceipt>(
        PermissionFailure(
          message: 'Invalid or expired HumanActorProof',
          action: 'tax.return.submit',
          resource: '$submissionId',
        ),
      );
    }
    return Ok<TksPdoReceipt>(
      TksPdoReceipt(
        submissionId: submissionId,
        operatorName: 'Astral.Platform',
        docflowId: 'df-$submissionId',
        acceptedAtEpochSeconds: nowEpochSeconds,
      ),
    );
  }

  @override
  Future<Result<TksDocflowDelta>> pollDocflowAndDemands({
    required OrgId orgId,
    required String cursorToken,
  }) async {
    return Ok<TksDocflowDelta>(
      TksDocflowDelta(items: const [], nextCursorToken: cursorToken),
    );
  }

  @override
  Future<Result<EnsIonResponseXml>> requestEnsIonReconciliation({
    required OrgId orgId,
    required BusinessDate asOfDate,
    required Uint8List signedIonRequestXml,
  }) async {
    return Ok<EnsIonResponseXml>(
      EnsIonResponseXml(
        asOfDate: asOfDate,
        balanceCertificate1160082Xml: Uint8List(0),
        paymentAllocation1120502Xml: Uint8List(0),
      ),
    );
  }
}

/// Deterministic in-memory fake for [GostSignerPort].
final class InMemoryGostSignerPort implements GostSignerPort {
  @override
  Future<Result<List<GostCertificateSummary>>> listAvailableCertificates() async {
    return const Ok<List<GostCertificateSummary>>([
      GostCertificateSummary(
        thumbprintStribog: 'ABCDEF0123456789',
        subjectCn: 'Ivanov Ivan Ivanovich',
        inn: '770123456789',
        validFromEpochSeconds: 1700000000,
        validToEpochSeconds: 1900000000,
        surface: SigningSurface.desktopPkcs11Ffi,
      ),
    ]);
  }

  @override
  Future<Result<DetachedCadesBesSignature>> signDetachedCadesBes({
    required String certThumbprintStribog,
    required Uint8List exactPayloadBytes,
    required SigningSurface surface,
    required OneTimeSignChallenge challengeJws,
  }) async {
    return Ok<DetachedCadesBesSignature>(
      DetachedCadesBesSignature(
        cmsBytes: Uint8List.fromList(utf8.encode('CMS-BES:$certThumbprintStribog')),
        certThumbprintStribog: certThumbprintStribog,
        signedAtEpochSeconds: challengeJws.issuedAtEpochSeconds,
      ),
    );
  }
}

/// Deterministic in-memory fake for [BankConnectorPort] enforcing [HumanActorProof].
final class InMemoryBankConnectorPort implements BankConnectorPort {
  /// Creates an in-memory bank connector port with configurable clock epoch.
  InMemoryBankConnectorPort({this.nowEpochSeconds = 1767225600});

  /// Current simulated Unix epoch seconds.
  int nowEpochSeconds;

  @override
  Future<Result<RawBankStatementBatch>> fetchStatement({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required String account20,
    required DateRange period,
  }) async {
    return Ok<RawBankStatementBatch>(
      RawBankStatementBatch(
        account20: account20,
        period: period,
        entries: const [],
      ),
    );
  }

  @override
  Future<Result<AcquiringSlipRegistry>> fetchAcquiringRegistry({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required BusinessDate settlementDate,
  }) async {
    return Ok<AcquiringSlipRegistry>(
      AcquiringSlipRegistry(
        settlementDate: settlementDate,
        slips: const [],
      ),
    );
  }

  @override
  Future<Result<BankDraftUploadReceipt>> pushPaymentOrderDraft({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required HumanActorProof humanProof,
    required ValidatedPaymentOrder58n order,
  }) async {
    if (!humanProof.isValidAt(nowEpochSeconds)) {
      return Err<BankDraftUploadReceipt>(
        PermissionFailure(
          message: 'Invalid or expired HumanActorProof',
          action: 'bank.draft.push_unsigned',
          resource: '${order.orderId}',
        ),
      );
    }
    return Ok<BankDraftUploadReceipt>(
      BankDraftUploadReceipt(
        bankDraftId: 'draft-${order.orderId}',
        bankStatus: 'for-sign',
        uploadedAtEpochSeconds: nowEpochSeconds,
      ),
    );
  }

  @override
  Future<Result<SbpDynamicQrTicket>> createSbpDynamicQr({
    required OrgId orgId,
    required BankConnectionId connectionId,
    required Money exactAmountRub,
    required String paymentPurpose,
    required Duration ttl,
  }) async {
    return Ok<SbpDynamicQrTicket>(
      SbpDynamicQrTicket(
        qrId: 'qr-001',
        payloadUrl: 'https://qr.nspk.ru/qr-001',
        exactAmountRub: exactAmountRub,
        expiresAtEpochSeconds: nowEpochSeconds + ttl.inSeconds,
      ),
    );
  }
}
