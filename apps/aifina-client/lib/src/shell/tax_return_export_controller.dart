/// Host-side controller for statutory tax return drill-down and file export (`J28a`).
///
/// Mirrors the live Rust `ru.tks.export` contract in
/// `crates/aifina-store-sqlite/src/engines/tks/submission_orchestrator.rs`:
/// - `aggregateId`, `status` (`READY_FOR_SIGN` | `FILED_LOCKED`), `contentSha256`,
///   `formVersion`, `formKnd`, `xmlB64`, `pdfB64`, `historical`, `signingAllowed`,
///   `archiveAccess`, optional `authorityCode`, optional `digestToSign` (omitted on `FILED_LOCKED`).
/// - Strictly read-only: zero sign/submit/push actions (`tax.declaration.sign_submit` never called).
/// - Strict integer money via canonical decimal strings (`BigInt`), zero `double`/`num`.
/// - Pending/unknown-outcome state lives outside destroyed widgets so resize and panel close
///   preserve `attemptKey`, selected row, filter query, and return focus target.
library;

import 'package:flutter/foundation.dart' show VoidCallback;

import '../transport/aifina_transport.dart';

const String kTaxReturnExportScreenId = 'aifina.taxes.check_calculation';
const String kTaxReturnExportViewKey = 'ru.tks.export';
const String kArchiveExportAbility = 'doc.archive.export_93nk';
const String kTaxReturnUnconfiguredMsg =
    'Источник расчётов и выгрузки деклараций не подключён. Действие «Выгрузить файл» закрыто.';
const String kTaxReturnForbiddenMsg =
    'Доступ к полной форме декларации закрыт (требуются tax.register.read, report.export.download и полный состав направлений).';
const String kTaxReturnBindingMismatchMsg =
    'Заголовок расчёта и выгруженный файл относятся к разным срезам. Выдача остановлена.';
const String kTaxReturnArchiveDeniedMsg =
    'Файл отчёта не открывает архив первичных документов. Для архива требуется отдельное право doc.archive.export_93nk.';
const String kTaxReturnObjectVanishedMsg =
    'Выбранный снимок больше недоступен в текущем контексте. Автоподмена другой версией запрещена.';

final RegExp _kMinorStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _kSha256HexRe = RegExp(r'^[0-9a-f]{64}$');

enum TaxReturnStatus {
  readyForSign('READY_FOR_SIGN'),
  filedLocked('FILED_LOCKED'),
  rejected('REJECTED'),
  draft('DRAFT');

  const TaxReturnStatus(this.wire);
  final String wire;

  static TaxReturnStatus? parse(String raw) {
    for (final value in values) {
      if (value.wire == raw) return value;
    }
    return null;
  }
}

enum TaxReturnViewStatus { idle, unconfigured, loading, ok, empty, forbidden, unavailable, error }

enum TaxReturnDetailPanel { none, register, operation, errors, archive }

enum TaxReturnErrorKind { incompleteInputs, criticalRefusal, bindingMismatch, other }

/// Canonical ISO-4217 minor-unit money (`BigInt` / decimal string, never `double`/`num`).
final class TaxReturnMoney {
  const TaxReturnMoney({required this.minor, required this.currency});

  final String minor;
  final String currency;

  bool get isValid => _kMinorStrRe.hasMatch(minor) && currency.length == 3;
  BigInt get minorBigInt => BigInt.parse(minor);
  String get display => minor.isEmpty ? '—' : '$minor коп. $currency';
}

final class TaxReturnControlIssue {
  const TaxReturnControlIssue({
    required this.code,
    required this.kind,
    required this.section,
    required this.message,
  });

  final String code;
  final TaxReturnErrorKind kind;
  final String section;
  final String message;
}

final class TaxReturnRegisterLink {
  const TaxReturnRegisterLink({
    required this.registerId,
    required this.title,
    required this.ruleCode,
    required this.periodSlice,
    required this.baseAmount,
    required this.taxAmount,
    required this.operationId,
    required this.operationLabel,
    this.operationAccessible = true,
  });

  final String registerId;
  final String title;
  final String ruleCode;
  final String periodSlice;
  final TaxReturnMoney baseAmount;
  final TaxReturnMoney taxAmount;
  final String operationId;
  final String operationLabel;
  final bool operationAccessible;
}

final class TaxReturnSnapshotItem {
  const TaxReturnSnapshotItem({
    required this.returnId,
    required this.label,
    required this.orgId,
    required this.formKnd,
    required this.formVersion,
    required this.reportingPeriod,
    required this.monthSlice,
    required this.ruleRevision,
    required this.status,
    required this.contentSha256,
    required this.baseAmount,
    required this.taxAmount,
    required this.receiptId,
    required this.registers,
    this.deltaFromPrevious,
    this.issues = const <TaxReturnControlIssue>[],
  });

  final String returnId;
  final String label;
  final String orgId;
  final String formKnd;
  final String formVersion;
  final String reportingPeriod;
  final String monthSlice;
  final String ruleRevision;
  final TaxReturnStatus status;
  final String contentSha256;
  final TaxReturnMoney baseAmount;
  final TaxReturnMoney taxAmount;
  final TaxReturnMoney? deltaFromPrevious;
  final String receiptId;
  final List<TaxReturnRegisterLink> registers;
  final List<TaxReturnControlIssue> issues;

  bool get isHistorical => status == TaxReturnStatus.filedLocked;
  bool get hasValidDigest => _kSha256HexRe.hasMatch(contentSha256);
}

final class TaxReturnExportArtifact {
  const TaxReturnExportArtifact({
    required this.aggregateId,
    required this.status,
    required this.contentSha256,
    required this.formVersion,
    required this.formKnd,
    required this.xmlB64,
    required this.pdfB64,
    required this.historical,
    required this.signingAllowed,
    required this.archiveAccess,
    this.authorityCode = '',
    this.digestToSign,
  });

  final String aggregateId;
  final TaxReturnStatus status;
  final String contentSha256;
  final String formVersion;
  final String formKnd;
  final String xmlB64;
  final String pdfB64;
  final bool historical;
  final bool signingAllowed;
  final bool archiveAccess;
  final String authorityCode;
  final String? digestToSign;

  factory TaxReturnExportArtifact.fromWire(Map<String, Object?> raw) {
    final id = '${raw['aggregateId'] ?? ''}';
    final statusRaw = '${raw['status'] ?? ''}';
    final status = TaxReturnStatus.parse(statusRaw);
    final sha = '${raw['contentSha256'] ?? ''}';
    final xml = '${raw['xmlB64'] ?? ''}';
    final pdf = '${raw['pdfB64'] ?? ''}';
    if (id.isEmpty || status == null || !_kSha256HexRe.hasMatch(sha) || xml.isEmpty || pdf.isEmpty) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_export',
        code: 'aifina.client.invalid_response',
        title: 'Invalid export payload',
        detail: 'ru.tks.export response is missing required snapshot fields',
        status: 502,
      );
    }
    return TaxReturnExportArtifact(
      aggregateId: id,
      status: status,
      contentSha256: sha,
      formVersion: '${raw['formVersion'] ?? ''}',
      formKnd: '${raw['formKnd'] ?? ''}',
      xmlB64: xml,
      pdfB64: pdf,
      historical: raw['historical'] == true,
      signingAllowed: raw['signingAllowed'] == true,
      archiveAccess: raw['archiveAccess'] == true,
      authorityCode: '${raw['authorityCode'] ?? ''}',
      digestToSign: raw['digestToSign'] is String ? raw['digestToSign'] as String : null,
    );
  }
}

final class TaxReturnPendingExport {
  const TaxReturnPendingExport({
    required this.attemptKey,
    required this.returnId,
    required this.expectedSha256,
    required this.errorCode,
    required this.message,
  });

  final String attemptKey;
  final String returnId;
  final String expectedSha256;
  final String errorCode;
  final String message;
}

final class TaxReturnArchiveSummary {
  const TaxReturnArchiveSummary({
    required this.archiveId,
    required this.originalCount,
    required this.totalMinor,
    required this.currency,
  });

  final String archiveId;
  final int originalCount;
  final String totalMinor;
  final String currency;
}

/// Strictly read-only data source backed by core `SemanticQuery` (`ru.tks.export`) and archive checks.
abstract interface class TaxReturnExportDataSource {
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  });

  Future<Map<String, Object?>> exportReturn({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String attemptKey,
    required String permissionsVersion,
  });

  Future<Map<String, Object?>?> reconcileExport({
    required String orgId,
    required String attemptKey,
    required String permissionsVersion,
  });

  Future<TaxReturnArchiveSummary> inspectArchive({
    required String orgId,
    required String permissionsVersion,
  });
}

bool _isAuthFailure(Object error) {
  if (error is! ProblemDetails) return false;
  return error.status == 401 ||
      error.status == 403 ||
      error.code.startsWith('aifina.auth.') ||
      error.code.startsWith('aifina.authz.');
}

bool _isNetworkOr503(Object error) {
  if (error is! ProblemDetails) return false;
  return error.retryable || error.status == 0 || error.status == 408 || error.status == 503;
}

String _safeCode(Object error) => error is ProblemDetails ? error.code : 'aifina.client.error';
String _safeDetail(Object error) => error is ProblemDetails ? error.detail : '$error';
String _safeTrace(Object error) => error is ProblemDetails ? error.traceId : '';

/// Host-side state controller kept outside destroyed widgets across resize, navigation, and back.
final class TaxReturnExportController {
  int _contextEpoch = 0;
  int _reqSeq = 0;
  String _orgId = '';
  String _roleId = '';
  String _permissionsVersion = '';
  String _filterQuery = '';
  String _selectedReturnId = '';
  String _selectedRegisterId = '';
  String _returnFocusId = '';
  TaxReturnViewStatus _status = TaxReturnViewStatus.idle;
  TaxReturnDetailPanel _detailPanel = TaxReturnDetailPanel.none;
  List<TaxReturnSnapshotItem> _snapshots = const <TaxReturnSnapshotItem>[];
  TaxReturnExportArtifact? _activeExport;
  TaxReturnPendingExport? _pendingExport;
  TaxReturnArchiveSummary? _archiveSummary;
  String _errorCode = '';
  String _errorMessage = '';
  String _supportRef = '';
  String _archiveErrorCode = '';
  String _archiveErrorMessage = '';
  bool _exporting = false;
  bool _operationDenied = false;
  int _exportAttempts = 0;

  String get orgId => _orgId;
  String get roleId => _roleId;
  String get permissionsVersion => _permissionsVersion;
  String get filterQuery => _filterQuery;
  String get selectedReturnId => _selectedReturnId;
  String get selectedRegisterId => _selectedRegisterId;
  String get returnFocusId => _returnFocusId;
  TaxReturnViewStatus get status => _status;
  TaxReturnDetailPanel get detailPanel => _detailPanel;
  List<TaxReturnSnapshotItem> get allSnapshots => List<TaxReturnSnapshotItem>.unmodifiable(_snapshots);
  TaxReturnExportArtifact? get activeExport => _activeExport;
  TaxReturnPendingExport? get pendingExport => _pendingExport;
  TaxReturnArchiveSummary? get archiveSummary => _archiveSummary;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;
  String get archiveErrorCode => _archiveErrorCode;
  String get archiveErrorMessage => _archiveErrorMessage;
  bool get exporting => _exporting;
  bool get operationDenied => _operationDenied;
  int get exportAttempts => _exportAttempts;

  List<TaxReturnSnapshotItem> get filteredSnapshots {
    final q = _filterQuery.trim().toLowerCase();
    if (q.isEmpty) return _snapshots;
    return _snapshots
        .where(
          (item) =>
              item.label.toLowerCase().contains(q) ||
              item.returnId.toLowerCase().contains(q) ||
              item.monthSlice.toLowerCase().contains(q) ||
              item.ruleRevision.toLowerCase().contains(q) ||
              item.status.wire.toLowerCase().contains(q),
        )
        .toList(growable: false);
  }

  TaxReturnSnapshotItem? get selectedSnapshot {
    if (_selectedReturnId.isEmpty) return null;
    for (final item in _snapshots) {
      if (item.returnId == _selectedReturnId) return item;
    }
    return null;
  }

  TaxReturnRegisterLink? get selectedRegister {
    final snap = selectedSnapshot;
    if (snap == null || _selectedRegisterId.isEmpty) return null;
    for (final reg in snap.registers) {
      if (reg.registerId == _selectedRegisterId) return reg;
    }
    return null;
  }

  void setFilter(String value) {
    _filterQuery = value;
  }

  void _wipeProtectedData() {
    _snapshots = const <TaxReturnSnapshotItem>[];
    _activeExport = null;
    _pendingExport = null;
    _archiveSummary = null;
    _selectedRegisterId = '';
    _detailPanel = TaxReturnDetailPanel.none;
    _archiveErrorCode = '';
    _archiveErrorMessage = '';
    _exporting = false;
    _operationDenied = false;
  }

  void clearOnContextChange({
    required String orgId,
    required String roleId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _reqSeq++;
    _orgId = orgId;
    _roleId = roleId;
    _permissionsVersion = permissionsVersion;
    _selectedReturnId = '';
    _returnFocusId = '';
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    _status = TaxReturnViewStatus.idle;
    _wipeProtectedData();
  }

  void clearOnRevocation({
    String code = 'aifina.authz.access_denied',
    String message = kTaxReturnForbiddenMsg,
    String supportRef = '',
  }) {
    _contextEpoch++;
    _reqSeq++;
    _permissionsVersion = '';
    _selectedReturnId = '';
    _wipeProtectedData();
    _status = TaxReturnViewStatus.forbidden;
    _errorCode = code;
    _errorMessage = message;
    _supportRef = supportRef;
  }

  Future<void> loadSnapshots(
    TaxReturnExportDataSource? source, {
    required String orgId,
    required String roleId,
    required String permissionsVersion,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      _wipeProtectedData();
      _status = TaxReturnViewStatus.unconfigured;
      _errorCode = 'aifina.client.unconfigured';
      _errorMessage = kTaxReturnUnconfiguredMsg;
      onChanged();
      return;
    }
    final changed =
        _orgId != orgId ||
        _roleId != roleId ||
        (_permissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _permissionsVersion != permissionsVersion);
    if (changed) {
      clearOnContextChange(
        orgId: orgId,
        roleId: roleId,
        permissionsVersion: permissionsVersion,
      );
    } else {
      _orgId = orgId;
      _roleId = roleId;
      _permissionsVersion = permissionsVersion;
    }
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    final previousSelected = _selectedReturnId;
    _status = TaxReturnViewStatus.loading;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final rows = await source.listSnapshots(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _snapshots = rows.where((r) => r.orgId == orgId).toList(growable: false);
      // Never auto-substitute a vanished selected object with another version.
      if (previousSelected.isNotEmpty &&
          !_snapshots.any((r) => r.returnId == previousSelected)) {
        _selectedReturnId = '';
        _activeExport = null;
        _selectedRegisterId = '';
        _detailPanel = TaxReturnDetailPanel.none;
        _errorCode = 'aifina.tax.snapshot_unavailable';
        _errorMessage = kTaxReturnObjectVanishedMsg;
      }
      _status = _snapshots.isEmpty ? TaxReturnViewStatus.empty : TaxReturnViewStatus.ok;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (_isAuthFailure(error)) {
        clearOnRevocation(
          code: _safeCode(error),
          message: _safeDetail(error),
          supportRef: _safeTrace(error),
        );
      } else if (_isNetworkOr503(error)) {
        _activeExport = null;
        _status = TaxReturnViewStatus.unavailable;
        _errorCode = _safeCode(error);
        _errorMessage = _safeDetail(error);
        _supportRef = _safeTrace(error);
      } else {
        _activeExport = null;
        _status = TaxReturnViewStatus.error;
        _errorCode = _safeCode(error);
        _errorMessage = _safeDetail(error);
        _supportRef = _safeTrace(error);
      }
    }
    onChanged();
  }

  void selectReturn(String returnId, {required VoidCallback onChanged}) {
    if (!_snapshots.any((item) => item.returnId == returnId)) return;
    if (_selectedReturnId != returnId) {
      _selectedReturnId = returnId;
      _returnFocusId = returnId;
      _activeExport = null;
      _selectedRegisterId = '';
      _errorCode = '';
      _errorMessage = '';
    }
    onChanged();
  }

  void openRegister(TaxReturnSnapshotItem item, TaxReturnRegisterLink reg, {required VoidCallback onChanged}) {
    _selectedReturnId = item.returnId;
    _returnFocusId = item.returnId;
    _selectedRegisterId = reg.registerId;
    _operationDenied = false;
    _detailPanel = TaxReturnDetailPanel.register;
    onChanged();
  }

  void openOperation(
    TaxReturnRegisterLink reg, {
    bool canReadPrimaryDoc = true,
    required VoidCallback onChanged,
  }) {
    _selectedRegisterId = reg.registerId;
    _operationDenied = !canReadPrimaryDoc || !reg.operationAccessible;
    _detailPanel = TaxReturnDetailPanel.operation;
    onChanged();
  }

  void openErrors(TaxReturnSnapshotItem item, {required VoidCallback onChanged}) {
    _selectedReturnId = item.returnId;
    _returnFocusId = item.returnId;
    _detailPanel = TaxReturnDetailPanel.errors;
    onChanged();
  }

  void backFromDetail({required VoidCallback onChanged}) {
    _operationDenied = false;
    if (_detailPanel == TaxReturnDetailPanel.operation) {
      _detailPanel = TaxReturnDetailPanel.register;
    } else {
      _detailPanel = TaxReturnDetailPanel.none;
    }
    onChanged();
  }

  Future<void> exportSelected(
    TaxReturnExportDataSource? source, {
    required String attemptKey,
    required VoidCallback onChanged,
  }) async {
    final snap = selectedSnapshot;
    if (snap == null) return;
    if (source == null) {
      _activeExport = null;
      _status = TaxReturnViewStatus.unconfigured;
      _errorCode = 'aifina.client.unconfigured';
      _errorMessage = kTaxReturnUnconfiguredMsg;
      onChanged();
      return;
    }
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _exporting = true;
    _exportAttempts++;
    _activeExport = null;
    _errorCode = '';
    _errorMessage = '';
    onChanged();

    try {
      final raw = await source.exportReturn(
        orgId: _orgId,
        returnId: snap.returnId,
        expectedContentSha256: snap.contentSha256,
        attemptKey: attemptKey,
        permissionsVersion: _permissionsVersion,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      final artifact = TaxReturnExportArtifact.fromWire(raw);
      // Verify header/file single-snapshot parity and never accept signing/archive flags from export.
      if (artifact.aggregateId != snap.returnId ||
          artifact.contentSha256 != snap.contentSha256 ||
          artifact.signingAllowed ||
          artifact.archiveAccess ||
          (artifact.historical && artifact.digestToSign != null)) {
        _activeExport = null;
        _pendingExport = null;
        _status = TaxReturnViewStatus.error;
        _errorCode = 'aifina.tax.return_binding_mismatch';
        _errorMessage = kTaxReturnBindingMismatchMsg;
        _exporting = false;
        onChanged();
        return;
      }
      _activeExport = artifact;
      _pendingExport = null;
      _status = TaxReturnViewStatus.ok;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (_isAuthFailure(error)) {
        clearOnRevocation(
          code: _safeCode(error),
          message: _safeDetail(error),
          supportRef: _safeTrace(error),
        );
      } else if (_isNetworkOr503(error)) {
        _activeExport = null;
        _pendingExport = TaxReturnPendingExport(
          attemptKey: attemptKey,
          returnId: snap.returnId,
          expectedSha256: snap.contentSha256,
          errorCode: _safeCode(error),
          message: _safeDetail(error),
        );
        _status = TaxReturnViewStatus.unavailable;
        _errorCode = _safeCode(error);
        _errorMessage = _safeDetail(error);
      } else {
        _activeExport = null;
        _pendingExport = null;
        _errorCode = _safeCode(error);
        _errorMessage = _safeDetail(error);
        _detailPanel = TaxReturnDetailPanel.errors;
      }
    }
    _exporting = false;
    onChanged();
  }

  Future<void> reconcilePending(
    TaxReturnExportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    final pending = _pendingExport;
    if (pending == null || source == null) return;
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _exporting = true;
    onChanged();
    try {
      final raw = await source.reconcileExport(
        orgId: _orgId,
        attemptKey: pending.attemptKey,
        permissionsVersion: _permissionsVersion,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (raw == null) {
        _errorCode = 'aifina.tax.export_outcome_pending';
        _errorMessage = 'Результат выгрузки ещё не подтверждён. Ключ ${pending.attemptKey} сохранён.';
      } else {
        final artifact = TaxReturnExportArtifact.fromWire(raw);
        if (artifact.aggregateId != pending.returnId ||
            artifact.contentSha256 != pending.expectedSha256 ||
            artifact.signingAllowed ||
            artifact.archiveAccess ||
            (artifact.historical && artifact.digestToSign != null)) {
          _activeExport = null;
          _errorCode = 'aifina.tax.return_binding_mismatch';
          _errorMessage = kTaxReturnBindingMismatchMsg;
        } else {
          _activeExport = artifact;
          _pendingExport = null;
          _status = TaxReturnViewStatus.ok;
          _errorCode = '';
          _errorMessage = '';
        }
      }
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      if (_isAuthFailure(error)) {
        clearOnRevocation(
          code: _safeCode(error),
          message: _safeDetail(error),
          supportRef: _safeTrace(error),
        );
      } else {
        _errorCode = _safeCode(error);
        _errorMessage = _safeDetail(error);
      }
    }
    _exporting = false;
    onChanged();
  }

  Future<void> openArchivePath(
    TaxReturnExportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    _detailPanel = TaxReturnDetailPanel.archive;
    _archiveSummary = null;
    _archiveErrorCode = '';
    _archiveErrorMessage = '';
    if (source == null) {
      _archiveErrorCode = 'aifina.client.unconfigured';
      _archiveErrorMessage = kTaxReturnUnconfiguredMsg;
      onChanged();
      return;
    }
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    onChanged();
    try {
      final summary = await source.inspectArchive(
        orgId: _orgId,
        permissionsVersion: _permissionsVersion,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _archiveSummary = summary;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _archiveErrorCode = _safeCode(error);
      _archiveErrorMessage = _isAuthFailure(error)
          ? '$kTaxReturnArchiveDeniedMsg (${_safeCode(error)})'
          : _safeDetail(error);
    }
    onChanged();
  }
}
