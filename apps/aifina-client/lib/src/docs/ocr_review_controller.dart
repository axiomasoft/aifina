/// Thin client state controller & wire DTOs for OCR review and scan-EDO match comparison.
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-docs/src/ocr/scan_edo_dedup.rs` (`DedupAction`, `OriginalSource`,
///   `POSSIBLE_DUPLICATE_HARD_BLOCK`)
/// - `crates/aifina-store-sqlite/src/engines/edo_commands.rs`
///
/// Keeps draft edits, `attemptKey`, and `pendingUnknownOutcome` strictly outside destructible
/// widgets so resize, panel close, and narrow/wide transitions never drop user work.
/// Zero `double`/`num` for money (`MoneyDto` decimal strings only).
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import '../transport/client_version_compat.dart';

export '../transport/client_version_compat.dart';

/// Origin channel mirroring `aifina_docs::ocr::scan_edo_dedup::OriginalSource`.
enum DocOriginalSource {
  scan('SCAN', 'Скан'),
  edo('EDO', 'Оригинал ЭДО');

  const DocOriginalSource(this.wire, this.label);
  final String wire;
  final String label;

  static DocOriginalSource parse(Object? raw) => switch (raw?.toString().toUpperCase()) {
    'EDO' => DocOriginalSource.edo,
    _ => DocOriginalSource.scan,
  };
}

/// Disposition mirroring `aifina_docs::ocr::scan_edo_dedup::DedupAction`.
enum DedupMatchStatus {
  distinct('DISTINCT', 'Разные документы'),
  attachedEdoToScan('ATTACH_EDO_ORIGINAL_TO_EXISTING_RECORD', 'Оригинал ЭДО присоединён к скану'),
  hardBlock('POSSIBLE_DUPLICATE_HARD_BLOCK', 'Автоматическое объединение остановлено');

  const DedupMatchStatus(this.wire, this.label);
  final String wire;
  final String label;

  static DedupMatchStatus parse(Object? raw) => switch (raw?.toString()) {
    'ATTACH_EDO_ORIGINAL_TO_EXISTING_RECORD' => DedupMatchStatus.attachedEdoToScan,
    'POSSIBLE_DUPLICATE_HARD_BLOCK' => DedupMatchStatus.hardBlock,
    _ => DedupMatchStatus.distinct,
  };
}

/// UI stage of the OCR review and scan-EDO match panel.
enum OcrPanelStage {
  idle,
  loading,
  reviewing,
  comparing,
  conflict,
  pendingUnknown,
  forbidden,
  error,
}

/// Independent source artifact attached to a single document record.
final class DocSourceArtifactDto {
  const DocSourceArtifactDto({
    required this.artifactId,
    required this.source,
    required this.fileName,
    required this.sha256Hex,
    required this.mimeType,
    required this.isPrintableView,
    required this.totalAmount,
    required this.documentNumber,
    required this.documentDate,
    required this.revision,
    this.thumbnailRef = '',
    this.unreadable = false,
  });

  final String artifactId;
  final DocOriginalSource source;
  final String fileName;
  final String sha256Hex;
  final String mimeType;
  final bool isPrintableView;
  final MoneyDto totalAmount;
  final String documentNumber;
  final String documentDate;
  final String revision;
  final String thumbnailRef;
  final bool unreadable;
}

/// Extracted OCR line with immutable proposed value and operator-confirmed value.
final class OcrLineDto {
  const OcrLineDto({
    required this.lineId,
    required this.label,
    required this.proposedAmount,
    this.confirmedAmount,
    this.bboxLabel = '',
  });

  final String lineId;
  final String label;
  final MoneyDto proposedAmount;
  final MoneyDto? confirmedAmount;
  final String bboxLabel;

  MoneyDto get effectiveAmount => confirmedAmount ?? proposedAmount;

  OcrLineDto copyWith({MoneyDto? confirmedAmount}) => OcrLineDto(
    lineId: lineId,
    label: label,
    proposedAmount: proposedAmount,
    confirmedAmount: confirmedAmount ?? this.confirmedAmount,
    bboxLabel: bboxLabel,
  );
}

/// Distinct operator/EDO event attached to the document history.
final class DocEdoEventDto {
  const DocEdoEventDto({
    required this.eventId,
    required this.eventKind,
    required this.label,
    required this.recordedAtIso,
  });

  final String eventId;
  final String eventKind;
  final String label;
  final String recordedAtIso;
}

/// Conflict diff entry between scan and EDO or concurrent device edits.
final class DocFieldDiffDto {
  const DocFieldDiffDto({
    required this.field,
    required this.label,
    required this.scanValue,
    required this.edoValue,
  });

  final String field;
  final String label;
  final String scanValue;
  final String edoValue;
}

/// Full document review snapshot returned by [OcrReviewDataSource].
final class OcrDocumentSnapshotDto {
  const OcrDocumentSnapshotDto({
    required this.docId,
    required this.orgId,
    required this.revision,
    required this.permissionsVersion,
    required this.dedupStatus,
    required this.sources,
    required this.lines,
    required this.events,
    required this.journalGroupCount,
    this.blockReason = '',
    this.diffs = const <DocFieldDiffDto>[],
    this.selectedBasisArtifactId = '',
    this.hasManualDecisionRight = true,
    this.hasPostRight = true,
    this.isPosted = false,
  });

  final String docId;
  final String orgId;
  final String revision;
  final String permissionsVersion;
  final DedupMatchStatus dedupStatus;
  final List<DocSourceArtifactDto> sources;
  final List<OcrLineDto> lines;
  final List<DocEdoEventDto> events;
  final int journalGroupCount;
  final String blockReason;
  final List<DocFieldDiffDto> diffs;
  final String selectedBasisArtifactId;
  final bool hasManualDecisionRight;
  final bool hasPostRight;
  final bool isPosted;
}

/// Result returned when checking/saving an upload, OCR confirmation, or manual match decision.
final class OcrSaveResultDto {
  const OcrSaveResultDto({
    required this.snapshot,
    required this.attemptKey,
    required this.deduplicated,
    required this.replayed,
  });

  final OcrDocumentSnapshotDto snapshot;
  final String attemptKey;
  final bool deduplicated;
  final bool replayed;
}

/// Port implemented by native FRB bridge or test harness (zero direct DB access in UI).
abstract interface class OcrReviewDataSource {
  Future<OcrSaveResultDto> uploadFile({
    required String orgId,
    required String fileName,
    required String sha256Hex,
    required String mimeType,
    required String attemptKey,
    String? replaceDocId,
  });

  Future<OcrSaveResultDto> confirmLineCorrection({
    required String orgId,
    required String docId,
    required String lineId,
    required MoneyDto confirmedAmount,
    required String expectedRevision,
    required String attemptKey,
  });

  Future<OcrDocumentSnapshotDto> readDocument({
    required String orgId,
    required String docId,
  });

  Future<OcrSaveResultDto?> recoverByAttemptKey({
    required String orgId,
    required String attemptKey,
  });

  Future<OcrSaveResultDto> resolveMatchBasis({
    required String orgId,
    required String docId,
    required String chosenArtifactId,
    required String expectedRevision,
    required String attemptKey,
  });

  Future<OcrSaveResultDto> postDocument({
    required String orgId,
    required String docId,
    required String expectedRevision,
    required String attemptKey,
  });
}

bool _isAuthProblem(Object failure) =>
    failure is ProblemDetails &&
    (failure.status == 401 ||
        failure.status == 403 ||
        failure.code.startsWith('aifina.auth.') ||
        failure.code.startsWith('axioma.auth.'));

bool _isConflictProblem(Object failure) => failure is ProblemDetails && failure.status == 409;

bool _isNetworkOrUnavailable(Object failure) {
  if (failure is TimeoutException || failure is IOException) return true;
  if (failure is ProblemDetails) {
    if (_isAuthProblem(failure) || _isConflictProblem(failure)) return false;
    return failure.retryable ||
        failure.status == 0 ||
        failure.status == 408 ||
        failure.status == 429 ||
        failure.status >= 500 ||
        failure.code.contains('network') ||
        failure.code.contains('timeout') ||
        failure.code.contains('unavailable');
  }
  return false;
}

/// Validates integer minor-unit decimal string without ever parsing as `double`/`num`.
MoneyDto? parseExactMinorMoney(String rawMinor, String currency) {
  final cleaned = rawMinor.replaceAll(RegExp(r'\s+'), '');
  if (!RegExp(r'^(?:0|[1-9][0-9]{0,18})$').hasMatch(cleaned)) return null;
  final ccy = currency.trim().toUpperCase();
  if (!RegExp(r'^[A-Z]{3}$').hasMatch(ccy)) return null;
  return MoneyDto.fromJson(<String, Object?>{'minor': cleaned, 'currency': ccy});
}

/// Persistent client state for OCR correction & scan-EDO match comparison.
class OcrReviewController extends ChangeNotifier {
  OcrReviewController({this.allowUpload = true});

  bool allowUpload;
  OcrPanelStage stage = OcrPanelStage.idle;
  bool busy = false;
  bool panelOpen = false;
  bool narrowDetailsOpen = false;
  bool isForbidden = false;
  bool missingDocBlocked = false;

  String activeOrgId = '';
  String activeRole = '';
  String permissionsVersion = '';
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;
  String attemptKey = '';
  String lastConfirmedRevision = '';
  String selectedLineId = '';
  String draftLineMinorText = '';
  String draftCurrency = 'RUB';
  String chosenBasisArtifactId = '';
  String errorMessage = '';
  String errorCode = '';
  String supportRef = '';
  String uploadError = '';
  String notice = '';

  int effectCount = 0;
  int _epoch = 0;
  OcrDocumentSnapshotDto? _snapshot;
  OcrDocumentSnapshotDto? _serverConflictSnapshot;

  OcrDocumentSnapshotDto? get snapshot => isForbidden ? null : _snapshot;
  OcrDocumentSnapshotDto? get serverConflictSnapshot => isForbidden ? null : _serverConflictSnapshot;
  bool get hasPendingOutcome => stage == OcrPanelStage.pendingUnknown && attemptKey.isNotEmpty;

  OcrLineDto? get selectedLine {
    final s = snapshot;
    if (s == null || s.lines.isEmpty) return null;
    if (selectedLineId.isNotEmpty) {
      for (final line in s.lines) {
        if (line.lineId == selectedLineId) return line;
      }
    }
    return s.lines.first;
  }

  /// Switches organization or role, clearing all protected previews, drafts, and foreign links.
  void resetForScope({
    required String orgId,
    required String role,
    String permissionsVersion = '',
    String? clientVersion,
  }) {
    var compatChanged = false;
    if (clientVersion != null && clientVersion.trim().isNotEmpty) {
      final trimmed = clientVersion.trim();
      if (trimmed != this.clientVersion) {
        this.clientVersion = trimmed;
        compatibility = evaluateClientVersionCompatibility(trimmed);
        incompatibleReadOnly = compatibility.blocksWrite;
        compatibilityPrompt = compatibility.actionPrompt;
        compatChanged = true;
      }
    }
    if (activeOrgId == orgId &&
        activeRole == role &&
        this.permissionsVersion == permissionsVersion) {
      if (compatChanged) notifyListeners();
      return;
    }
    _epoch++;
    activeOrgId = orgId;
    activeRole = role;
    this.permissionsVersion = permissionsVersion;
    _clearProtectedData();
    attemptKey = '';
    lastConfirmedRevision = '';
    selectedLineId = '';
    draftLineMinorText = '';
    chosenBasisArtifactId = '';
    errorMessage = '';
    errorCode = '';
    supportRef = '';
    uploadError = '';
    notice = '';
    isForbidden = false;
    missingDocBlocked = false;
    narrowDetailsOpen = false;
    busy = false;
    stage = OcrPanelStage.idle;
    notifyListeners();
  }

  void setRollbackAllowUpload(bool allowed) {
    allowUpload = allowed;
    notifyListeners();
  }

  void openPanel() {
    panelOpen = true;
    notifyListeners();
  }

  void closePanel() {
    // Preserve draft edits, selectedLineId, and pendingUnknown outcome outside the panel widget.
    panelOpen = false;
    narrowDetailsOpen = false;
    notifyListeners();
  }

  void selectLine(String lineId, {bool openNarrowDetails = false}) {
    final s = snapshot;
    if (s == null) return;
    selectedLineId = lineId;
    for (final line in s.lines) {
      if (line.lineId == lineId) {
        draftLineMinorText = line.effectiveAmount.minorString;
        draftCurrency = line.effectiveAmount.currency;
        break;
      }
    }
    if (openNarrowDetails) {
      narrowDetailsOpen = true;
    }
    notifyListeners();
  }

  void closeNarrowDetails() {
    narrowDetailsOpen = false;
    notifyListeners();
  }

  void updateDraftMinor(String value) {
    draftLineMinorText = value;
    notifyListeners();
  }

  void selectBasisArtifact(String artifactId) {
    chosenBasisArtifactId = artifactId;
    notifyListeners();
  }

  void _clearProtectedData() {
    _snapshot = null;
    _serverConflictSnapshot = null;
  }

  void _applyFailure(Object failure, {required bool preserveAttempt}) {
    busy = false;
    if (failure is ProblemDetails &&
        (failure.status == 426 || failure.code == 'aifina.contract.incompatible_version')) {
      incompatibleReadOnly = true;
      compatibilityPrompt = kIncompatibleClientVersionPrompt;
      errorCode = failure.code.isNotEmpty ? failure.code : 'aifina.contract.incompatible_version';
      supportRef = failure.traceId;
      errorMessage = kIncompatibleClientVersionPrompt;
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    if (_isAuthProblem(failure)) {
      isForbidden = true;
      _clearProtectedData();
      // Never retain thumbnail, field values, or foreign links after revocation.
      draftLineMinorText = '';
      chosenBasisArtifactId = '';
      selectedLineId = '';
      uploadError = '';
      errorCode = failure is ProblemDetails ? failure.code : 'aifina.authz.access_denied';
      supportRef = failure is ProblemDetails ? failure.traceId : '';
      errorMessage = 'Доступ к документу и оригиналам отозван. Запросите новое разрешение.';
      stage = OcrPanelStage.forbidden;
      notifyListeners();
      return;
    }
    if (_isConflictProblem(failure)) {
      errorCode = failure is ProblemDetails ? failure.code : 'aifina.docs.conflict';
      supportRef = failure is ProblemDetails ? failure.traceId : '';
      errorMessage = 'Обнаружено одновременное изменение документа. Сравните с актуальной редакцией.';
      stage = OcrPanelStage.conflict;
      notifyListeners();
      return;
    }
    if (failure is ProblemDetails && failure.status == 404) {
      missingDocBlocked = true;
      _clearProtectedData();
      errorCode = failure.code;
      supportRef = failure.traceId;
      errorMessage = 'Документ не найден в текущей организации. Автоподмена запрещена.';
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    if (_isNetworkOrUnavailable(failure)) {
      errorCode = failure is ProblemDetails ? failure.code : 'aifina.infra.upstream_unavailable';
      supportRef = failure is ProblemDetails ? failure.traceId : '';
      errorMessage = 'Сохранение прервано. Черновик и ключ попытки сохранены — проверьте результат.';
      if (!preserveAttempt) {
        attemptKey = '';
      }
      stage = OcrPanelStage.pendingUnknown;
      notifyListeners();
      return;
    }
    errorCode = failure is ProblemDetails ? failure.code : 'aifina.docs.invalid_file';
    supportRef = failure is ProblemDetails ? failure.traceId : '';
    errorMessage = failure is ProblemDetails ? failure.detail : 'Не удалось обработать файл.';
    stage = OcrPanelStage.error;
    notifyListeners();
  }

  void _applySnapshot(OcrDocumentSnapshotDto snap, {required bool resetDraftText}) {
    isForbidden = false;
    missingDocBlocked = false;
    _snapshot = snap;
    _serverConflictSnapshot = null;
    permissionsVersion = snap.permissionsVersion;
    lastConfirmedRevision = snap.revision;
    if (snap.selectedBasisArtifactId.isNotEmpty) {
      chosenBasisArtifactId = snap.selectedBasisArtifactId;
    }
    if (snap.lines.isNotEmpty) {
      final hasSelected = snap.lines.any((l) => l.lineId == selectedLineId);
      final target = hasSelected
          ? snap.lines.firstWhere((l) => l.lineId == selectedLineId)
          : snap.lines.first;
      selectedLineId = target.lineId;
      if (resetDraftText || draftLineMinorText.isEmpty) {
        draftLineMinorText = target.effectiveAmount.minorString;
        draftCurrency = target.effectiveAmount.currency;
      }
    }
    stage = snap.dedupStatus == DedupMatchStatus.hardBlock
        ? OcrPanelStage.comparing
        : OcrPanelStage.reviewing;
  }

  Future<void> upload({
    required OcrReviewDataSource source,
    required String fileName,
    required String sha256Hex,
    required String mimeType,
    required String newAttemptKey,
    String? replaceDocId,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    if (!allowUpload) {
      notice = 'Режим возврата: загрузка новых файлов отключена. Доступен просмотр и ручной путь.';
      notifyListeners();
      return;
    }
    final epoch = ++_epoch;
    busy = true;
    panelOpen = true;
    uploadError = '';
    errorMessage = '';
    notice = '';
    attemptKey = newAttemptKey;
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final result = await source.uploadFile(
        orgId: activeOrgId,
        fileName: fileName,
        sha256Hex: sha256Hex,
        mimeType: mimeType,
        attemptKey: newAttemptKey,
        replaceDocId: replaceDocId,
      );
      if (epoch != _epoch) return;
      if (result.snapshot.orgId != activeOrgId) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:auth:org_mismatch',
          status: 403,
          code: 'aifina.auth.org_mismatch',
          title: 'Org mismatch',
          detail: 'Ответ относится к другой организации.',
          traceId: '',
        );
      }
      busy = false;
      _applySnapshot(result.snapshot, resetDraftText: !result.deduplicated);
      if (result.snapshot.sources.any((s) => s.unreadable)) {
        uploadError = 'Файл нечитаем. Выберите замену для распознавания.';
      }
      if (result.deduplicated) {
        notice = 'Найден существующий черновик по байтам файла. Подтверждённая правка сохранена.';
      }
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (e is ProblemDetails && e.status == 422) {
        busy = false;
        uploadError = e.detail.isNotEmpty ? e.detail : 'Файл нечитаем. Замените файл.';
        stage = _snapshot == null ? OcrPanelStage.error : OcrPanelStage.reviewing;
        notifyListeners();
        return;
      }
      _applyFailure(e, preserveAttempt: true);
    }
  }

  Future<void> saveCorrection({
    required OcrReviewDataSource source,
    required String newAttemptKey,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    final s = snapshot;
    final line = selectedLine;
    if (s == null || line == null) return;
    final parsed = parseExactMinorMoney(draftLineMinorText, draftCurrency);
    if (parsed == null) {
      errorMessage = 'Укажите точную сумму в минимальных единицах (без дробной части).';
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    final epoch = ++_epoch;
    busy = true;
    errorMessage = '';
    notice = '';
    attemptKey = newAttemptKey;
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final result = await source.confirmLineCorrection(
        orgId: activeOrgId,
        docId: s.docId,
        lineId: line.lineId,
        confirmedAmount: parsed,
        expectedRevision: s.revision,
        attemptKey: newAttemptKey,
      );
      if (epoch != _epoch) return;
      busy = false;
      if (!result.replayed) effectCount++;
      _applySnapshot(result.snapshot, resetDraftText: true);
      notice = result.replayed
          ? 'Повтор: подтверждённая сумма сохранена без повторной записи.'
          : 'Подтверждённая сумма сохранена.';
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      if (_isConflictProblem(e)) {
        try {
          final latest = await source.readDocument(orgId: activeOrgId, docId: s.docId);
          if (epoch == _epoch && latest.orgId == activeOrgId) {
            _serverConflictSnapshot = latest;
          }
        } catch (_) {}
      }
      _applyFailure(e, preserveAttempt: true);
    }
  }

  Future<void> recover({required OcrReviewDataSource source}) async {
    if (attemptKey.isEmpty) return;
    final epoch = ++_epoch;
    busy = true;
    errorMessage = '';
    notice = '';
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final found = await source.recoverByAttemptKey(orgId: activeOrgId, attemptKey: attemptKey);
      if (epoch != _epoch) return;
      busy = false;
      if (found == null) {
        errorMessage = 'Сохранённой попытки не найдено. Проверьте черновик перед повтором.';
        stage = OcrPanelStage.error;
      } else {
        _applySnapshot(found.snapshot, resetDraftText: false);
        notice = 'Восстановлен сохранённый результат по ключу попытки.';
      }
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _applyFailure(e, preserveAttempt: true);
    }
  }

  Future<void> refreshDocument({required OcrReviewDataSource source, String? docId}) async {
    final targetDoc = docId ?? _snapshot?.docId ?? '';
    if (targetDoc.isEmpty) return;
    final epoch = ++_epoch;
    busy = true;
    errorMessage = '';
    notice = '';
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final latest = await source.readDocument(orgId: activeOrgId, docId: targetDoc);
      if (epoch != _epoch) return;
      if (latest.orgId != activeOrgId) {
        throw const ProblemDetails(
          type: 'urn:aifina:problem:auth:org_mismatch',
          status: 403,
          code: 'aifina.auth.org_mismatch',
          title: 'Org mismatch',
          detail: 'Ответ относится к другой организации.',
          traceId: '',
        );
      }
      busy = false;
      _applySnapshot(latest, resetDraftText: true);
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _applyFailure(e, preserveAttempt: true);
    }
  }

  Future<void> openMatchComparison({required OcrReviewDataSource source}) async {
    await refreshDocument(source: source);
    if (!isForbidden && _snapshot != null && stage != OcrPanelStage.error) {
      stage = OcrPanelStage.comparing;
      notifyListeners();
    }
  }

  Future<void> confirmMatchBasis({
    required OcrReviewDataSource source,
    required String newAttemptKey,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    final s = snapshot;
    if (s == null || chosenBasisArtifactId.isEmpty) return;
    final epoch = ++_epoch;
    busy = true;
    attemptKey = newAttemptKey;
    errorMessage = '';
    notice = '';
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final result = await source.resolveMatchBasis(
        orgId: activeOrgId,
        docId: s.docId,
        chosenArtifactId: chosenBasisArtifactId,
        expectedRevision: s.revision,
        attemptKey: newAttemptKey,
      );
      if (epoch != _epoch) return;
      busy = false;
      if (!result.replayed) effectCount++;
      _applySnapshot(result.snapshot, resetDraftText: true);
      notice = 'Выбрано основание ручного решения.';
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _applyFailure(e, preserveAttempt: true);
    }
  }

  Future<void> post({
    required OcrReviewDataSource source,
    required String newAttemptKey,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      stage = OcrPanelStage.error;
      notifyListeners();
      return;
    }
    final s = snapshot;
    if (s == null) return;
    final epoch = ++_epoch;
    busy = true;
    attemptKey = newAttemptKey;
    errorMessage = '';
    notice = '';
    stage = OcrPanelStage.loading;
    notifyListeners();
    try {
      final result = await source.postDocument(
        orgId: activeOrgId,
        docId: s.docId,
        expectedRevision: s.revision,
        attemptKey: newAttemptKey,
      );
      if (epoch != _epoch) return;
      busy = false;
      if (!result.replayed) effectCount++;
      _applySnapshot(result.snapshot, resetDraftText: true);
      notice = result.replayed
          ? 'Повтор: проводка уже подтверждена (одна группа).'
          : 'Документ проведён отдельной командой.';
      notifyListeners();
    } catch (e) {
      if (epoch != _epoch) return;
      _applyFailure(e, preserveAttempt: true);
    }
  }
}
