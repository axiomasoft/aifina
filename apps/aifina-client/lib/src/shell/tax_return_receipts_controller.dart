/// Host-side read-only controller for TKS receipt lookup (`ru.tks.history`)
/// and keyset-paginated outbox browsing (`ru.tks.outbox.page`) (`J30a`).
///
/// Mirrors the live Rust contracts in:
/// - `crates/aifina-api/src/routes/tax_returns.rs` (`GET /api/v1/tax/returns/history`)
/// - `crates/aifina-store-sqlite/src/engines/tks/history.rs` (`ru.tks.history`)
/// - `crates/aifina-store-sqlite/src/engines/tks/submission_orchestrator.rs` (`ru.tks.outbox.page`)
///
/// Guarantees:
/// - Strictly read-only: never triggers outbound dispatch (`outboundTriggered == false`)
///   and never requires re-signing (`signingRequired == false`).
/// - Distinguishes unconfigured operator, waiting (`QUEUED`), reconciliation (`SENT`),
///   clarification (`CLARIFICATION_REQUESTED`), conflict (`CONFLICT_HOLD`),
///   and terminal `ACCEPTED` / `REJECTED`.
/// - Keyset pagination handles `101+` items without dropping the tail or misreporting
///   an incomplete page as an empty queue (`Z180`).
/// - Keeps both versions (`R1`/`S1` and `R2`/`S2`, or `R2`/`S2` and `R3`/`S3`) isolated.
/// - Old client (`0.9`) retains read-only history access (`Z184`).
library;

import 'package:flutter/foundation.dart' show ChangeNotifier;

import '../transport/aifina_transport.dart';
import 'tax_return_filing_models.dart';

const String kTaxReceiptsHistoryPath = 'tax/returns/history';
const String kTaxReceiptsOutboxPageView = 'ru.tks.outbox.page';

const String kTaxReceiptsMsgReadOnly =
    'Поиск квитанций выполнен без исходящей отправки и без повторной подписи.';
const String kTaxReceiptsMsgIncompleteTail =
    'Ответ списка исходящих неполон (курсор не продвинут или нет nextCursor). Хвост очереди не отброшен — повторите чтение.';
const String kTaxReceiptsMsgConflict =
    'Обнаружено противоречие в квитанциях (CONFLICT_HOLD). Требуется ручной разбор дежурным.';
const String kTaxReceiptsMsgSentReconcile =
    'Статус SENT — исход у оператора неизвестен. Требуется сверка без повторной отправки.';
const String kTaxReceiptsMsgForbidden =
    'Доступ к истории квитанций отозван. Подробности и поздние ответы скрыты.';

enum TaxReceiptsStatus { idle, loading, ok, empty, notFound, conflict, forbidden, incompatible, error }

enum TaxChannelNotice {
  none,
  operatorUnconfigured('Не настроен канал оператора — ответственный: администратор организации'),
  queuedWaiting('В очереди (QUEUED) — внешняя передача ещё не подтверждена'),
  sentNeedsReconcile('Передано в канал (SENT) — нужна сверка, повтор запрещён'),
  clarificationRequested('Запрос уточнения — требуется ответ уполномоченного сотрудника'),
  conflictHold('Конфликт квитанций — передано на ручной разбор'),
  accepted('Принято (конечная квитанция ACCEPTED)'),
  rejected('Отказ (конечная квитанция REJECTED) — откройте отчёт для отдельного исправления');

  const TaxChannelNotice([this.labelRu = '']);
  final String labelRu;
}

final class TaxReceiptStageEvent {
  const TaxReceiptStageEvent({
    required this.id,
    required this.messageId,
    required this.stage,
    required this.evidenceStatus,
    this.reasonCode = '',
    this.evidenceRef = '',
    this.sourceKind = '',
    this.occurredAtMs,
  });

  final String id;
  final String messageId;
  final String stage;
  final String evidenceStatus;
  final String reasonCode;
  final String evidenceRef;
  final String sourceKind;
  final int? occurredAtMs;

  factory TaxReceiptStageEvent.fromWire(Map<Object?, Object?> raw) => TaxReceiptStageEvent(
    id: '${raw['id'] ?? ''}',
    messageId: '${raw['messageId'] ?? ''}',
    stage: '${raw['stage'] ?? ''}',
    evidenceStatus: '${raw['evidenceStatus'] ?? ''}',
    reasonCode: '${raw['reasonCode'] ?? ''}',
    evidenceRef: '${raw['evidenceRef'] ?? ''}',
    sourceKind: '${raw['sourceKind'] ?? ''}',
    occurredAtMs: raw['occurredAtMs'] is int ? raw['occurredAtMs']! as int : null,
  );
}

final class TaxReceiptDiscrepancy {
  const TaxReceiptDiscrepancy({
    required this.id,
    required this.discrepancyKind,
    required this.incomingStage,
    this.originalAttemptKey = '',
    this.existingTerminalStage = '',
    this.detail = '',
    this.recordedAtMs,
  });

  final String id;
  final String discrepancyKind;
  final String incomingStage;
  final String originalAttemptKey;
  final String existingTerminalStage;
  final String detail;
  final int? recordedAtMs;

  factory TaxReceiptDiscrepancy.fromWire(Map<Object?, Object?> raw) => TaxReceiptDiscrepancy(
    id: '${raw['id'] ?? ''}',
    discrepancyKind: '${raw['discrepancyKind'] ?? ''}',
    incomingStage: '${raw['incomingStage'] ?? ''}',
    originalAttemptKey: '${raw['originalAttemptKey'] ?? ''}',
    existingTerminalStage: '${raw['existingTerminalStage'] ?? ''}',
    detail: '${raw['detail'] ?? ''}',
    recordedAtMs: raw['recordedAtMs'] is int ? raw['recordedAtMs']! as int : null,
  );
}

final class TaxReceiptHistoryItem {
  const TaxReceiptHistoryItem({
    required this.attemptKey,
    required this.submissionId,
    required this.returnId,
    required this.rawState,
    required this.evidenceStatus,
    required this.needsReconciliation,
    this.fnsAuthorityCode = '',
    this.formKnd = '',
    this.artifactSha256 = '',
    this.docflowId = '',
    this.operatorName = '',
    this.operatorDocflowId = '',
    this.confirmedTerminalStage,
    this.outboxStatus = '',
    this.updatedAtMs,
    this.discrepancyCount = 0,
    this.events = const <TaxReceiptStageEvent>[],
    this.discrepancies = const <TaxReceiptDiscrepancy>[],
  });

  final String attemptKey;
  final String submissionId;
  final String returnId;
  final String rawState;
  final String evidenceStatus;
  final bool needsReconciliation;
  final String fnsAuthorityCode;
  final String formKnd;
  final String artifactSha256;
  final String docflowId;
  final String operatorName;
  final String operatorDocflowId;
  final String? confirmedTerminalStage;
  final String outboxStatus;
  final int? updatedAtMs;
  final int discrepancyCount;
  final List<TaxReceiptStageEvent> events;
  final List<TaxReceiptDiscrepancy> discrepancies;

  bool get isRejected =>
      confirmedTerminalStage == 'REJECTED' || rawState == 'REJECTED';

  bool get isAccepted =>
      confirmedTerminalStage == 'ACCEPTED' || rawState == 'ACCEPTED';

  bool get hasClarification =>
      rawState == 'CLARIFICATION_REQUESTED' ||
      events.any((e) => e.stage == 'CLARIFICATION_REQUESTED');

  bool get hasConflict =>
      evidenceStatus == 'CONFLICT_HOLD' || discrepancyCount > 0 || discrepancies.isNotEmpty;

  TaxChannelNotice get channelNotice {
    if (hasConflict) return TaxChannelNotice.conflictHold;
    if (confirmedTerminalStage == 'REJECTED') return TaxChannelNotice.rejected;
    if (confirmedTerminalStage == 'ACCEPTED') return TaxChannelNotice.accepted;
    if (hasClarification) return TaxChannelNotice.clarificationRequested;
    if (needsReconciliation || rawState == 'SENT') return TaxChannelNotice.sentNeedsReconcile;
    if (rawState == 'OPERATOR_UNCONFIGURED') return TaxChannelNotice.operatorUnconfigured;
    if (rawState == 'QUEUED') return TaxChannelNotice.queuedWaiting;
    return TaxChannelNotice.none;
  }

  String get responsibleLabel => switch (channelNotice) {
    TaxChannelNotice.operatorUnconfigured => 'Администратор организации',
    TaxChannelNotice.conflictHold ||
    TaxChannelNotice.sentNeedsReconcile => 'Дежурный по обмену ТКС',
    TaxChannelNotice.clarificationRequested => 'Главный бухгалтер',
    TaxChannelNotice.rejected => 'Главный бухгалтер (исправление)',
    _ => 'Ожидание оператора',
  };

  factory TaxReceiptHistoryItem.fromWire(Map<Object?, Object?> raw) {
    final rawEvents = raw['events'];
    final events = rawEvents is List
        ? rawEvents.whereType<Map<Object?, Object?>>().map(TaxReceiptStageEvent.fromWire).toList(growable: false)
        : const <TaxReceiptStageEvent>[];
    final rawDisc = raw['discrepancies'];
    final discrepancies = rawDisc is List
        ? rawDisc.whereType<Map<Object?, Object?>>().map(TaxReceiptDiscrepancy.fromWire).toList(growable: false)
        : const <TaxReceiptDiscrepancy>[];
    final term = raw['confirmedTerminalStage'];
    return TaxReceiptHistoryItem(
      attemptKey: '${raw['attemptKey'] ?? ''}',
      submissionId: '${raw['submissionId'] ?? ''}',
      returnId: '${raw['returnId'] ?? ''}',
      rawState: '${raw['rawState'] ?? ''}',
      evidenceStatus: '${raw['evidenceStatus'] ?? ''}',
      needsReconciliation: raw['needsReconciliation'] == true,
      fnsAuthorityCode: '${raw['fnsAuthorityCode'] ?? ''}',
      formKnd: '${raw['formKnd'] ?? ''}',
      artifactSha256: '${raw['artifactSha256'] ?? ''}',
      docflowId: '${raw['docflowId'] ?? ''}',
      operatorName: '${raw['operatorName'] ?? ''}',
      operatorDocflowId: '${raw['operatorDocflowId'] ?? ''}',
      confirmedTerminalStage: term is String && term.isNotEmpty ? term : null,
      outboxStatus: '${raw['outboxStatus'] ?? ''}',
      updatedAtMs: raw['updatedAtMs'] is int ? raw['updatedAtMs']! as int : null,
      discrepancyCount: raw['discrepancyCount'] is int ? raw['discrepancyCount']! as int : discrepancies.length,
      events: events,
      discrepancies: discrepancies,
    );
  }
}

final class TaxReceiptHistoryResult {
  const TaxReceiptHistoryResult({
    required this.items,
    required this.checkedAtMs,
    required this.outboundTriggered,
    required this.signingRequired,
  });

  final List<TaxReceiptHistoryItem> items;
  final int? checkedAtMs;
  final bool outboundTriggered;
  final bool signingRequired;
}

final class TaxOutboxRow {
  const TaxOutboxRow({
    required this.id,
    required this.state,
    this.snapshotId = '',
    this.artifactSha256 = '',
    this.operatorName = '',
    this.operatorDocflowId = '',
  });

  final String id;
  final String state;
  final String snapshotId;
  final String artifactSha256;
  final String operatorName;
  final String operatorDocflowId;

  factory TaxOutboxRow.fromWire(Map<Object?, Object?> raw) => TaxOutboxRow(
    id: '${raw['id'] ?? ''}',
    state: '${raw['state'] ?? ''}',
    snapshotId: '${raw['snapshot_id'] ?? raw['snapshotId'] ?? ''}',
    artifactSha256: '${raw['artifact_sha256'] ?? raw['artifactSha256'] ?? ''}',
    operatorName: '${raw['operator_name'] ?? raw['operatorName'] ?? ''}',
    operatorDocflowId: '${raw['operator_docflow_id'] ?? raw['operatorDocflowId'] ?? ''}',
  );
}

final class TaxOutboxPageResult {
  const TaxOutboxPageResult({
    required this.items,
    required this.nextCursor,
    required this.hasMore,
    required this.complete,
    required this.requestedLimit,
  });

  final List<TaxOutboxRow> items;
  final String? nextCursor;
  final bool hasMore;
  final bool complete;
  final int requestedLimit;
}

abstract interface class TaxReturnReceiptsDataSource {
  Future<TaxReceiptHistoryResult> lookupHistory({
    required String orgId,
    String attemptKey = '',
    String submissionId = '',
    String returnId = '',
  });

  Future<TaxOutboxPageResult> loadOutboxPage({
    required String orgId,
    String afterId = '',
    int limit = 100,
  });
}

final class TaxReturnReceiptsController extends ChangeNotifier {
  int _contextEpoch = 0;
  int _reqSeq = 0;
  String _orgId = '';
  String _roleId = '';
  String _permissionsVersion = '';
  String _clientVersion = '1.0';
  String _searchAttemptKey = '';
  String _searchSubmissionId = '';
  String _searchReturnId = '';
  String _selectedSubmissionId = '';
  String _returnFocusId = '';
  bool _panelOpen = false;

  TaxReceiptsStatus _status = TaxReceiptsStatus.idle;
  List<TaxReceiptHistoryItem> _historyItems = const <TaxReceiptHistoryItem>[];
  final Map<String, TaxOutboxRow> _outboxById = <String, TaxOutboxRow>{};
  String? _nextCursor;
  bool _hasMore = false;
  bool _listComplete = true;
  bool _tailIncomplete = false;
  int? _checkedAtMs;
  bool _outboundTriggered = false;
  bool _signingRequired = false;
  String _errorCode = '';
  String _errorMessage = '';
  String _supportRef = '';

  String get orgId => _orgId;
  String get clientVersion => _clientVersion;
  String get searchAttemptKey => _searchAttemptKey;
  String get searchSubmissionId => _searchSubmissionId;
  String get searchReturnId => _searchReturnId;
  String get selectedSubmissionId => _selectedSubmissionId;
  String get returnFocusId => _returnFocusId;
  bool get panelOpen => _panelOpen;
  TaxReceiptsStatus get status => _status;
  List<TaxReceiptHistoryItem> get historyItems => List.unmodifiable(_historyItems);
  List<TaxOutboxRow> get outboxItems => List.unmodifiable(_outboxById.values);
  String? get nextCursor => _nextCursor;
  bool get hasMore => _hasMore;
  bool get listComplete => _listComplete;
  bool get tailIncomplete => _tailIncomplete;
  int? get checkedAtMs => _checkedAtMs;
  bool get outboundTriggered => _outboundTriggered;
  bool get signingRequired => _signingRequired;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;

  TaxReceiptHistoryItem? get selectedHistoryItem {
    if (_selectedSubmissionId.isEmpty) return null;
    for (final item in _historyItems) {
      if (item.submissionId == _selectedSubmissionId) return item;
    }
    return null;
  }

  void bindContext({
    required String orgId,
    required String roleId,
    required String permissionsVersion,
    String clientVersion = '1.0',
  }) {
    final orgChanged = _orgId.isNotEmpty && _orgId != orgId;
    final roleChanged = _roleId.isNotEmpty && _roleId != roleId;
    final permChanged = _permissionsVersion.isNotEmpty &&
        permissionsVersion.isNotEmpty &&
        _permissionsVersion != permissionsVersion;
    _orgId = orgId;
    _roleId = roleId;
    _permissionsVersion = permissionsVersion;
    _clientVersion = clientVersion;

    if (orgChanged || roleChanged || permChanged) {
      _contextEpoch++;
      _reqSeq++;
      _clearSensitive();
      if (orgChanged) {
        _searchAttemptKey = '';
        _searchSubmissionId = '';
        _searchReturnId = '';
        _panelOpen = false;
      }
      _status = TaxReceiptsStatus.idle;
      notifyListeners();
    }
  }

  void _clearSensitive() {
    _historyItems = const <TaxReceiptHistoryItem>[];
    _outboxById.clear();
    _selectedSubmissionId = '';
    _nextCursor = null;
    _hasMore = false;
    _listComplete = true;
    _tailIncomplete = false;
    _checkedAtMs = null;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
  }

  void clearOnRevocation({
    String code = 'aifina.authz.access_denied',
    String message = kTaxReceiptsMsgForbidden,
    String supportRef = '',
  }) {
    _contextEpoch++;
    _reqSeq++;
    _permissionsVersion = '';
    _clearSensitive();
    _status = TaxReceiptsStatus.forbidden;
    _errorCode = code;
    _errorMessage = message;
    _supportRef = supportRef;
    notifyListeners();
  }

  void openPanel({String attemptKey = '', String submissionId = '', String returnId = ''}) {
    _panelOpen = true;
    if (attemptKey.isNotEmpty) _searchAttemptKey = attemptKey;
    if (submissionId.isNotEmpty) _searchSubmissionId = submissionId;
    if (returnId.isNotEmpty) _searchReturnId = returnId;
    notifyListeners();
  }

  void closePanel() {
    _panelOpen = false;
    notifyListeners();
  }

  void selectHistoryItem(String submissionId) {
    if (_historyItems.any((i) => i.submissionId == submissionId)) {
      _selectedSubmissionId = submissionId;
      _returnFocusId = submissionId;
      notifyListeners();
    }
  }

  void backFromDetail() {
    _selectedSubmissionId = '';
    notifyListeners();
  }

  /// Read-only lookup by `attemptKey` (`Q2`), `submissionId` (`S2`), or `returnId` (`R2`).
  /// Allowed on both v1.0 and old client v0.9 (`Z184`).
  Future<void> lookupHistory(
    TaxReturnReceiptsDataSource? source, {
    String attemptKey = '',
    String submissionId = '',
    String returnId = '',
  }) async {
    final compat = taxFilingCompatibility(_clientVersion);
    if (!compat.readAllowed) {
      _status = TaxReceiptsStatus.incompatible;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compat.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }
    if (source == null) {
      _status = TaxReceiptsStatus.error;
      _errorCode = 'aifina.client.unconfigured';
      _errorMessage = 'Источник истории квитанций не подключён.';
      notifyListeners();
      return;
    }
    _searchAttemptKey = attemptKey.trim();
    _searchSubmissionId = submissionId.trim();
    _searchReturnId = returnId.trim();
    if (_searchAttemptKey.isEmpty && _searchSubmissionId.isEmpty && _searchReturnId.isEmpty) {
      _status = TaxReceiptsStatus.error;
      _errorCode = 'aifina.validation.invalid_payload';
      _errorMessage = 'Укажите ключ Q2, submissionId S2 или версию R2 для поиска.';
      notifyListeners();
      return;
    }

    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _status = TaxReceiptsStatus.loading;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    notifyListeners();

    try {
      final res = await source.lookupHistory(
        orgId: _orgId,
        attemptKey: _searchAttemptKey,
        submissionId: _searchSubmissionId,
        returnId: _searchReturnId,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _outboundTriggered = res.outboundTriggered;
      _signingRequired = res.signingRequired;
      _checkedAtMs = res.checkedAtMs;
      if (res.outboundTriggered || res.signingRequired) {
        _status = TaxReceiptsStatus.error;
        _errorCode = 'aifina.tks.read_contract_violation';
        _errorMessage = 'Ответ истории нарушил режим только чтения.';
        notifyListeners();
        return;
      }
      _historyItems = res.items;
      if (_historyItems.isEmpty) {
        _status = TaxReceiptsStatus.notFound;
      } else {
        _status = TaxReceiptsStatus.ok;
        if (_selectedSubmissionId.isNotEmpty &&
            !_historyItems.any((i) => i.submissionId == _selectedSubmissionId)) {
          _selectedSubmissionId = '';
        }
      }
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _applyError(error);
    }
    notifyListeners();
  }

  /// Keyset-paginated read of `ru.tks.outbox.page` preserving unique rows across pages (`Z180`).
  Future<void> loadOutboxPage(
    TaxReturnReceiptsDataSource? source, {
    bool reset = false,
    int limit = 100,
  }) async {
    final compat = taxFilingCompatibility(_clientVersion);
    if (!compat.readAllowed) {
      _status = TaxReceiptsStatus.incompatible;
      _errorCode = 'aifina.client.incompatible';
      _errorMessage = compat.actionPrompt ?? kTaxFilingMsgOldClient;
      notifyListeners();
      return;
    }
    if (source == null) return;
    if (reset) {
      _outboxById.clear();
      _nextCursor = null;
      _hasMore = false;
      _listComplete = true;
      _tailIncomplete = false;
    }
    final cursor = reset ? '' : (_nextCursor ?? '');
    final epoch = _contextEpoch;
    final seq = ++_reqSeq;
    _status = TaxReceiptsStatus.loading;
    _errorCode = '';
    _errorMessage = '';
    notifyListeners();

    try {
      final page = await source.loadOutboxPage(
        orgId: _orgId,
        afterId: cursor,
        limit: limit,
      );
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      for (final row in page.items) {
        if (row.id.isNotEmpty) {
          _outboxById[row.id] = row;
        }
      }
      if (page.hasMore &&
          (page.nextCursor == null ||
              page.nextCursor!.trim().isEmpty ||
              page.nextCursor == cursor)) {
        _tailIncomplete = true;
        _listComplete = false;
        _hasMore = true;
        _errorCode = 'aifina.tks.incomplete_page';
        _errorMessage = kTaxReceiptsMsgIncompleteTail;
        _status = TaxReceiptsStatus.error;
        notifyListeners();
        return;
      }
      if (!page.hasMore && !page.complete) {
        _tailIncomplete = true;
        _listComplete = false;
        _hasMore = false;
        _errorCode = 'aifina.tks.incomplete_page';
        _errorMessage = kTaxReceiptsMsgIncompleteTail;
        _status = TaxReceiptsStatus.error;
        notifyListeners();
        return;
      }
      _tailIncomplete = false;
      _nextCursor = page.nextCursor;
      _hasMore = page.hasMore;
      _listComplete = page.complete;
      _status = _outboxById.isEmpty ? TaxReceiptsStatus.empty : TaxReceiptsStatus.ok;
    } catch (error) {
      if (epoch != _contextEpoch || seq != _reqSeq) return;
      _applyError(error);
    }
    notifyListeners();
  }

  void _applyError(Object error) {
    _supportRef = safeTaxTraceId(error);
    _errorCode = safeTaxErrorCode(error);
    _errorMessage = safeTaxErrorDetail(error);
    if (isTaxAuthFailure(error)) {
      clearOnRevocation(
        code: _errorCode,
        message: _errorMessage,
        supportRef: _supportRef,
      );
    } else if (error is ProblemDetails && error.status == 404) {
      _historyItems = const <TaxReceiptHistoryItem>[];
      _status = TaxReceiptsStatus.notFound;
    } else if (error is ProblemDetails && error.status == 409) {
      _status = TaxReceiptsStatus.conflict;
    } else {
      _status = TaxReceiptsStatus.error;
    }
  }
}
