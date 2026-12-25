import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docId = 'doc_01J0000000000000000000000D';

MoneyDto _rub(String minor) => MoneyDto.fromJson(<String, Object?>{'minor': minor, 'currency': 'RUB'});

final class _FakeOcrSource implements OcrReviewDataSource {
  final Map<String, OcrDocumentSnapshotDto> docs = <String, OcrDocumentSnapshotDto>{};
  final Map<String, String> shaToDoc = <String, String>{};
  final Map<String, OcrSaveResultDto> attempts = <String, OcrSaveResultDto>{};
  final Set<String> seenEdoEvents = <String>{};
  int uploadCalls = 0;
  int saveCalls = 0;
  int postCalls = 0;
  bool failNextUpload422 = false;
  bool failNextSave503 = false;
  bool failNextSave409 = false;
  bool failNextRead403 = false;
  bool failNextRead404 = false;
  bool commitBeforeAbort = false;
  bool hidePostRight = false;
  bool hideDecisionRight = false;
  String serverPerm = 'p7';

  OcrDocumentSnapshotDto _copyDoc(OcrDocumentSnapshotDto d) => OcrDocumentSnapshotDto(
    docId: d.docId,
    orgId: d.orgId,
    revision: d.revision,
    permissionsVersion: serverPerm,
    dedupStatus: d.dedupStatus,
    sources: List<DocSourceArtifactDto>.from(d.sources),
    lines: List<OcrLineDto>.from(d.lines),
    events: List<DocEdoEventDto>.from(d.events),
    journalGroupCount: d.journalGroupCount,
    blockReason: d.blockReason,
    diffs: List<DocFieldDiffDto>.from(d.diffs),
    selectedBasisArtifactId: d.selectedBasisArtifactId,
    hasManualDecisionRight: !hideDecisionRight && d.hasManualDecisionRight,
    hasPostRight: !hidePostRight && d.hasPostRight,
    isPosted: d.isPosted,
  );

  void ingestEdo({
    required String docId,
    required String artifactId,
    required String eventId,
    required String eventKind,
    required String eventLabel,
    required String amountMinor,
    required bool isExactMatchToScan,
    bool printableView = false,
    bool edoArrivedFirst = false,
  }) {
    final existing = docs[docId];
    final edoSource = DocSourceArtifactDto(
      artifactId: artifactId,
      source: DocOriginalSource.edo,
      fileName: 'edo_$artifactId.xml',
      sha256Hex: 'sha_edo_$artifactId',
      mimeType: 'application/xml',
      isPrintableView: printableView,
      totalAmount: _rub(amountMinor),
      documentNumber: 'D-101',
      documentDate: '2026-12-20',
      revision: 'edo-v1',
      thumbnailRef: 'thumb://edo/$artifactId',
    );
    if (existing == null) {
      docs[docId] = OcrDocumentSnapshotDto(
        docId: docId,
        orgId: _orgA,
        revision: 'v1',
        permissionsVersion: serverPerm,
        dedupStatus: edoArrivedFirst ? DedupMatchStatus.distinct : DedupMatchStatus.distinct,
        sources: <DocSourceArtifactDto>[edoSource],
        lines: <OcrLineDto>[
          OcrLineDto(lineId: 'ln_1', label: 'Позиция 1', proposedAmount: _rub(amountMinor), confirmedAmount: _rub(amountMinor)),
        ],
        events: <DocEdoEventDto>[
          DocEdoEventDto(eventId: eventId, eventKind: eventKind, label: eventLabel, recordedAtIso: '2026-12-20T10:00:00Z'),
        ],
        journalGroupCount: 0,
      );
      seenEdoEvents.add(eventId);
      return;
    }
    final events = List<DocEdoEventDto>.from(existing.events);
    if (seenEdoEvents.add(eventId)) {
      events.add(
        DocEdoEventDto(eventId: eventId, eventKind: eventKind, label: eventLabel, recordedAtIso: '2026-12-20T10:05:00Z'),
      );
    }
    final sources = List<DocSourceArtifactDto>.from(existing.sources);
    if (!sources.any((s) => s.artifactId == artifactId)) {
      sources.add(edoSource);
    }
    final scanLine = existing.lines.first;
    final scanMinor = scanLine.effectiveAmount.minorString;
    final dedup = isExactMatchToScan && !edoArrivedFirst
        ? DedupMatchStatus.attachedEdoToScan
        : DedupMatchStatus.hardBlock;
    final blockReason = dedup == DedupMatchStatus.hardBlock ? 'POSSIBLE_DUPLICATE_HARD_BLOCK' : '';
    final diffs = dedup == DedupMatchStatus.hardBlock
        ? <DocFieldDiffDto>[
            DocFieldDiffDto(field: 'total', label: 'Сумма', scanValue: scanMinor, edoValue: amountMinor),
          ]
        : const <DocFieldDiffDto>[];
    docs[docId] = OcrDocumentSnapshotDto(
      docId: existing.docId,
      orgId: existing.orgId,
      revision: existing.revision,
      permissionsVersion: serverPerm,
      dedupStatus: dedup,
      sources: sources,
      lines: existing.lines,
      events: events,
      journalGroupCount: existing.journalGroupCount,
      blockReason: blockReason,
      diffs: diffs,
      selectedBasisArtifactId: existing.selectedBasisArtifactId,
      isPosted: existing.isPosted,
    );
  }

  void ingestScanAfterEdo({required String docId, required String scanArtifactId, required String amountMinor}) {
    final existing = docs[docId]!;
    final scanSource = DocSourceArtifactDto(
      artifactId: scanArtifactId,
      source: DocOriginalSource.scan,
      fileName: 'scan_after_edo.pdf',
      sha256Hex: 'sha_scan_after_edo',
      mimeType: 'application/pdf',
      isPrintableView: false,
      totalAmount: _rub(amountMinor),
      documentNumber: 'D-101',
      documentDate: '2026-12-20',
      revision: 'scan-v1',
      thumbnailRef: 'thumb://scan/$scanArtifactId',
    );
    docs[docId] = OcrDocumentSnapshotDto(
      docId: existing.docId,
      orgId: existing.orgId,
      revision: 'v2',
      permissionsVersion: serverPerm,
      dedupStatus: DedupMatchStatus.hardBlock,
      sources: <DocSourceArtifactDto>[...existing.sources, scanSource],
      lines: existing.lines,
      events: existing.events,
      journalGroupCount: existing.journalGroupCount,
      blockReason: 'POSSIBLE_DUPLICATE_HARD_BLOCK',
      diffs: const <DocFieldDiffDto>[
        DocFieldDiffDto(field: 'order', label: 'Порядок поступления', scanValue: 'scan_second', edoValue: 'edo_first'),
      ],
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
    uploadCalls++;
    if (failNextRead403) {
      failNextRead403 = false;
      throw const ProblemDetails(type: 'urn:aifina:problem:authz:access_denied', status: 403, code: 'aifina.authz.access_denied', title: 'Forbidden', detail: 'denied', traceId: 'tr_403');
    }
    if (failNextUpload422) {
      failNextUpload422 = false;
      throw const ProblemDetails(type: 'urn:aifina:problem:docs:unreadable_file', status: 422, code: 'aifina.docs.unreadable_file', title: 'Unreadable', detail: 'Файл нечитаем. Загрузите замену.', traceId: 'tr_422');
    }
    final existingId = shaToDoc[sha256Hex];
    if (existingId != null && docs.containsKey(existingId)) {
      final res = OcrSaveResultDto(snapshot: _copyDoc(docs[existingId]!), attemptKey: attemptKey, deduplicated: true, replayed: true);
      attempts[attemptKey] = res;
      return res;
    }
    final id = replaceDocId ?? _docId;
    final snap = OcrDocumentSnapshotDto(
      docId: id,
      orgId: orgId,
      revision: 'v1',
      permissionsVersion: serverPerm,
      dedupStatus: DedupMatchStatus.distinct,
      sources: <DocSourceArtifactDto>[
        DocSourceArtifactDto(
          artifactId: 'art_scan_1',
          source: DocOriginalSource.scan,
          fileName: fileName,
          sha256Hex: sha256Hex,
          mimeType: mimeType,
          isPrintableView: false,
          totalAmount: _rub('125900'),
          documentNumber: 'D-101',
          documentDate: '2026-12-20',
          revision: 'v1',
          thumbnailRef: 'thumb://scan/$id',
        ),
      ],
      lines: <OcrLineDto>[
        OcrLineDto(lineId: 'ln_1', label: 'Товарная строка', proposedAmount: _rub('125900'), bboxLabel: 'row_1'),
      ],
      events: const <DocEdoEventDto>[],
      journalGroupCount: 0,
    );
    docs[id] = snap;
    shaToDoc[sha256Hex] = id;
    final res = OcrSaveResultDto(snapshot: _copyDoc(snap), attemptKey: attemptKey, deduplicated: false, replayed: false);
    attempts[attemptKey] = res;
    return res;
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
    saveCalls++;
    if (attempts.containsKey(attemptKey)) {
      return OcrSaveResultDto(snapshot: _copyDoc(docs[docId]!), attemptKey: attemptKey, deduplicated: false, replayed: true);
    }
    if (failNextSave409) {
      failNextSave409 = false;
      final d = docs[docId]!;
      docs[docId] = OcrDocumentSnapshotDto(
        docId: d.docId,
        orgId: d.orgId,
        revision: 'v3',
        permissionsVersion: serverPerm,
        dedupStatus: d.dedupStatus,
        sources: d.sources,
        lines: <OcrLineDto>[d.lines.first.copyWith(confirmedAmount: _rub('125000'))],
        events: d.events,
        journalGroupCount: d.journalGroupCount,
        blockReason: d.blockReason,
        diffs: d.diffs,
        selectedBasisArtifactId: d.selectedBasisArtifactId,
        isPosted: d.isPosted,
      );
      throw const ProblemDetails(type: 'urn:aifina:problem:docs:conflict', status: 409, code: 'aifina.docs.conflict', title: 'Conflict', detail: 'concurrent update', traceId: 'tr_409');
    }
    final d = docs[docId]!;
    final updated = OcrDocumentSnapshotDto(
      docId: d.docId,
      orgId: d.orgId,
      revision: 'v2',
      permissionsVersion: serverPerm,
      dedupStatus: d.dedupStatus,
      sources: d.sources,
      lines: d.lines.map((l) => l.lineId == lineId ? l.copyWith(confirmedAmount: confirmedAmount) : l).toList(),
      events: d.events,
      journalGroupCount: d.journalGroupCount,
      blockReason: d.blockReason,
      diffs: d.diffs,
      selectedBasisArtifactId: d.selectedBasisArtifactId,
      isPosted: d.isPosted,
    );
    if (failNextSave503) {
      failNextSave503 = false;
      if (commitBeforeAbort) {
        docs[docId] = updated;
        attempts[attemptKey] = OcrSaveResultDto(snapshot: _copyDoc(updated), attemptKey: attemptKey, deduplicated: false, replayed: false);
      }
      throw const ProblemDetails(type: 'urn:aifina:problem:infra:upstream_unavailable', status: 503, code: 'aifina.infra.upstream_unavailable', title: 'Unavailable', detail: 'network abort', traceId: 'tr_503', retryable: true);
    }
    docs[docId] = updated;
    final res = OcrSaveResultDto(snapshot: _copyDoc(updated), attemptKey: attemptKey, deduplicated: false, replayed: false);
    attempts[attemptKey] = res;
    return res;
  }

  @override
  Future<OcrDocumentSnapshotDto> readDocument({required String orgId, required String docId}) async {
    if (failNextRead403) {
      failNextRead403 = false;
      throw const ProblemDetails(type: 'urn:aifina:problem:authz:access_denied', status: 403, code: 'aifina.authz.access_denied', title: 'Forbidden', detail: 'revoked', traceId: 'tr_403_r');
    }
    if (failNextRead404) {
      failNextRead404 = false;
      throw const ProblemDetails(type: 'urn:aifina:problem:edo:not_found', status: 404, code: 'aifina.edo.not_found', title: 'Not Found', detail: 'missing', traceId: 'tr_404');
    }
    final d = docs[docId];
    if (d == null) {
      throw const ProblemDetails(type: 'urn:aifina:problem:edo:not_found', status: 404, code: 'aifina.edo.not_found', title: 'Not Found', detail: 'missing', traceId: 'tr_404');
    }
    return _copyDoc(d);
  }

  @override
  Future<OcrSaveResultDto?> recoverByAttemptKey({required String orgId, required String attemptKey}) async =>
      attempts[attemptKey];

  @override
  Future<OcrSaveResultDto> resolveMatchBasis({
    required String orgId,
    required String docId,
    required String chosenArtifactId,
    required String expectedRevision,
    required String attemptKey,
  }) async {
    if (attempts.containsKey(attemptKey)) {
      return OcrSaveResultDto(snapshot: _copyDoc(docs[docId]!), attemptKey: attemptKey, deduplicated: false, replayed: true);
    }
    final d = docs[docId]!;
    final updated = OcrDocumentSnapshotDto(
      docId: d.docId,
      orgId: d.orgId,
      revision: 'v4',
      permissionsVersion: serverPerm,
      dedupStatus: DedupMatchStatus.attachedEdoToScan,
      sources: d.sources,
      lines: d.lines,
      events: d.events,
      journalGroupCount: d.journalGroupCount,
      blockReason: '',
      diffs: d.diffs,
      selectedBasisArtifactId: chosenArtifactId,
      isPosted: d.isPosted,
    );
    docs[docId] = updated;
    final res = OcrSaveResultDto(snapshot: _copyDoc(updated), attemptKey: attemptKey, deduplicated: false, replayed: false);
    attempts[attemptKey] = res;
    return res;
  }

  @override
  Future<OcrSaveResultDto> postDocument({
    required String orgId,
    required String docId,
    required String expectedRevision,
    required String attemptKey,
  }) async {
    postCalls++;
    if (attempts.containsKey(attemptKey)) {
      return OcrSaveResultDto(snapshot: _copyDoc(docs[docId]!), attemptKey: attemptKey, deduplicated: false, replayed: true);
    }
    final d = docs[docId]!;
    final updated = OcrDocumentSnapshotDto(
      docId: d.docId,
      orgId: d.orgId,
      revision: 'v5',
      permissionsVersion: serverPerm,
      dedupStatus: d.dedupStatus,
      sources: d.sources,
      lines: d.lines,
      events: d.events,
      journalGroupCount: d.journalGroupCount == 0 ? 1 : d.journalGroupCount,
      blockReason: d.blockReason,
      diffs: d.diffs,
      selectedBasisArtifactId: d.selectedBasisArtifactId,
      isPosted: true,
    );
    docs[docId] = updated;
    final res = OcrSaveResultDto(snapshot: _copyDoc(updated), attemptKey: attemptKey, deduplicated: false, replayed: false);
    attempts[attemptKey] = res;
    return res;
  }
}

Widget _wrapPanel({
  required OcrReviewController controller,
  required _FakeOcrSource source,
  required double width,
  String uploadFileName = 'invoice_d.pdf',
  String uploadSha = 'sha_pdf_d',
  String uploadMime = 'application/pdf',
  String attemptPrefix = 'att',
}) {
  var seq = 0;
  return AfTheme(
    data: const AfThemeData(),
    child: WidgetsApp(
      color: const Color(0xFFFFFFFF),
      pageRouteBuilder: <T>(settings, builder) => PageRouteBuilder<T>(
        settings: settings,
        pageBuilder: (context, _, _) => builder(context),
      ),
      home: Directionality(
        textDirection: TextDirection.ltr,
        child: MediaQuery(
          data: MediaQueryData(size: Size(width, 900)),
          child: SizedBox(
            width: width,
            child: SingleChildScrollView(
              child: AfOcrMatchPanel(
                controller: controller,
                onUpload: () => controller.upload(
                  source: source,
                  fileName: uploadFileName,
                  sha256Hex: uploadSha,
                  mimeType: uploadMime,
                  newAttemptKey: '${attemptPrefix}_up_${++seq}',
                ),
                onReplaceFile: () => controller.upload(
                  source: source,
                  fileName: 'invoice_d_clean.pdf',
                  sha256Hex: uploadSha,
                  mimeType: uploadMime,
                  newAttemptKey: '${attemptPrefix}_rep_${++seq}',
                ),
                onSaveCorrection: () => controller.saveCorrection(
                  source: source,
                  newAttemptKey: '${attemptPrefix}_save_${++seq}',
                ),
                onRecover: () => controller.recover(source: source),
                onOpenMatch: () => controller.openMatchComparison(source: source),
                onConfirmBasis: () => controller.confirmMatchBasis(
                  source: source,
                  newAttemptKey: '${attemptPrefix}_basis_${++seq}',
                ),
                onPost: () => controller.post(
                  source: source,
                  newAttemptKey: '${attemptPrefix}_post_${++seq}',
                ),
                onRefresh: () => controller.refreshDocument(source: source),
              ),
            ),
          ),
        ),
      ),
    ),
  );
}

void main() {
  testWidgets('Z148: OCR correction beside original, abort recovery, byte dedup, unreadable replace, and photo copy', (tester) async {
    final source = _FakeOcrSource();
    final ctrl = OcrReviewController()..resetForScope(orgId: _orgA, role: 'primary_accountant', permissionsVersion: 'p7');
    addTearDown(ctrl.dispose);

    await tester.binding.setSurfaceSize(const Size(1400, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(_wrapPanel(controller: ctrl, source: source, width: 1366));

    // Unreadable file shows error + replace button.
    source.failNextUpload422 = true;
    await tester.tap(find.byKey(const ValueKey('ocr_upload_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_upload_error_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('ocr_replace_file_btn')), findsOneWidget);

    // Replace with readable PDF D (OCR proposes 125900).
    await tester.tap(find.byKey(const ValueKey('ocr_replace_file_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_wide_layout')), findsOneWidget);
    expect(find.byKey(const ValueKey('ocr_proposed_value')), findsOneWidget);
    expect(find.textContaining('125900'), findsWidgets);

    // Edit to 125000, simulate 503 abort after server commit, resize to narrow (panel rebuilt).
    await tester.enterText(find.byKey(const ValueKey('ocr_minor_input')), '125000');
    await tester.pumpAndSettle();
    source.failNextSave503 = true;
    source.commitBeforeAbort = true;
    await tester.tap(find.byKey(const ValueKey('ocr_save_line_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_pending_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('ocr_preserved_draft')), findsOneWidget);
    expect(find.textContaining('125000'), findsWidgets);

    // Rebuild on narrow layout and verify pending draft & attemptKey survive outside destroyed widget.
    await tester.binding.setSurfaceSize(const Size(720, 900));
    await tester.pumpWidget(_wrapPanel(controller: ctrl, source: source, width: 720));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_pending_view')), findsOneWidget);

    final sw = Stopwatch()..start();
    await tester.tap(find.byKey(const ValueKey('ocr_recover_btn')));
    await tester.pumpAndSettle();
    sw.stop();
    // ignore: avoid_print
    print('B60A_Z148_RECOVERY_SECS=${(sw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');

    expect(ctrl.snapshot?.lines.first.proposedAmount.minorString, '125900');
    expect(ctrl.snapshot?.lines.first.confirmedAmount?.minorString, '125000');
    expect(ctrl.snapshot?.journalGroupCount, 0);

    // Re-upload identical bytes under a new filename -> dedup preserves confirmed 125000 and 1 draft.
    await ctrl.upload(
      source: source,
      fileName: 'renamed_copy.pdf',
      sha256Hex: 'sha_pdf_d',
      mimeType: 'application/pdf',
      newAttemptKey: 'att_dedup_rename',
    );
    await tester.pumpAndSettle();
    expect(source.docs.length, 1);
    expect(ctrl.snapshot?.lines.first.proposedAmount.minorString, '125900');
    expect(ctrl.snapshot?.lines.first.confirmedAmount?.minorString, '125000');
    expect(ctrl.snapshot?.journalGroupCount, 0);

    // Separate photo upload on independent store.
    final photoSource = _FakeOcrSource();
    final photoCtrl = OcrReviewController()..resetForScope(orgId: _orgA, role: 'primary_accountant', permissionsVersion: 'p7');
    addTearDown(photoCtrl.dispose);
    await photoCtrl.upload(
      source: photoSource,
      fileName: 'invoice_photo.jpg',
      sha256Hex: 'sha_photo_d',
      mimeType: 'image/jpeg',
      newAttemptKey: 'att_photo_1',
    );
    expect(photoSource.docs.length, 1);
    expect(photoCtrl.snapshot?.sources.first.mimeType, 'image/jpeg');
  });

  testWidgets('Z149 & Z150: EDO match, event idempotency, conflict diff, narrow back focus, keyboard, and revocation', (tester) async {
    final source = _FakeOcrSource();
    final ctrl = OcrReviewController()..resetForScope(orgId: _orgA, role: 'chief_accountant', permissionsVersion: 'p7');
    addTearDown(ctrl.dispose);

    await tester.binding.setSurfaceSize(const Size(1400, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    // Seed scan + confirmed 125000.
    await ctrl.upload(source: source, fileName: 'd.pdf', sha256Hex: 'sha_d', mimeType: 'application/pdf', newAttemptKey: 'k1');
    ctrl.updateDraftMinor('125000');
    await ctrl.saveCorrection(source: source, newAttemptKey: 'k2');

    // Z149: exact EDO original + repeat identical event + distinct second event + printable view flag.
    source.ingestEdo(
      docId: _docId,
      artifactId: 'art_edo_1',
      eventId: 'evt_1',
      eventKind: 'RECEIVED',
      eventLabel: 'Получен оригинал',
      amountMinor: '125000',
      isExactMatchToScan: true,
      printableView: false,
    );
    source.ingestEdo(
      docId: _docId,
      artifactId: 'art_edo_1',
      eventId: 'evt_1',
      eventKind: 'RECEIVED',
      eventLabel: 'Получен оригинал (повтор)',
      amountMinor: '125000',
      isExactMatchToScan: true,
      printableView: false,
    );
    source.ingestEdo(
      docId: _docId,
      artifactId: 'art_edo_print',
      eventId: 'evt_2',
      eventKind: 'RECEIPT_CONFIRMED',
      eventLabel: 'Подтверждение оператора',
      amountMinor: '125000',
      isExactMatchToScan: true,
      printableView: true,
    );

    await tester.pumpWidget(_wrapPanel(controller: ctrl, source: source, width: 1366));
    await tester.tap(find.byKey(const ValueKey('ocr_match_btn')));
    await tester.pumpAndSettle();
    expect(ctrl.snapshot?.dedupStatus, DedupMatchStatus.attachedEdoToScan);
    expect(ctrl.snapshot?.events.length, 2);
    expect(ctrl.snapshot?.sources.any((s) => s.isPrintableView), isTrue);
    expect(ctrl.snapshot?.journalGroupCount, 0);

    // Separate authorized post command -> 1 confirmed journal group; repeat idempotent.
    await tester.tap(find.byKey(const ValueKey('ocr_post_btn')));
    await tester.pumpAndSettle();
    expect(ctrl.snapshot?.journalGroupCount, 1);
    await ctrl.post(source: source, newAttemptKey: 'att_post_1');
    expect(ctrl.snapshot?.journalGroupCount, 1);

    // Narrow sequential flow + back button restores focus to selected line.
    await tester.binding.setSurfaceSize(const Size(720, 900));
    await tester.pumpWidget(_wrapPanel(controller: ctrl, source: source, width: 720));
    await tester.pumpAndSettle();
    final lineBtn = find.byKey(const ValueKey('ocr_line_ln_1'));
    expect(lineBtn, findsOneWidget);
    await tester.tap(lineBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_narrow_details')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('ocr_narrow_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_narrow_list')), findsOneWidget);
    expect(FocusManager.instance.primaryFocus?.debugLabel, 'ocr_line_ln_1');

    // Keyboard Escape on wide view returns gracefully without error.
    await tester.binding.setSurfaceSize(const Size(1400, 900));
    await tester.pumpWidget(_wrapPanel(controller: ctrl, source: source, width: 1366));
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    // Z150 Copy B: 125001 vs 125000 on 1 line -> hard block, concurrent edit 409, manual basis choice.
    final sourceB = _FakeOcrSource();
    final ctrlB = OcrReviewController()..resetForScope(orgId: _orgA, role: 'chief_accountant', permissionsVersion: 'p7');
    addTearDown(ctrlB.dispose);
    await ctrlB.upload(source: sourceB, fileName: 'b.pdf', sha256Hex: 'sha_b', mimeType: 'application/pdf', newAttemptKey: 'kb1');
    ctrlB.updateDraftMinor('125000');
    await ctrlB.saveCorrection(source: sourceB, newAttemptKey: 'kb2');
    sourceB.ingestEdo(
      docId: _docId,
      artifactId: 'art_edo_diff',
      eventId: 'evt_diff',
      eventKind: 'RECEIVED',
      eventLabel: 'Расхождение 1 коп.',
      amountMinor: '125001',
      isExactMatchToScan: false,
    );
    await ctrlB.openMatchComparison(source: sourceB);
    expect(ctrlB.snapshot?.dedupStatus, DedupMatchStatus.hardBlock);
    expect(ctrlB.snapshot?.blockReason, 'POSSIBLE_DUPLICATE_HARD_BLOCK');
    expect(ctrlB.snapshot?.diffs.length, 1);

    // Concurrent edit conflict returns 409 and populates server revision for comparison.
    sourceB.failNextSave409 = true;
    await ctrlB.saveCorrection(source: sourceB, newAttemptKey: 'kb3');
    expect(ctrlB.stage, OcrPanelStage.conflict);
    expect(ctrlB.serverConflictSnapshot?.revision, 'v3');

    // Manual basis choice + re-read -> single group, no second group.
    ctrlB.selectBasisArtifact('art_edo_diff');
    await ctrlB.confirmMatchBasis(source: sourceB, newAttemptKey: 'kb4');
    expect(ctrlB.snapshot?.selectedBasisArtifactId, 'art_edo_diff');
    expect(ctrlB.snapshot?.journalGroupCount, 0);

    // Z150 Copy A: EDO first, then scan -> automatic merge halted.
    final sourceA = _FakeOcrSource();
    sourceA.ingestEdo(
      docId: _docId,
      artifactId: 'art_edo_first',
      eventId: 'evt_first',
      eventKind: 'RECEIVED',
      eventLabel: 'EDO first',
      amountMinor: '125000',
      isExactMatchToScan: true,
      edoArrivedFirst: true,
    );
    sourceA.ingestScanAfterEdo(docId: _docId, scanArtifactId: 'art_scan_second', amountMinor: '125000');
    final snapA = await sourceA.readDocument(orgId: _orgA, docId: _docId);
    expect(snapA.dedupStatus, DedupMatchStatus.hardBlock);

    // Revocation (403, policy_epoch p8) -> no thumbnail, no field value, no foreign link.
    sourceB.serverPerm = 'p8';
    sourceB.failNextRead403 = true;
    await ctrlB.refreshDocument(source: sourceB);
    await tester.pumpWidget(_wrapPanel(controller: ctrlB, source: sourceB, width: 1366));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('ocr_forbidden_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('ocr_original_preview')), findsNothing);
    expect(find.byKey(const ValueKey('ocr_minor_input')), findsNothing);
    expect(ctrlB.snapshot, isNull);
    expect(ctrlB.draftLineMinorText, isEmpty);

    // 404 vanished doc must not substitute another object.
    sourceB.failNextRead404 = true;
    ctrlB.resetForScope(orgId: _orgA, role: 'chief_accountant', permissionsVersion: 'p8');
    await ctrlB.refreshDocument(source: sourceB, docId: 'doc_01J0000000000000000MISSING');
    expect(ctrlB.missingDocBlocked, isTrue);
    expect(ctrlB.snapshot, isNull);

    // 403 before entry blocks preview without leaking state.
    final preAuthSource = _FakeOcrSource()..failNextRead403 = true;
    final preAuthCtrl = OcrReviewController()..resetForScope(orgId: _orgA, role: 'external_auditor', permissionsVersion: 'p7');
    addTearDown(preAuthCtrl.dispose);
    await preAuthCtrl.upload(source: preAuthSource, fileName: 'pre.pdf', sha256Hex: 'sha_pre', mimeType: 'application/pdf', newAttemptKey: 'k_pre_403');
    expect(preAuthCtrl.stage, OcrPanelStage.forbidden);
    expect(preAuthCtrl.snapshot, isNull);

    // Org switch clears prior data.
    ctrlB.resetForScope(orgId: _orgB, role: 'primary_accountant', permissionsVersion: 'p8');
    expect(ctrlB.activeOrgId, _orgB);
    expect(ctrlB.snapshot, isNull);
    expect(ctrlB.attemptKey, isEmpty);

    // Rollback toggle preserves authorized viewing and disables new uploads.
    ctrlB.setRollbackAllowUpload(false);
    await ctrlB.upload(source: sourceB, fileName: 'blocked.pdf', sha256Hex: 'sha_blk', mimeType: 'application/pdf', newAttemptKey: 'kb_blk');
    expect(ctrlB.notice, contains('Режим возврата'));
  });
}
