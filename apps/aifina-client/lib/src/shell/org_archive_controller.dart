/// Host-side state controller and contracts for organization full-archive export
/// (`I36c`, Z92/Z94), strictly separated from filtered report exports (`reports.osv`).
///
/// Mirrors the verified backend contract in `crates/aifina-api/src/routes/org_archive.rs`:
/// - `POST /api/v1/org/archive/exports`
/// - `GET /api/v1/org/archive/exports/{exportId}`
/// - `GET /api/v1/org/archive/exports/{exportId}/parts/{partIndex}`
/// - `POST /api/v1/org/archive/exports/{exportId}/revoke`
/// - `POST /api/v1/org/archive/exports/{exportId}/reauthorize`
/// - `POST /api/v1/org/archive/exports/{exportId}/close`
/// - `GET /api/v1/org/archive/exports/{exportId}/history`
///
/// Zero `double`/`num` for money (decimal minor-unit strings only).
/// State lives outside destroyed panel widgets so layout resizes (1365/1366/1367 px)
/// and panel close/reopen preserve drafts, `idempotencyKey`, and `unknownOutcome`.
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'org_archive_models.dart';

export 'org_archive_models.dart';

/// Host-side controller owned by `AfDualPersonaShell` state so layout switches
/// and panel collapse/reopen never lose pending/unknown-outcome state or drafts.
final class OrgArchiveController {
  OrgArchiveController({OrgArchiveTaskStore? taskStore})
    : _taskStore = taskStore ?? InMemoryOrgArchiveTaskStore();

  OrgArchiveTaskStore _taskStore;
  final TextEditingController snapshotPositionController = TextEditingController(text: '40');
  final TextEditingController postTerminationAuthRefController = TextEditingController();

  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _orgId = '';
  String _role = '';
  String _permissionsVersion = '';
  String _idempotencyKey = '';
  bool _busy = false;
  bool _unknownOutcome = false;
  ArchiveExportSummary? _task;
  ArchiveExportHistory? _history;
  final Map<int, ({int sizeBytes, bool verified})> _downloadedParts =
      <int, ({int sizeBytes, bool verified})>{};
  String _errorCode = '';
  String _errorText = '';
  String _errorSupportRef = '';
  ArchiveLastConfirmedOp? _lastConfirmedOp;

  int get contextEpoch => _contextEpoch;
  String get orgId => _orgId;
  String get role => _role;
  String get idempotencyKey => _idempotencyKey;
  bool get busy => _busy;
  bool get unknownOutcome => _unknownOutcome;
  ArchiveExportSummary? get task => _task;
  ArchiveExportHistory? get history => _history;
  Map<int, ({int sizeBytes, bool verified})> get downloadedParts =>
      Map<int, ({int sizeBytes, bool verified})>.unmodifiable(_downloadedParts);
  String get errorCode => _errorCode;
  String get errorText => _errorText;
  String get errorSupportRef => _errorSupportRef;
  ArchiveLastConfirmedOp? get lastConfirmedOp => _lastConfirmedOp;

  void attachTaskStore(OrgArchiveTaskStore? store) {
    if (store != null) _taskStore = store;
  }

  void dispose() {
    snapshotPositionController.dispose();
    postTerminationAuthRefController.dispose();
  }

  bool isExpired(int nowUtcSecs, {int? assignmentValidToSecs}) {
    if (_task != null && nowUtcSecs > _task!.expiresAtUtc) return true;
    if (assignmentValidToSecs != null && nowUtcSecs > assignmentValidToSecs) return true;
    return false;
  }

  bool downloadsAllowed(int nowUtcSecs, {int? assignmentValidToSecs}) =>
      _task != null &&
      !_task!.closed &&
      _task!.grantActive &&
      !isExpired(nowUtcSecs, assignmentValidToSecs: assignmentValidToSecs) &&
      _errorCode.isEmpty;

  String statusLabel(int nowUtcSecs, {int? assignmentValidToSecs}) {
    final t = _task;
    if (t == null) return _unknownOutcome ? 'Ожидает сверки' : 'Не запрошена';
    if (t.closed) return 'Закрыта владельцем';
    if (isExpired(nowUtcSecs, assignmentValidToSecs: assignmentValidToSecs)) return 'Срок истёк';
    if (!t.grantActive) return 'Допуск отозван';
    if (t.completeness == 'incomplete') return 'Неполный комплект';
    return 'Готова к получению';
  }

  String fileCheckLabel() {
    final t = _task;
    if (t == null) return 'Нет данных';
    final count = _downloadedParts.length;
    if (count == 0) return 'Ожидает загрузки частей';
    if (count < t.partCount) return 'Получено частей: $count из ${t.partCount}';
    return 'Проверено (${t.bundleVersion})';
  }

  void persistPointer() {
    if (_orgId.isEmpty) return;
    _taskStore.write(
      _orgId,
      SavedArchiveTaskRef(
        exportId: _task?.exportId ?? '',
        idempotencyKey: _idempotencyKey,
        postTerminationAuthRef: postTerminationAuthRefController.text.trim(),
      ),
    );
  }

  void syncContext({
    required String orgId,
    required String role,
    required String permissionsVersion,
  }) {
    final changed =
        orgId != _orgId || role != _role || permissionsVersion != _permissionsVersion;
    if (!changed) return;
    final orgChanged = orgId != _orgId;
    ++_contextEpoch;
    ++_requestSeq;
    _orgId = orgId;
    _role = role;
    _permissionsVersion = permissionsVersion;
    _busy = false;
    _task = null;
    _history = null;
    _downloadedParts.clear();
    _errorCode = '';
    _errorText = '';
    _errorSupportRef = '';
    _lastConfirmedOp = null;
    _unknownOutcome = false;
    if (orgChanged) {
      _idempotencyKey = '';
      postTerminationAuthRefController.clear();
    }
    final saved = _orgId.isNotEmpty ? _taskStore.read(_orgId) : null;
    if (saved != null) {
      if (saved.postTerminationAuthRef.isNotEmpty) {
        postTerminationAuthRefController.text = saved.postTerminationAuthRef;
      }
      if (saved.idempotencyKey.isNotEmpty) {
        _idempotencyKey = saved.idempotencyKey;
      }
    }
  }

  /// Clears all visible protected archive state immediately on revocation, mismatch, or pause.
  void clearOnRevocationOrPause() {
    ++_contextEpoch;
    ++_requestSeq;
    _busy = false;
    _task = null;
    _history = null;
    _downloadedParts.clear();
    _errorCode = '';
    _errorText = '';
    _errorSupportRef = '';
    _lastConfirmedOp = null;
    _unknownOutcome = false;
  }

  void _applyFailure(Object failure) {
    // Always discard unverified partial downloads immediately on failure.
    _downloadedParts.clear();
    if (failure is OrgArchiveProblemException) {
      _errorCode = failure.code;
      _errorText = failure.detail;
      _errorSupportRef = failure.traceId;
      _unknownOutcome = failure.status == 0 ||
          failure.status == 408 ||
          failure.status == 429 ||
          failure.status >= 500;
      if (failure.code == 'aifina.archive.org_mismatch') {
        _lastConfirmedOp = null;
      } else if (failure.lastConfirmedOp != null) {
        _lastConfirmedOp = failure.lastConfirmedOp;
      }
      if (failure.status == 401 ||
          failure.status == 403 ||
          failure.code == 'aifina.archive.org_mismatch') {
        _task = null;
        _history = null;
      }
      return;
    }
    if (failure is ProblemDetails) {
      _errorCode = failure.code;
      _errorText = failure.detail;
      _errorSupportRef = failure.traceId;
      _unknownOutcome = failure.retryable ||
          failure.status == 0 ||
          failure.status == 408 ||
          failure.status == 429 ||
          failure.status >= 500;
      if (failure.code == 'aifina.archive.org_mismatch') {
        _lastConfirmedOp = null;
      }
      if (failure.status == 401 ||
          failure.status == 403 ||
          failure.code == 'aifina.archive.org_mismatch') {
        _task = null;
        _history = null;
      }
      return;
    }
    if (failure is TimeoutException || failure is IOException) {
      _errorCode = 'aifina.archive.unavailable';
      _errorText = 'Служба выгрузки архива временно недоступна. Повторите проверку права.';
      _errorSupportRef = '';
      _unknownOutcome = true;
      return;
    }
    _errorCode = 'aifina.archive.unavailable';
    _errorText = 'Служба выгрузки архива временно недоступна.';
    _errorSupportRef = '';
    _unknownOutcome = true;
  }

  void _rejectOrgMismatch() {
    _applyFailure(
      const OrgArchiveProblemException(
        status: 403,
        code: 'aifina.archive.org_mismatch',
        detail: 'Ответ принадлежит другой организации. Отображение остановлено.',
      ),
    );
  }

  Future<void> restoreSavedTask(
    OrgArchiveDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null || _orgId.isEmpty) return;
    final saved = _taskStore.read(_orgId);
    if (saved == null) return;
    if (saved.postTerminationAuthRef.isNotEmpty &&
        postTerminationAuthRefController.text.isEmpty) {
      postTerminationAuthRefController.text = saved.postTerminationAuthRef;
    }
    if (saved.idempotencyKey.isNotEmpty && _idempotencyKey.isEmpty) {
      _idempotencyKey = saved.idempotencyKey;
    }
    if (saved.exportId.isEmpty) return;
    await _runStatusFetch(source, saved.exportId, onChanged: onChanged);
  }

  Future<void> requestExport(
    OrgArchiveDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null || _orgId.isEmpty) return;
    final pos = int.tryParse(snapshotPositionController.text.trim());
    if (pos == null || pos < 0) {
      _errorCode = 'aifina.validation.invalid_payload';
      _errorText = 'Укажите корректную позицию снимка.';
      onChanged();
      return;
    }
    if (_idempotencyKey.isEmpty) {
      _idempotencyKey = makeArchiveIdempotencyKey('org-archive-$_orgId-$pos');
    }
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    _errorCode = '';
    _errorText = '';
    _errorSupportRef = '';
    onChanged();
    try {
      final res = await source.createExport(
        orgId: reqOrg,
        idempotencyKey: _idempotencyKey,
        snapshotPosition: pos,
        postTerminationAuthRef: postTerminationAuthRefController.text.trim().isEmpty
            ? null
            : postTerminationAuthRefController.text.trim(),
      );
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      if (res.orgId != reqOrg) {
        _rejectOrgMismatch();
        return;
      }
      _task = res;
      _lastConfirmedOp = res.lastConfirmedOp;
      _unknownOutcome = false;
      persistPointer();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _applyFailure(e);
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }

  Future<void> reverifyStatus(
    OrgArchiveDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null || _orgId.isEmpty) return;
    final targetId = _task?.exportId ?? _taskStore.read(_orgId)?.exportId ?? '';
    if (targetId.isEmpty) {
      await requestExport(source, onChanged: onChanged);
      return;
    }
    await _runStatusFetch(source, targetId, onChanged: onChanged);
  }

  Future<void> _runStatusFetch(
    OrgArchiveDataSource source,
    String exportId, {
    required VoidCallback onChanged,
  }) async {
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    _errorCode = '';
    _errorText = '';
    _errorSupportRef = '';
    onChanged();
    try {
      final res = await source.getStatus(orgId: reqOrg, exportId: exportId);
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      if (res.orgId != reqOrg) {
        _rejectOrgMismatch();
        return;
      }
      _task = res;
      _lastConfirmedOp = res.lastConfirmedOp;
      _unknownOutcome = false;
    } catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _applyFailure(e);
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }

  Future<void> downloadPart(
    OrgArchiveDataSource? source, {
    required int partIndex,
    required int nowUtcSecs,
    int? assignmentValidToSecs,
    required VoidCallback onChanged,
  }) async {
    final current = _task;
    if (source == null ||
        _orgId.isEmpty ||
        current == null ||
        !downloadsAllowed(nowUtcSecs, assignmentValidToSecs: assignmentValidToSecs)) {
      return;
    }
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    _errorCode = '';
    _errorText = '';
    _errorSupportRef = '';
    onChanged();
    try {
      final part = await source.downloadPart(
        orgId: reqOrg,
        exportId: current.exportId,
        partIndex: partIndex,
      );
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _downloadedParts[partIndex] = (sizeBytes: part.bytes.length, verified: true);
    } catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _applyFailure(e);
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }

  Future<void> closeExport(
    OrgArchiveDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    final current = _task;
    if (source == null || _orgId.isEmpty || current == null) return;
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    onChanged();
    try {
      final res = await source.closeExport(orgId: reqOrg, exportId: current.exportId);
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      if (res.orgId != reqOrg) {
        _rejectOrgMismatch();
        return;
      }
      _task = res;
      _downloadedParts.clear();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _applyFailure(e);
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }

  Future<void> loadHistory(
    OrgArchiveDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    final current = _task;
    if (source == null || _orgId.isEmpty || current == null) return;
    final epoch = _contextEpoch;
    final seq = ++_requestSeq;
    final reqOrg = _orgId;
    _busy = true;
    onChanged();
    try {
      final res = await source.getHistory(orgId: reqOrg, exportId: current.exportId);
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      if (res.orgId != reqOrg) {
        _rejectOrgMismatch();
        return;
      }
      _history = res;
    } catch (e) {
      if (epoch != _contextEpoch || seq != _requestSeq) return;
      _applyFailure(e);
    } finally {
      if (epoch == _contextEpoch && seq == _requestSeq) {
        _busy = false;
        onChanged();
      }
    }
  }
}
