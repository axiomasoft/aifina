/// Real FRB transport adapter for OCR review and scan-EDO pair resolution (`B60a`).
///
/// Calls the live Rust `CommandBus` / `SemanticQuery` operations in
/// `crates/aifina-store-sqlite/src/engines/ocr/` via `aifina-client-bridge`:
/// - Commands: `docs.ocr_bind_source`, `docs.ocr_replace_source`,
///   `docs.ocr_confirm_field`, `docs.ocr_record_late_reocr`,
///   `docs.ocr_evaluate_source_arrival`, `docs.ocr_resolve_pair`, `docs.post_primary`
/// - Queries: `docs.ocr_attempt`, `docs.ocr_verified_draft`,
///   `docs.ocr_pair_resolution`, `docs.workbench.journal`
///
/// Zero `double`/`num` for money (`MoneyDto` decimal strings in minor units only).
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'ocr_review_controller.dart';

/// Command & query keys matching `crates/aifina-store-sqlite/src/engines/ocr/mod.rs`.
const String kOcrBindSourceCmd = 'docs.ocr_bind_source';
const String kOcrReplaceSourceCmd = 'docs.ocr_replace_source';
const String kOcrConfirmFieldCmd = 'docs.ocr_confirm_field';
const String kOcrRecordLateReocrCmd = 'docs.ocr_record_late_reocr';
const String kOcrEvaluateArrivalCmd = 'docs.ocr_evaluate_source_arrival';
const String kOcrResolvePairCmd = 'docs.ocr_resolve_pair';
const String kOcrPostPrimaryCmd = 'docs.post_primary';

const String kOcrAttemptView = 'docs.ocr_attempt';
const String kOcrVerifiedDraftView = 'docs.ocr_verified_draft';
const String kOcrPairResolutionView = 'docs.ocr_pair_resolution';
const String kOcrWorkbenchJournalView = 'docs.workbench.journal';

const String kOcrContractVersion = '1.0';
const String kOcrDefaultFieldName = 'gross_total';
const String kOcrDefaultLineId = 'ln_1';

/// Metadata for a user-selected source file uploaded into `docs.ocr_bind_source`.
final class OcrUploadPick {
  const OcrUploadPick({
    required this.fileName,
    required this.sha256Hex,
    required this.mimeType,
    this.sizeBytes = 1024,
    this.proposedTotal,
    this.readable = true,
    this.supplierPartyId,
    this.sourceBytesBase64,
  });

  final String fileName;
  final String sha256Hex;
  final String mimeType;
  final int sizeBytes;
  final MoneyDto? proposedTotal;
  final bool readable;
  final String? supplierPartyId;
  final String? sourceBytesBase64;
}

/// Pair comparison context required by `docs.ocr_resolve_pair` (`B59b`).
final class OcrPairContext {
  const OcrPairContext({
    required this.existingDocId,
    required this.existingRevision,
    required this.existingSource,
    required this.candidateDocId,
    required this.candidateRevision,
    required this.candidateSource,
    this.justification = 'Подтверждено бухгалтером после сравнения полей.',
    this.blockReason = 'POSSIBLE_DUPLICATE_HARD_BLOCK',
    this.diffs = const <DocFieldDiffDto>[],
    this.existingTotal,
    this.candidateTotal,
  });

  final String existingDocId;
  final int existingRevision;
  final DocOriginalSource existingSource;
  final String candidateDocId;
  final int candidateRevision;
  final DocOriginalSource candidateSource;
  final String justification;
  final String blockReason;
  final List<DocFieldDiffDto> diffs;
  final MoneyDto? existingTotal;
  final MoneyDto? candidateTotal;
}

String _normalizeBlobRef(String sha256HexOrRef) {
  final trimmed = sha256HexOrRef.trim();
  if (trimmed.startsWith('vault://sha256/')) return trimmed;
  return 'vault://sha256/$trimmed';
}

String _stripBlobRef(String blobRef) =>
    blobRef.startsWith('vault://sha256/') ? blobRef.substring('vault://sha256/'.length) : blobRef;

String _canonicalJson(Map<String, Object?> value) {
  Object? order(Object? v) {
    if (v is List<Object?>) return v.map(order).toList();
    if (v is Map<String, Object?>) {
      return <String, Object?>{
        for (final k in v.keys.toList()..sort()) k: order(v[k]),
      };
    }
    return v;
  }

  return jsonEncode(order(value));
}

MoneyDto _parseMoneyField(Object? raw, {String fallbackCurrency = 'RUB'}) {
  if (raw is Map<String, Object?>) {
    final minor = raw['minor'];
    final currency = raw['currency'];
    if (minor is String && currency is String) {
      return MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': currency});
    }
  }
  final s = raw?.toString() ?? '0';
  final parsed = parseExactMinorMoney(s, fallbackCurrency);
  return parsed ?? MoneyDto.fromJson(<String, Object?>{'minor': '0', 'currency': fallbackCurrency});
}

int _parseIntField(Object? raw, {int fallback = 0}) {
  if (raw is int) return raw;
  if (raw is String) return int.tryParse(raw) ?? fallback;
  return fallback;
}

/// Decodes a live `VerifiedDraftSnapshot` JSON payload returned by `docs.ocr_verified_draft`.
OcrDocumentSnapshotDto decodeVerifiedDraftSnapshot({
  required Map<String, Object?> draftJson,
  required String orgId,
  String permissionsVersion = 'p7',
  String fileName = 'document.pdf',
  String mimeType = 'application/pdf',
  String currency = 'RUB',
  String? fallbackProposedMinor,
  bool unreadable = false,
  bool hasManualDecisionRight = true,
  bool hasPostRight = true,
  Map<String, Object?>? pairJson,
  OcrPairContext? pairContext,
  Map<String, Object?>? journalJson,
}) {
  final docId = (draftJson['draftId'] ?? draftJson['id'] ?? '').toString();
  final sourceBlobRef = (draftJson['sourceBlobRef'] ?? '').toString();
  final rev = _parseIntField(draftJson['revision'], fallback: 1);
  final verifiedFieldsRaw = draftJson['verifiedFields'];
  final verifiedFields = verifiedFieldsRaw is Map<String, Object?>
      ? verifiedFieldsRaw
      : const <String, Object?>{};
  final grossOverlayRaw = verifiedFields[kOcrDefaultFieldName];
  final grossOverlay =
      grossOverlayRaw is Map<String, Object?> ? grossOverlayRaw : null;

  final latestProposed =
      draftJson['latestOcrProposedMinor']?.toString() ??
      grossOverlay?['proposedValue']?.toString() ??
      fallbackProposedMinor ??
      '0';
  final confirmedStr = grossOverlay?['confirmedValue']?.toString();
  final proposedMoney = _parseMoneyField(latestProposed, fallbackCurrency: currency);
  final confirmedMoney = confirmedStr == null || confirmedStr.isEmpty
      ? null
      : _parseMoneyField(confirmedStr, fallbackCurrency: currency);

  final effectiveTotal = confirmedMoney ?? proposedMoney;
  final sources = <DocSourceArtifactDto>[
    DocSourceArtifactDto(
      artifactId: docId,
      source: DocOriginalSource.scan,
      fileName: fileName,
      sha256Hex: _stripBlobRef(sourceBlobRef),
      mimeType: mimeType,
      isPrintableView: false,
      totalAmount: effectiveTotal,
      documentNumber: docId,
      documentDate: '',
      revision: 'v$rev',
      thumbnailRef: sourceBlobRef,
      unreadable: unreadable,
    ),
  ];

  var dedupStatus = DedupMatchStatus.distinct;
  var blockReason = '';
  var diffs = const <DocFieldDiffDto>[];
  var selectedBasis = '';
  var permVersion = permissionsVersion;

  if (pairJson != null) {
    final epoch = pairJson['policyEpoch'];
    if (epoch != null) permVersion = 'p$epoch';
    selectedBasis = (pairJson['chosenDocId'] ?? '').toString();
    final candId = (pairJson['candidateDocId'] ?? '').toString();
    final candSrc = DocOriginalSource.parse(pairJson['candidateSource']);
    final candRev = _parseIntField(pairJson['candidateRevision'], fallback: 1);
    final candTotal = _parseMoneyField(pairJson['candidateTotal'], fallbackCurrency: currency);
    if (candId.isNotEmpty && !sources.any((s) => s.artifactId == candId)) {
      sources.add(
        DocSourceArtifactDto(
          artifactId: candId,
          source: candSrc,
          fileName: candSrc == DocOriginalSource.edo ? 'original.xml' : 'scan_candidate.pdf',
          sha256Hex: '',
          mimeType: candSrc == DocOriginalSource.edo ? 'application/xml' : 'application/pdf',
          isPrintableView: false,
          totalAmount: candTotal,
          documentNumber: candId,
          documentDate: (pairJson['candidateDate'] ?? '').toString(),
          revision: 'v$candRev',
        ),
      );
    }
    dedupStatus = candSrc == DocOriginalSource.edo && selectedBasis == docId
        ? DedupMatchStatus.attachedEdoToScan
        : DedupMatchStatus.distinct;
  } else if (pairContext != null) {
    dedupStatus = DedupMatchStatus.hardBlock;
    blockReason = pairContext.blockReason;
    diffs = pairContext.diffs;
    final otherId = pairContext.candidateDocId == docId
        ? pairContext.existingDocId
        : pairContext.candidateDocId;
    final otherSrc = pairContext.candidateDocId == docId
        ? pairContext.existingSource
        : pairContext.candidateSource;
    final otherRev = pairContext.candidateDocId == docId
        ? pairContext.existingRevision
        : pairContext.candidateRevision;
    final otherTotal = pairContext.candidateDocId == docId
        ? pairContext.existingTotal
        : pairContext.candidateTotal;
    if (otherId.isNotEmpty && !sources.any((s) => s.artifactId == otherId)) {
      sources.add(
        DocSourceArtifactDto(
          artifactId: otherId,
          source: otherSrc,
          fileName: otherSrc == DocOriginalSource.edo ? 'edo_original.xml' : 'scan_other.pdf',
          sha256Hex: '',
          mimeType: otherSrc == DocOriginalSource.edo ? 'application/xml' : 'application/pdf',
          isPrintableView: false,
          totalAmount: otherTotal ?? effectiveTotal,
          documentNumber: otherId,
          documentDate: '',
          revision: 'v$otherRev',
        ),
      );
    }
  }

  final journalEntryId = journalJson?['journalEntryId']?.toString() ?? '';
  final isPosted = journalEntryId.isNotEmpty;
  final journalGroupCount = isPosted ? 1 : 0;

  return OcrDocumentSnapshotDto(
    docId: docId,
    orgId: orgId,
    revision: 'v$rev',
    permissionsVersion: permVersion,
    dedupStatus: dedupStatus,
    sources: sources,
    lines: <OcrLineDto>[
      OcrLineDto(
        lineId: kOcrDefaultLineId,
        label: 'Строка 1 (Итого)',
        proposedAmount: proposedMoney,
        confirmedAmount: confirmedMoney,
        bboxLabel: 'p1:$kOcrDefaultFieldName',
      ),
    ],
    events: const <DocEdoEventDto>[],
    journalGroupCount: journalGroupCount,
    blockReason: blockReason,
    diffs: diffs,
    selectedBasisArtifactId: selectedBasis,
    hasManualDecisionRight: hasManualDecisionRight,
    hasPostRight: hasPostRight,
    isPosted: isPosted,
  );
}

typedef _AttemptTarget = ({
  String orgId,
  String docId,
  bool readJournal,
  OcrPairContext? pairContext,
});

/// Real FRB-backed [OcrReviewDataSource] routing through `aifina-client-bridge`.
final class FrbOcrReviewDataSource implements OcrReviewDataSource {
  FrbOcrReviewDataSource({
    required Future<CommandReceipt> Function(CommandEnvelope envelope) dispatchCommand,
    required Future<Map<String, Object?>> Function(String viewKey, String filtersJson) queryMetadata,
    this.permissionsVersion = 'p7',
    this.defaultSizeBytes = 1024,
    this.defaultProposedTotal,
    this.defaultReadable = true,
    this.defaultSupplierPartyId,
    this.defaultSourceBytesBase64,
    this.fieldName = kOcrDefaultFieldName,
    this.pageNumber = 1,
    this.pairContext,
  })  : _dispatch = dispatchCommand,
        _query = queryMetadata;

  /// Builds a real FRB data source bound to [transport]'s Rust bridge invoker.
  factory FrbOcrReviewDataSource.fromNativeTransport(
    NativePersonaTransport transport, {
    String permissionsVersion = 'p7',
    OcrPairContext? pairContext,
  }) =>
      FrbOcrReviewDataSource(
        dispatchCommand: transport.dispatchOcrCommand,
        queryMetadata: transport.queryOcrMetadata,
        permissionsVersion: permissionsVersion,
        pairContext: pairContext,
      );

  final Future<CommandReceipt> Function(CommandEnvelope envelope) _dispatch;
  final Future<Map<String, Object?>> Function(String viewKey, String filtersJson) _query;

  String permissionsVersion;
  int defaultSizeBytes;
  MoneyDto? defaultProposedTotal;
  bool defaultReadable;
  String? defaultSupplierPartyId;
  String? defaultSourceBytesBase64;
  String fieldName;
  int pageNumber;
  OcrPairContext? pairContext;

  final Map<String, ({String fileName, String mimeType, String currency, bool unreadable, String? proposedMinor})>
      _docMeta = <String, ({String fileName, String mimeType, String currency, bool unreadable, String? proposedMinor})>{};
  final Map<String, _AttemptTarget> _attemptTargets = <String, _AttemptTarget>{};

  void _recordAttemptTarget(
    String attemptKey, {
    required String orgId,
    required String docId,
    bool readJournal = false,
    OcrPairContext? pairContext,
  }) {
    if (attemptKey.isEmpty || docId.isEmpty) return;
    _attemptTargets[attemptKey] = (
      orgId: orgId,
      docId: docId,
      readJournal: readJournal,
      pairContext: pairContext,
    );
  }

  void setPendingUploadMeta({
    int? sizeBytes,
    MoneyDto? proposedTotal,
    bool? readable,
    String? supplierPartyId,
    String? sourceBytesBase64,
  }) {
    if (sizeBytes != null) defaultSizeBytes = sizeBytes;
    if (proposedTotal != null) defaultProposedTotal = proposedTotal;
    if (readable != null) defaultReadable = readable;
    if (supplierPartyId != null) defaultSupplierPartyId = supplierPartyId;
    if (sourceBytesBase64 != null) defaultSourceBytesBase64 = sourceBytesBase64;
  }

  void setPairContext(OcrPairContext? context) {
    pairContext = context;
  }

  int _parseRevNumber(String revLabel) {
    final trimmed = revLabel.trim();
    final digits = trimmed.startsWith('v') || trimmed.startsWith('V') ? trimmed.substring(1) : trimmed;
    return int.tryParse(digits) ?? 1;
  }

  Map<String, Object?> _unwrapData(Map<String, Object?> raw) {
    final inner = raw['data'];
    if (inner is Map<String, Object?>) return inner;
    return raw;
  }

  Future<OcrDocumentSnapshotDto> _loadSnapshot({
    required String orgId,
    required String docId,
    Map<String, Object?>? pairOverride,
    OcrPairContext? pairContextOverride,
    bool readJournal = false,
  }) async {
    final rawDraft = await _query(
      kOcrVerifiedDraftView,
      _canonicalJson(<String, Object?>{'id': docId}),
    );
    final draft = _unwrapData(rawDraft);
    final verifiedFieldsRaw = draft['verifiedFields'];
    final verifiedFields = verifiedFieldsRaw is Map<String, Object?>
        ? verifiedFieldsRaw
        : const <String, Object?>{};
    final grossOverlayRaw = verifiedFields[fieldName];
    final grossOverlay =
        grossOverlayRaw is Map<String, Object?> ? grossOverlayRaw : null;
    final snapshotProposedMinor =
        draft['latestOcrProposedMinor']?.toString() ??
        grossOverlay?['proposedValue']?.toString();
    if (snapshotProposedMinor != null && snapshotProposedMinor.isNotEmpty) {
      final existingMeta = _docMeta[docId];
      _docMeta[docId] = (
        fileName: existingMeta?.fileName ?? 'document.pdf',
        mimeType: existingMeta?.mimeType ?? 'application/pdf',
        currency: existingMeta?.currency ?? (defaultProposedTotal?.currency ?? 'RUB'),
        unreadable: existingMeta?.unreadable ?? false,
        proposedMinor: snapshotProposedMinor,
      );
    }
    final meta = _docMeta[docId];
    final activePairContext = pairContextOverride ?? pairContext;
    Map<String, Object?>? pairJson = pairOverride;
    if (pairJson == null && activePairContext != null) {
      try {
        final rawPair = await _query(
          kOcrPairResolutionView,
          _canonicalJson(<String, Object?>{
            'existingDocumentId': activePairContext.existingDocId,
            'candidateDocumentId': activePairContext.candidateDocId,
          }),
        );
        pairJson = _unwrapData(rawPair);
      } on ProblemDetails catch (err) {
        if (err.status != 404) rethrow;
      }
    }
    Map<String, Object?>? journalJson;
    if (readJournal) {
      try {
        final rawJournal = await _query(
          kOcrWorkbenchJournalView,
          _canonicalJson(<String, Object?>{'id': docId}),
        );
        journalJson = _unwrapData(rawJournal);
      } on ProblemDetails catch (err) {
        if (err.status != 404) rethrow;
      }
    }
    return decodeVerifiedDraftSnapshot(
      draftJson: draft,
      orgId: orgId,
      permissionsVersion: permissionsVersion,
      fileName: meta?.fileName ?? 'document.pdf',
      mimeType: meta?.mimeType ?? 'application/pdf',
      currency: meta?.currency ?? (defaultProposedTotal?.currency ?? 'RUB'),
      fallbackProposedMinor: meta?.proposedMinor ?? defaultProposedTotal?.minorString,
      unreadable: meta?.unreadable ?? false,
      pairJson: pairJson,
      pairContext: pairJson == null ? activePairContext : null,
      journalJson: journalJson,
    );
  }

  @override
  Future<OcrSaveResultDto> uploadFile({
    required String orgId,
    required String fileName,
    required String sha256Hex,
    required String mimeType,
    required String attemptKey,
    String? replaceDocId,
  }) async {
    final blobRef = _normalizeBlobRef(sha256Hex);
    final CommandReceipt receipt;
    if (replaceDocId != null && replaceDocId.isNotEmpty) {
      final current = await readDocument(orgId: orgId, docId: replaceDocId);
      final expectedRev = _parseRevNumber(current.revision);
      _recordAttemptTarget(attemptKey, orgId: orgId, docId: replaceDocId);
      receipt = await _dispatch(
        CommandEnvelope(
          cmdId: attemptKey,
          orgId: orgId,
          idempotencyKey: attemptKey,
          commandType: kOcrReplaceSourceCmd,
          payloadJcs: _canonicalJson(<String, Object?>{
            'draftId': replaceDocId,
            'expectedRevision': expectedRev,
            'newBlobRef': blobRef,
            'newMimeType': mimeType,
            'newFileName': fileName,
            'newSizeBytes': defaultSizeBytes.toString(),
            'clientContractVersion': kOcrContractVersion,
          }),
        ),
      );
      _docMeta[receipt.aggregateId] = (
        fileName: fileName,
        mimeType: mimeType,
        currency: current.lines.isNotEmpty ? current.lines.first.proposedAmount.currency : 'RUB',
        unreadable: false,
        proposedMinor: current.lines.isNotEmpty ? current.lines.first.proposedAmount.minorString : null,
      );
    } else {
      final payload = <String, Object?>{
        'attemptKey': attemptKey,
        'blobRef': blobRef,
        'mimeType': mimeType,
        'fileName': fileName,
        'sizeBytes': defaultSizeBytes.toString(),
        'readable': defaultReadable,
        'clientContractVersion': kOcrContractVersion,
        if (defaultSourceBytesBase64 != null && defaultSourceBytesBase64!.isNotEmpty)
          'sourceBytesBase64': defaultSourceBytesBase64,
        if (defaultSupplierPartyId != null && defaultSupplierPartyId!.isNotEmpty)
          'supplierPartyId': defaultSupplierPartyId,
        if (defaultProposedTotal != null)
          'proposedTotal': <String, Object?>{
            'minor': defaultProposedTotal!.minorString,
            'currency': defaultProposedTotal!.currency,
          },
      };
      receipt = await _dispatch(
        CommandEnvelope(
          cmdId: attemptKey,
          orgId: orgId,
          idempotencyKey: attemptKey,
          commandType: kOcrBindSourceCmd,
          payloadJcs: _canonicalJson(payload),
        ),
      );
      _docMeta[receipt.aggregateId] = (
        fileName: fileName,
        mimeType: mimeType,
        currency: defaultProposedTotal?.currency ?? 'RUB',
        unreadable: !defaultReadable,
        proposedMinor: defaultProposedTotal?.minorString,
      );
    }
    final snapshot = await _loadSnapshot(orgId: orgId, docId: receipt.aggregateId);
    return OcrSaveResultDto(
      snapshot: snapshot,
      attemptKey: attemptKey,
      deduplicated: receipt.idempotencyReplayed,
      replayed: receipt.idempotencyReplayed,
    );
  }

  @override
  Future<OcrSaveResultDto> confirmLineCorrection({
    required String orgId,
    required String docId,
    required String lineId,
    required MoneyDto confirmedAmount,
    required String expectedRevision,
    required String attemptKey,
  }) async {
    final currentMeta = _docMeta[docId];
    final proposed = currentMeta?.proposedMinor ?? confirmedAmount.minorString;
    _recordAttemptTarget(attemptKey, orgId: orgId, docId: docId);
    final receipt = await _dispatch(
      CommandEnvelope(
        cmdId: attemptKey,
        orgId: orgId,
        idempotencyKey: attemptKey,
        commandType: kOcrConfirmFieldCmd,
        payloadJcs: _canonicalJson(<String, Object?>{
          'draftId': docId,
          'expectedRevision': _parseRevNumber(expectedRevision),
          'fieldName': fieldName,
          'page': pageNumber,
          'proposedValue': proposed,
          'confirmedValue': confirmedAmount.minorString,
        }),
      ),
    );
    final snapshot = await _loadSnapshot(orgId: orgId, docId: receipt.aggregateId);
    return OcrSaveResultDto(
      snapshot: snapshot,
      attemptKey: attemptKey,
      deduplicated: false,
      replayed: receipt.idempotencyReplayed,
    );
  }

  @override
  Future<OcrDocumentSnapshotDto> readDocument({
    required String orgId,
    required String docId,
  }) =>
      _loadSnapshot(orgId: orgId, docId: docId);

  @override
  Future<OcrSaveResultDto?> recoverByAttemptKey({
    required String orgId,
    required String attemptKey,
  }) async {
    final Map<String, Object?> raw;
    try {
      raw = await _query(
        kOcrAttemptView,
        _canonicalJson(<String, Object?>{
          'attemptKey': attemptKey,
          'clientContractVersion': kOcrContractVersion,
        }),
      );
    } on ProblemDetails catch (err) {
      if (err.status != 404) rethrow;
      final target = _attemptTargets[attemptKey];
      if (target == null || target.orgId != orgId) return null;
      try {
        final snapshot = await _loadSnapshot(
          orgId: orgId,
          docId: target.docId,
          pairContextOverride: target.pairContext,
          readJournal: target.readJournal,
        );
        return OcrSaveResultDto(
          snapshot: snapshot,
          attemptKey: attemptKey,
          deduplicated: false,
          replayed: true,
        );
      } on ProblemDetails catch (draftErr) {
        if (draftErr.status == 404) return null;
        rethrow;
      }
    }
    final data = _unwrapData(raw);
    final draftId = (data['draftId'] ?? '').toString();
    if (draftId.isEmpty) return null;
    final fileName = (data['originalFileName'] ?? _docMeta[draftId]?.fileName ?? 'document.pdf').toString();
    final readable = data['readable'] is bool ? data['readable'] as bool : true;
    _docMeta[draftId] = (
      fileName: fileName,
      mimeType: _docMeta[draftId]?.mimeType ?? 'application/pdf',
      currency: _docMeta[draftId]?.currency ?? (defaultProposedTotal?.currency ?? 'RUB'),
      unreadable: !readable,
      proposedMinor: _docMeta[draftId]?.proposedMinor ?? defaultProposedTotal?.minorString,
    );
    final snapshot = await _loadSnapshot(orgId: orgId, docId: draftId);
    return OcrSaveResultDto(
      snapshot: snapshot,
      attemptKey: attemptKey,
      deduplicated: data['sameBytesReplay'] == true,
      replayed: true,
    );
  }

  @override
  Future<OcrSaveResultDto> resolveMatchBasis({
    required String orgId,
    required String docId,
    required String chosenArtifactId,
    required String expectedRevision,
    required String attemptKey,
  }) async {
    final ctx = pairContext;
    if (ctx == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:ocr:pair_context_missing',
        code: 'aifina.ocr.pair_context_missing',
        status: 422,
        title: 'Pair comparison context missing',
        detail: 'Откройте сравнение пары документов перед подтверждением основания.',
      );
    }
    _recordAttemptTarget(
      attemptKey,
      orgId: orgId,
      docId: docId,
      pairContext: ctx,
    );
    final receipt = await _dispatch(
      CommandEnvelope(
        cmdId: attemptKey,
        orgId: orgId,
        idempotencyKey: attemptKey,
        commandType: kOcrResolvePairCmd,
        payloadJcs: _canonicalJson(<String, Object?>{
          'attemptKey': attemptKey,
          'existingDocumentId': ctx.existingDocId,
          'expectedExistingRevision': ctx.existingRevision,
          'existingSource': ctx.existingSource.wire,
          'candidateDocumentId': ctx.candidateDocId,
          'expectedCandidateRevision': ctx.candidateRevision,
          'candidateSource': ctx.candidateSource.wire,
          'chosenDocumentId': chosenArtifactId,
          'justification': ctx.justification,
        }),
      ),
    );
    final rawPair = await _query(
      kOcrPairResolutionView,
      _canonicalJson(<String, Object?>{
        'existingDocumentId': ctx.existingDocId,
        'candidateDocumentId': ctx.candidateDocId,
      }),
    );
    final pairData = _unwrapData(rawPair);
    final snapshot = await _loadSnapshot(orgId: orgId, docId: docId, pairOverride: pairData);
    return OcrSaveResultDto(
      snapshot: snapshot,
      attemptKey: attemptKey,
      deduplicated: false,
      replayed: receipt.idempotencyReplayed || pairData['replayed'] == true,
    );
  }

  @override
  Future<OcrSaveResultDto> postDocument({
    required String orgId,
    required String docId,
    required String expectedRevision,
    required String attemptKey,
  }) async {
    _recordAttemptTarget(
      attemptKey,
      orgId: orgId,
      docId: docId,
      readJournal: true,
    );
    final receipt = await _dispatch(
      CommandEnvelope(
        cmdId: attemptKey,
        orgId: orgId,
        idempotencyKey: attemptKey,
        commandType: kOcrPostPrimaryCmd,
        payloadJcs: _canonicalJson(<String, Object?>{
          'docId': docId,
          'expectedDraftRevision': _parseRevNumber(expectedRevision),
          'resources': const <String, Object?>{},
        }),
      ),
    );
    final snapshot = await _loadSnapshot(orgId: orgId, docId: docId, readJournal: true);
    return OcrSaveResultDto(
      snapshot: snapshot,
      attemptKey: attemptKey,
      deduplicated: false,
      replayed: receipt.idempotencyReplayed,
    );
  }
}
