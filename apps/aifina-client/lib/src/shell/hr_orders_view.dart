/// HR orders review and draft preparation view for `hr_payroll`.
///
/// Covers `L46a` (`Z212`, `aifina.hr_payroll.hr_orders` + `new_order`).
/// - Requires a confirmed [HrOrdersDataSource]; otherwise stays fail-closed without
///   `standalone_owner` or `lastDraft` substitution.
/// - Checks `hr.employee.read`, `hr.order.manage`, and date admission independently.
/// - Keeps draft, selected contract, and `unknownOutcome` (`attemptKey`) state on the
///   host controller outside destroyed panel widgets so 1366/1367 px resizes never lose
///   an in-flight attempt or trigger a duplicate write.
/// - On `p7` -> `p8` revocation, 401/403, org switch, or collapse, wipes order details
///   and personal markers immediately and drops late responses via epoch/seq/org fencing.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kHrOrdersScreenId = 'aifina.hr_payroll.hr_orders';
const String kHrNewOrderActionId = 'new_order';
const String kHrOrdersUnconfiguredMsg =
    'Источник кадровых документов не подключён (граница поставки: HTTP/FRB маршрут hr_orders отсутствует). Действие «Подготовить приказ» закрыто без подстановки владельца.';
const String kHrOrdersForbiddenMsg =
    'Доступ к кадровым документам закрыт или отозван (требуются hr.employee.read и hr.order.manage).';
const String kHrOrdersDateDeniedMsg =
    'Допуск к дате применения запрещён. Закрытый период не переоткрыт — обратитесь к ответственному за период.';
const String kHrOrdersBasisDeniedMsg =
    'Доступ к основанию приказа запрещён. Поля закрытого документа скрыты — показан только разрешённый уровень.';
const String kHrOrdersReadOnlyNote =
    'Режим «Кадры и расчёт»: приказы и изменения за период. До утверждения видны дата применения, договор и месяц отражения; закрытый период не переоткрывается.';
const String kHrOrdersEmptySelectLabel = 'Выбрать сотрудника';
const String kHrOrdersEmptyNoAccessMsg =
    'Нет доступных приказов. Шаг «Выбрать сотрудника» закрыт без прав hr.employee.read и hr.order.manage.';
const String kHrOrdersIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии приказов запрещён.';

final _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');
final _kIntStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,24})$');

String _safeProblemCode(Object e) {
  if (e is ProblemDetails && _kSafeCodeRe.hasMatch(e.code)) return e.code;
  return '';
}

String _safeSupportRef(Object e) {
  if (e is ProblemDetails && _kSafeRefRe.hasMatch(e.traceId.trim())) {
    return e.traceId.trim();
  }
  return '';
}

bool _isAuthFailure(Object e) =>
    e is ProblemDetails && (e.status == 401 || e.status == 403);

bool _isUnknownOutcome(Object e) {
  if (e is ProblemDetails) {
    if (_isAuthFailure(e)) return false;
    return e.retryable ||
        e.status == 0 ||
        e.status == 408 ||
        e.status == 429 ||
        e.status >= 500 ||
        e.code.contains('timeout') ||
        e.code.contains('network') ||
        e.code.contains('unavailable');
  }
  return e is FormatException;
}

enum HrOrdersStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

enum HrOrderPanelMode { none, detail, prepare }

enum HrOrderPrepareStatus {
  idle,
  submitting,
  unknownOutcome,
  reconciling,
  saved,
  basisDenied,
  dateDenied,
  forbidden,
  error,
}

final class HrContractRef {
  const HrContractRef({
    required this.employeeId,
    required this.employeeLabel,
    required this.contractId,
    required this.contractLabel,
    required this.orgId,
  });

  final String employeeId;
  final String employeeLabel;
  final String contractId;
  final String contractLabel;
  final String orgId;

  String get selectionKey => '$employeeId::$contractId';
}

final class HrOrderSummary {
  const HrOrderSummary({
    required this.orderId,
    required this.orgId,
    required this.employeeId,
    required this.employeeLabel,
    required this.contractId,
    required this.contractLabel,
    required this.orderKind,
    required this.effectiveDate,
    required this.postingPeriod,
    required this.durationDaysMilli,
    required this.version,
    required this.status,
    required this.consequenceSummary,
    this.closedPeriodLabel = '',
    this.closedPeriodReopened = false,
    this.basisAllowed = true,
    this.dateAllowed = true,
    this.periodResponsible = '',
  });

  final String orderId;
  final String orgId;
  final String employeeId;
  final String employeeLabel;
  final String contractId;
  final String contractLabel;
  final String orderKind;
  final String effectiveDate;
  final String postingPeriod;

  /// Canonical decimal string in thousandths of a day (e.g. `'1000'` = 1 day).
  final String durationDaysMilli;
  final String version;
  final String status;
  final String consequenceSummary;
  final String closedPeriodLabel;
  final bool closedPeriodReopened;
  final bool basisAllowed;
  final bool dateAllowed;
  final String periodResponsible;

  bool get hasValidDuration => _kIntStrRe.hasMatch(durationDaysMilli);
}

final class HrOrdersResponse {
  const HrOrdersResponse({
    required this.orgId,
    required this.period,
    required this.canReadEmployee,
    required this.canManageOrder,
    required this.canAccessDate,
    required this.complete,
    required this.items,
    this.availableContracts = const <HrContractRef>[],
    this.periodResponsible = '',
    this.permissionsVersion = '',
    this.snapshotLabel = '',
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final bool canReadEmployee;
  final bool canManageOrder;
  final bool canAccessDate;
  final bool complete;
  final List<HrOrderSummary> items;
  final List<HrContractRef> availableContracts;
  final String periodResponsible;
  final String permissionsVersion;
  final String snapshotLabel;
  final String? nextCursor;
}

final class HrPrepareOrderResult {
  const HrPrepareOrderResult({
    required this.orderId,
    required this.orgId,
    required this.employeeId,
    required this.employeeLabel,
    required this.contractId,
    required this.contractLabel,
    required this.orderKind,
    required this.effectiveDate,
    required this.postingPeriod,
    required this.durationDaysMilli,
    required this.version,
    required this.status,
    required this.attemptKey,
    required this.consequenceSummary,
    this.closedPeriodLabel = '',
    this.closedPeriodReopened = false,
    this.basisAllowed = true,
    this.dateAllowed = true,
    this.periodResponsible = '',
    this.permissionsVersion = '',
    this.receiptRef = '',
  });

  final String orderId;
  final String orgId;
  final String employeeId;
  final String employeeLabel;
  final String contractId;
  final String contractLabel;
  final String orderKind;
  final String effectiveDate;
  final String postingPeriod;
  final String durationDaysMilli;
  final String version;
  final String status;
  final String attemptKey;
  final String consequenceSummary;
  final String closedPeriodLabel;
  final bool closedPeriodReopened;
  final bool basisAllowed;
  final bool dateAllowed;
  final String periodResponsible;
  final String permissionsVersion;
  final String receiptRef;

  HrOrderSummary toSummary() => HrOrderSummary(
    orderId: orderId,
    orgId: orgId,
    employeeId: employeeId,
    employeeLabel: employeeLabel,
    contractId: contractId,
    contractLabel: contractLabel,
    orderKind: orderKind,
    effectiveDate: effectiveDate,
    postingPeriod: postingPeriod,
    durationDaysMilli: durationDaysMilli,
    version: version,
    status: status,
    consequenceSummary: consequenceSummary,
    closedPeriodLabel: closedPeriodLabel,
    closedPeriodReopened: closedPeriodReopened,
    basisAllowed: basisAllowed,
    dateAllowed: dateAllowed,
    periodResponsible: periodResponsible,
  );
}

/// Port for reading HR orders and preparing a draft order (`new_order`).
abstract interface class HrOrdersDataSource {
  Future<HrOrdersResponse> loadOrders({
    required String orgId,
    required String period,
    String employeeId = '',
    String contractId = '',
    String? cursor,
    int limit = 50,
  });

  Future<HrPrepareOrderResult> prepareOrder({
    required String orgId,
    required String employeeId,
    required String contractId,
    required String effectiveDate,
    required String postingPeriod,
    required String attemptKey,
    String orderKind = 'absence',
    String durationDaysMilli = '1000',
  });

  /// Read-only reconciliation by order id / attempt key after an unknown outcome.
  Future<HrPrepareOrderResult?> rereadOrder({
    required String orgId,
    required String orderId,
    required String attemptKey,
  });
}

/// Host-side controller keeping HR orders, draft inputs, and `unknownOutcome` state
/// outside destroyed panel widgets across 1366/1367 px resizes while fencing org/epoch/p8.
final class HrOrdersController {
  int _contextEpoch = 0;
  int _listReqSeq = 0;
  int _actionReqSeq = 0;
  int _attemptCounter = 0;

  String _activeOrgId = '';
  String _activePeriod = '';
  String _activePermissionsVersion = '';
  String _snapshotLabel = '';
  String _periodResponsible = '';

  HrOrdersStatus _status = HrOrdersStatus.idle;
  HrOrderPanelMode _panelMode = HrOrderPanelMode.none;
  HrOrderPrepareStatus _prepareStatus = HrOrderPrepareStatus.idle;

  bool _canReadEmployee = false;
  bool _canManageOrder = false;
  bool _canAccessDate = false;
  bool _complete = false;
  String? _nextCursor;

  List<HrOrderSummary> _items = const <HrOrderSummary>[];
  List<HrContractRef> _availableContracts = const <HrContractRef>[];

  String _selectedEmployeeId = '';
  String _selectedContractId = '';
  String _selectedOrderId = '';
  HrOrderSummary? _activeOrder;
  HrOrderSummary? _originOrder;

  // Draft fields persisted outside panel widgets.
  String _draftOrderId = '';
  String _draftEffectiveDate = '';
  String _draftPostingPeriod = '';
  String _draftDurationDaysMilli = '1000';
  String _pendingAttemptKey = '';
  String _lastReceiptRef = '';

  String _errorMessage = '';
  String _prepareErrorMessage = '';
  String _safeCode = '';
  String _supportRef = '';

  String get activeOrgId => _activeOrgId;
  String get activePeriod => _activePeriod;
  String get snapshotLabel => _snapshotLabel;
  String get periodResponsible => _periodResponsible;
  HrOrdersStatus get status => _status;
  HrOrderPanelMode get panelMode => _panelMode;
  HrOrderPrepareStatus get prepareStatus => _prepareStatus;
  bool get canReadEmployee => _canReadEmployee;
  bool get canManageOrder => _canManageOrder;
  bool get canAccessDate => _canAccessDate;
  bool get complete => _complete;
  bool get isIncompleteSnapshot =>
      !_complete &&
      _status != HrOrdersStatus.idle &&
      _status != HrOrdersStatus.unconfigured &&
      _status != HrOrdersStatus.forbidden;
  bool get canSelectEmployee =>
      _canReadEmployee && _canManageOrder && _status != HrOrdersStatus.forbidden;
  bool get canPrepareNewOrder =>
      _canReadEmployee &&
      _canManageOrder &&
      _status != HrOrdersStatus.forbidden &&
      _status != HrOrdersStatus.unconfigured &&
      _prepareStatus != HrOrderPrepareStatus.submitting &&
      _prepareStatus != HrOrderPrepareStatus.unknownOutcome &&
      _prepareStatus != HrOrderPrepareStatus.reconciling;
  bool get hasDetailOpen => _panelMode != HrOrderPanelMode.none;
  String? get nextCursor => _nextCursor;
  List<HrOrderSummary> get items => List<HrOrderSummary>.unmodifiable(_items);
  List<HrOrderSummary> get visibleItems {
    if (_selectedContractId.isEmpty) return items;
    return List<HrOrderSummary>.unmodifiable(
      _items.where((o) => o.contractId == _selectedContractId),
    );
  }

  List<HrContractRef> get availableContracts =>
      List<HrContractRef>.unmodifiable(_availableContracts);
  String get selectedEmployeeId => _selectedEmployeeId;
  String get selectedContractId => _selectedContractId;
  String get selectedOrderId => _selectedOrderId;
  HrOrderSummary? get activeOrder => _activeOrder;
  String get draftOrderId => _draftOrderId;
  String get draftEffectiveDate => _draftEffectiveDate;
  String get draftPostingPeriod => _draftPostingPeriod;
  String get draftDurationDaysMilli => _draftDurationDaysMilli;
  String get pendingAttemptKey => _pendingAttemptKey;
  String get lastReceiptRef => _lastReceiptRef;
  String get errorMessage => _errorMessage;
  String get prepareErrorMessage => _prepareErrorMessage;
  String get safeCode => _safeCode;
  String get supportRef => _supportRef;

  String get focusReturnOrderId => _originOrder?.orderId ?? _selectedOrderId;

  void _wipeDraftAndPanel() {
    _panelMode = HrOrderPanelMode.none;
    _prepareStatus = HrOrderPrepareStatus.idle;
    _selectedOrderId = '';
    _activeOrder = null;
    _originOrder = null;
    _draftOrderId = '';
    _draftEffectiveDate = '';
    _draftPostingPeriod = '';
    _draftDurationDaysMilli = '1000';
    _pendingAttemptKey = '';
    _lastReceiptRef = '';
    _prepareErrorMessage = '';
  }

  void _wipeAll() {
    _status = HrOrdersStatus.idle;
    _canReadEmployee = false;
    _canManageOrder = false;
    _canAccessDate = false;
    _complete = false;
    _nextCursor = null;
    _snapshotLabel = '';
    _periodResponsible = '';
    _items = const <HrOrderSummary>[];
    _availableContracts = const <HrContractRef>[];
    _selectedEmployeeId = '';
    _selectedContractId = '';
    _errorMessage = '';
    _safeCode = '';
    _supportRef = '';
    _wipeDraftAndPanel();
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _listReqSeq++;
    _actionReqSeq++;
    _activeOrgId = orgId;
    _activePeriod = period;
    _activePermissionsVersion = permissionsVersion;
    _wipeAll();
  }

  void clearOnRevocation({
    String message = kHrOrdersForbiddenMsg,
    String code = '',
    String supportRef = '',
  }) {
    _contextEpoch++;
    _listReqSeq++;
    _actionReqSeq++;
    _activePermissionsVersion = '';
    _wipeAll();
    _status = HrOrdersStatus.forbidden;
    _errorMessage = message;
    _safeCode = code;
    _supportRef = supportRef;
  }

  void markUnconfigured() {
    _wipeAll();
    _status = HrOrdersStatus.unconfigured;
    _errorMessage = kHrOrdersUnconfiguredMsg;
  }

  void closePanel() {
    _actionReqSeq++;
    _panelMode = HrOrderPanelMode.none;
    if (_prepareStatus != HrOrderPrepareStatus.unknownOutcome) {
      _selectedOrderId = '';
      _activeOrder = null;
      _prepareErrorMessage = '';
    }
  }

  void openOrderDetail(HrOrderSummary order) {
    if (_status == HrOrdersStatus.forbidden || order.orgId != _activeOrgId) {
      return;
    }
    _selectedOrderId = order.orderId;
    _originOrder = order;
    _activeOrder = order;
    _panelMode = HrOrderPanelMode.detail;
    _prepareErrorMessage = '';
    if (!order.basisAllowed) {
      _prepareStatus = HrOrderPrepareStatus.basisDenied;
      _prepareErrorMessage = kHrOrdersBasisDeniedMsg;
    } else if (!order.dateAllowed) {
      _prepareStatus = HrOrderPrepareStatus.dateDenied;
      _prepareErrorMessage = kHrOrdersDateDeniedMsg;
    } else {
      _prepareStatus = HrOrderPrepareStatus.idle;
    }
  }

  void openPreparePanel({
    String? employeeId,
    String? contractId,
    String? effectiveDate,
    String? postingPeriod,
  }) {
    if (!canSelectEmployee) return;
    if (employeeId != null && employeeId.isNotEmpty) {
      _selectedEmployeeId = employeeId;
    }
    if (contractId != null && contractId.isNotEmpty) {
      _selectedContractId = contractId;
    }
    if (effectiveDate != null && effectiveDate.isNotEmpty) {
      _draftEffectiveDate = effectiveDate;
    } else if (_draftEffectiveDate.isEmpty) {
      _draftEffectiveDate = _activePeriod.isNotEmpty ? '$_activePeriod-01' : '';
    }
    if (postingPeriod != null && postingPeriod.isNotEmpty) {
      _draftPostingPeriod = postingPeriod;
    } else if (_draftPostingPeriod.isEmpty) {
      _draftPostingPeriod = _activePeriod;
    }
    _panelMode = HrOrderPanelMode.prepare;
    _prepareErrorMessage = '';
  }

  void updateDraftDate(String effectiveDate) {
    if (_prepareStatus == HrOrderPrepareStatus.unknownOutcome ||
        _prepareStatus == HrOrderPrepareStatus.submitting) {
      return;
    }
    _draftEffectiveDate = effectiveDate.trim();
  }

  void updateDraftDuration(String durationDaysMilli) {
    if (_prepareStatus == HrOrderPrepareStatus.unknownOutcome ||
        _prepareStatus == HrOrderPrepareStatus.submitting) {
      return;
    }
    _draftDurationDaysMilli = durationDaysMilli.trim();
  }

  /// Selects an employee/contract pair (`Z212`). Switching to a neighboring contract
  /// hides any order belonging to the previous contract without discarding an in-flight
  /// `attemptKey` needed for read-only reconciliation.
  void selectContract(HrContractRef contract) {
    if (contract.orgId != _activeOrgId || _status == HrOrdersStatus.forbidden) {
      return;
    }
    final changedContract = _selectedContractId != contract.contractId;
    _selectedEmployeeId = contract.employeeId;
    _selectedContractId = contract.contractId;
    if (changedContract &&
        _activeOrder != null &&
        _activeOrder!.contractId != contract.contractId) {
      _activeOrder = null;
      _selectedOrderId = '';
      if (_panelMode == HrOrderPanelMode.detail) {
        _panelMode = HrOrderPanelMode.none;
      }
    }
  }

  Future<void> loadOrders(
    HrOrdersDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    required VoidCallback onChanged,
    String employeeId = '',
    String contractId = '',
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    final contextChanged = _activeOrgId != orgId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion);
    if (contextChanged) {
      clearOnContextChange(
        orgId: orgId,
        period: period,
        permissionsVersion: permissionsVersion,
      );
    } else if (!loadMore) {
      _activeOrgId = orgId;
      _activePeriod = period;
      _activePermissionsVersion = permissionsVersion;
    }
    final cursor = loadMore && !contextChanged ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_listReqSeq;
    _status = loadMore ? HrOrdersStatus.loadingMore : HrOrdersStatus.loading;
    _errorMessage = '';
    _safeCode = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadOrders(
        orgId: orgId,
        period: period,
        employeeId: employeeId,
        contractId: contractId,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _listReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnRevocation(
          message: 'Ответ относится к другой организации и отклонён.',
          code: 'aifina.auth.permission_denied',
        );
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (!resp.canReadEmployee) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      _canReadEmployee = resp.canReadEmployee;
      _canManageOrder = resp.canManageOrder;
      _canAccessDate = resp.canAccessDate;
      _periodResponsible = resp.periodResponsible;
      _snapshotLabel = resp.snapshotLabel;
      final byId = <String, HrOrderSummary>{
        if (loadMore && !contextChanged)
          for (final existing in _items) existing.orderId: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId) continue;
        byId[item.orderId] = item;
      }
      _items = byId.values.toList(growable: false);
      final contractsByKey = <String, HrContractRef>{
        if (loadMore && !contextChanged)
          for (final c in _availableContracts) c.selectionKey: c,
      };
      for (final c in resp.availableContracts) {
        if (c.orgId != orgId) continue;
        contractsByKey[c.selectionKey] = c;
      }
      _availableContracts = contractsByKey.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _items.isEmpty && _complete
          ? HrOrdersStatus.empty
          : HrOrdersStatus.ok;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _listReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e),
          supportRef: _safeSupportRef(e),
        );
        onChanged();
        return;
      }
      _status = HrOrdersStatus.error;
      _errorMessage = 'Не удалось загрузить кадровые документы.';
      _safeCode = _safeProblemCode(e);
      _supportRef = _safeSupportRef(e);
      onChanged();
    }
  }

  Future<void> submitPrepareOrder(
    HrOrdersDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    String orderKind = 'absence',
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (_activeOrgId != orgId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion)) {
      clearOnRevocation(code: 'aifina.auth.permission_denied');
      onChanged();
      return;
    }
    if (!canPrepareNewOrder) return;
    if (_selectedEmployeeId.isEmpty ||
        _selectedContractId.isEmpty ||
        _draftEffectiveDate.isEmpty ||
        !_kIntStrRe.hasMatch(_draftDurationDaysMilli)) {
      _prepareStatus = HrOrderPrepareStatus.error;
      _prepareErrorMessage =
          'Укажите сотрудника, договор, дату применения и длительность (в тысячных дня).';
      onChanged();
      return;
    }

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_actionReqSeq;
    _pendingAttemptKey =
        'hr_order_${++_attemptCounter}_${_selectedContractId}_$_draftEffectiveDate';
    _prepareStatus = HrOrderPrepareStatus.submitting;
    _prepareErrorMessage = '';
    _safeCode = '';
    _supportRef = '';
    onChanged();

    try {
      final result = await source.prepareOrder(
        orgId: orgId,
        employeeId: _selectedEmployeeId,
        contractId: _selectedContractId,
        effectiveDate: _draftEffectiveDate,
        postingPeriod: _draftPostingPeriod.isNotEmpty
            ? _draftPostingPeriod
            : _activePeriod,
        attemptKey: _pendingAttemptKey,
        orderKind: orderKind,
        durationDaysMilli: _draftDurationDaysMilli,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _actionReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (result.orgId != orgId) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (result.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          result.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      _applyOrderResult(result, fromReread: false);
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _actionReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e),
          supportRef: _safeSupportRef(e),
        );
        onChanged();
        return;
      }
      if (_isUnknownOutcome(e)) {
        // Keep attemptKey and draft fields intact; forbid duplicate writes until reread.
        _prepareStatus = HrOrderPrepareStatus.unknownOutcome;
        _prepareErrorMessage =
            'Связь прервана после сохранения основания. Повторная запись заблокирована — проверьте результат по ключу попытки.';
        _safeCode = _safeProblemCode(e);
        _supportRef = _safeSupportRef(e);
        onChanged();
        return;
      }
      _prepareStatus = HrOrderPrepareStatus.error;
      _prepareErrorMessage = 'Не удалось подготовить приказ.';
      _safeCode = _safeProblemCode(e);
      _supportRef = _safeSupportRef(e);
      onChanged();
    }
  }

  /// Read-only reconciliation (`Z212`): queries the saved order version after a lost
  /// response without sending another write command.
  Future<void> rereadPendingOrder(
    HrOrdersDataSource? source, {
    required String orgId,
    required String orderId,
    required String permissionsVersion,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (_activeOrgId != orgId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion)) {
      clearOnRevocation(code: 'aifina.auth.permission_denied');
      onChanged();
      return;
    }
    if (_pendingAttemptKey.isEmpty && orderId.isEmpty) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_actionReqSeq;
    _prepareStatus = HrOrderPrepareStatus.reconciling;
    _prepareErrorMessage = '';
    onChanged();

    try {
      final result = await source.rereadOrder(
        orgId: orgId,
        orderId: orderId.isNotEmpty ? orderId : _draftOrderId,
        attemptKey: _pendingAttemptKey,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _actionReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (result == null) {
        _prepareStatus = HrOrderPrepareStatus.unknownOutcome;
        _prepareErrorMessage =
            'Основание по ключу попытки пока не подтверждено. Повторите проверку чтения.';
        onChanged();
        return;
      }
      if (result.orgId != orgId) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (result.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          result.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      _applyOrderResult(result, fromReread: true);
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _actionReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e),
          supportRef: _safeSupportRef(e),
        );
        onChanged();
        return;
      }
      _prepareStatus = HrOrderPrepareStatus.unknownOutcome;
      _prepareErrorMessage = 'Проверка результата не завершилась. Повторите чтение.';
      _safeCode = _safeProblemCode(e);
      _supportRef = _safeSupportRef(e);
      onChanged();
    }
  }

  void _applyOrderResult(HrPrepareOrderResult result, {required bool fromReread}) {
    _draftOrderId = result.orderId;
    _lastReceiptRef = result.receiptRef;
    if (result.periodResponsible.isNotEmpty) {
      _periodResponsible = result.periodResponsible;
    }
    final summary = result.toSummary();
    if (!result.basisAllowed) {
      _activeOrder = summary;
      _selectedOrderId = result.orderId;
      _prepareStatus = HrOrderPrepareStatus.basisDenied;
      _prepareErrorMessage = kHrOrdersBasisDeniedMsg;
      return;
    }
    if (!result.dateAllowed) {
      _activeOrder = summary;
      _selectedOrderId = result.orderId;
      _prepareStatus = HrOrderPrepareStatus.dateDenied;
      _prepareErrorMessage = kHrOrdersDateDeniedMsg;
      return;
    }
    final byId = <String, HrOrderSummary>{
      for (final existing in _items) existing.orderId: existing,
    };
    byId[summary.orderId] = summary;
    _items = byId.values.toList(growable: false);
    if (_status == HrOrdersStatus.empty) _status = HrOrdersStatus.ok;
    // Z212: Show reconciled order only when its contract matches the active selection.
    if (_selectedContractId.isEmpty || _selectedContractId == summary.contractId) {
      _activeOrder = summary;
      _selectedOrderId = summary.orderId;
    } else {
      _activeOrder = null;
      _selectedOrderId = '';
    }
    _prepareStatus = HrOrderPrepareStatus.saved;
    _prepareErrorMessage = fromReread
        ? 'Повторное чтение подтвердило единственную версию основания ${summary.orderId} (${summary.version}).'
        : '';
  }
}

final class HrOrdersView extends StatelessWidget {
  const HrOrdersView({
    super.key,
    required this.controller,
    required this.newOrderFocus,
    required this.rowFocusFor,
    required this.effectiveDateController,
    required this.durationController,
    required this.onEffectiveDateChanged,
    required this.onDurationChanged,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenPrepare,
    required this.onSelectContract,
    required this.onSubmitPrepare,
    required this.onRereadPending,
    required this.onOpenOrder,
    required this.onClosePanel,
    required this.onOpenHelp,
  });

  final HrOrdersController controller;
  final FocusNode newOrderFocus;
  final FocusNode Function(String orderId) rowFocusFor;
  final TextEditingController effectiveDateController;
  final TextEditingController durationController;
  final ValueChanged<String> onEffectiveDateChanged;
  final ValueChanged<String> onDurationChanged;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenPrepare;
  final ValueChanged<HrContractRef> onSelectContract;
  final VoidCallback onSubmitPrepare;
  final VoidCallback onRereadPending;
  final ValueChanged<HrOrderSummary> onOpenOrder;
  final VoidCallback onClosePanel;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final visible = status == HrOrdersStatus.forbidden
        ? const <HrOrderSummary>[]
        : controller.visibleItems;

    return AfCard(
      key: const ValueKey('hr_orders_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Кадровые документы',
            key: ValueKey('hr_orders_heading'),
            softWrap: true,
          ),
          const Text(
            kHrOrdersReadOnlyNote,
            key: ValueKey('hr_orders_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: hr.employee.read — ${controller.canReadEmployee ? 'да' : 'нет'}; '
            'hr.order.manage — ${controller.canManageOrder ? 'да' : 'нет'}; '
            'дата применения — ${controller.canAccessDate ? 'да' : 'отдельно/нет'}',
            key: const ValueKey('hr_orders_abilities'),
            softWrap: true,
          ),
          if (controller.snapshotLabel.isNotEmpty)
            Text(
              'Снимок · ${controller.snapshotLabel}',
              key: const ValueKey('hr_orders_snapshot'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('hr_new_order_btn'),
                focusNode: newOrderFocus,
                primary: true,
                onPressed: controller.canPrepareNewOrder ? onOpenPrepare : null,
                child: const Text('Подготовить приказ'),
              ),
              AfButton(
                key: const ValueKey('hr_orders_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить список'),
              ),
              AfButton(
                key: const ValueKey('hr_orders_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == HrOrdersStatus.unconfigured)
            AfCard(
              key: const ValueKey('hr_orders_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == HrOrdersStatus.loading ||
              status == HrOrdersStatus.loadingMore)
            const Text(
              'Загрузка кадровых документов…',
              key: ValueKey('hr_orders_loading'),
              softWrap: true,
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('hr_orders_incomplete_banner'),
              child: Text(kHrOrdersIncompleteNote, softWrap: true),
            ),
          if (status == HrOrdersStatus.forbidden ||
              status == HrOrdersStatus.error)
            AfCard(
              key: const ValueKey('hr_orders_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.safeCode.isNotEmpty)
                    Text('Код ошибки · ${controller.safeCode}', softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text(
                      'Код обращения · ${controller.supportRef}',
                      softWrap: true,
                    ),
                ],
              ),
            ),
          if (status != HrOrdersStatus.forbidden &&
              controller.availableContracts.isNotEmpty)
            _contractSelector(),
          if (status == HrOrdersStatus.empty)
            AfCard(
              key: const ValueKey('hr_orders_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canSelectEmployee
                        ? 'За период приказов нет.'
                        : kHrOrdersEmptyNoAccessMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('hr_orders_select_employee_btn'),
                    onPressed: controller.canSelectEmployee
                        ? onOpenPrepare
                        : null,
                    child: const Text(kHrOrdersEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (visible.isNotEmpty)
            Column(
              key: const ValueKey('hr_orders_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in visible) _orderRow(item),
              ],
            ),
          if (controller.nextCursor != null &&
              status != HrOrdersStatus.loading &&
              status != HrOrdersStatus.loadingMore &&
              status != HrOrdersStatus.forbidden)
            AfButton(
              key: const ValueKey('hr_orders_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.prepareStatus == HrOrderPrepareStatus.unknownOutcome ||
              controller.prepareStatus == HrOrderPrepareStatus.reconciling)
            _unknownOutcomeBanner(),
          if (controller.hasDetailOpen && status != HrOrdersStatus.forbidden)
            controller.panelMode == HrOrderPanelMode.prepare
                ? _preparePanel()
                : _detailPanel(),
        ],
      ),
    );
  }

  Widget _contractSelector() => Wrap(
    key: const ValueKey('hr_orders_contract_selector'),
    spacing: 6,
    runSpacing: 6,
    children: [
      for (final c in controller.availableContracts)
        AfButton(
          key: ValueKey('hr_contract_btn_${c.contractId}'),
          primary: controller.selectedContractId == c.contractId,
          onPressed: () => onSelectContract(c),
          child: Text('${c.employeeLabel} · ${c.contractLabel}', softWrap: true),
        ),
    ],
  );

  Widget _orderRow(HrOrderSummary item) => AfCard(
    key: ValueKey('hr_order_row_${item.orderId}'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 4,
      children: [
        if (!item.basisAllowed) ...[
          Text('Приказ ${item.orderId} — основание скрыто', softWrap: true),
          if (item.periodResponsible.isNotEmpty)
            Text(
              'Ответственный за период · ${item.periodResponsible}',
              softWrap: true,
            ),
        ] else ...[
          Text(
            '${item.orderId} · ${item.orderKind} · ${item.employeeLabel} · договор ${item.contractLabel}',
            softWrap: true,
          ),
          Text(
            'Дата действия: ${item.effectiveDate} · Отражение: ${item.postingPeriod} · '
            'Версия: ${item.version} · Длительность: ${item.durationDaysMilli} тыс. дн.',
            softWrap: true,
          ),
          Text(item.consequenceSummary, softWrap: true),
          if (item.closedPeriodLabel.isNotEmpty)
            Text(
              item.closedPeriodReopened
                  ? 'Внимание: период ${item.closedPeriodLabel} переоткрыт'
                  : 'Период ${item.closedPeriodLabel}: не переоткрыт',
              softWrap: true,
            ),
        ],
        AfButton(
          key: ValueKey('hr_open_order_${item.orderId}'),
          focusNode: rowFocusFor(item.orderId),
          onPressed: () => onOpenOrder(item),
          child: const Text('Открыть приказ'),
        ),
      ],
    ),
  );

  Widget _unknownOutcomeBanner() => AfCard(
    key: const ValueKey('hr_orders_unknown_outcome'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 6,
      children: [
        Text(
          controller.prepareErrorMessage.isNotEmpty
              ? controller.prepareErrorMessage
              : 'Результат сохранения основания не подтверждён.',
          softWrap: true,
        ),
        if (controller.pendingAttemptKey.isNotEmpty)
          Text(
            'Ключ попытки · ${controller.pendingAttemptKey}',
            key: const ValueKey('hr_orders_attempt_key'),
            softWrap: true,
          ),
        if (controller.safeCode.isNotEmpty)
          Text('Код ошибки · ${controller.safeCode}', softWrap: true),
        if (controller.supportRef.isNotEmpty)
          Text('Код обращения · ${controller.supportRef}', softWrap: true),
        AfButton(
          key: const ValueKey('hr_orders_reread_btn'),
          onPressed: controller.prepareStatus == HrOrderPrepareStatus.reconciling
              ? null
              : onRereadPending,
          child: Text(
            controller.prepareStatus == HrOrderPrepareStatus.reconciling
                ? 'Проверяем…'
                : 'Проверить результат H1',
          ),
        ),
      ],
    ),
  );

  Widget _preparePanel() => AfCard(
    key: const ValueKey('hr_orders_prepare_panel'),
    child: Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 6,
      children: [
        Row(
          children: [
            const Expanded(
              child: Text(
                'Подготовка приказа (черновик до утверждения)',
                key: ValueKey('hr_orders_prepare_heading'),
                softWrap: true,
              ),
            ),
            AfButton(
              key: const ValueKey('hr_orders_panel_close_btn'),
              onPressed: onClosePanel,
              child: const Text('Закрыть'),
            ),
          ],
        ),
        Text(
          'Сотрудник: ${controller.selectedEmployeeId.isEmpty ? 'не выбран' : controller.selectedEmployeeId} · '
          'Договор: ${controller.selectedContractId.isEmpty ? 'не выбран' : controller.selectedContractId}',
          key: const ValueKey('hr_orders_prepare_target'),
          softWrap: true,
        ),
        Text(
          'Дата действия: ${controller.draftEffectiveDate} · '
          'Месяц отражения: ${controller.draftPostingPeriod} · '
          'Длительность: ${controller.draftDurationDaysMilli} тыс. дн.',
          key: const ValueKey('hr_orders_prepare_dates'),
          softWrap: true,
        ),
        AfTextField(
          key: const ValueKey('hr_orders_effective_date_field'),
          controller: effectiveDateController,
          label: 'Дата применения (ГГГГ-ММ-ДД)',
          onChanged: onEffectiveDateChanged,
        ),
        AfTextField(
          key: const ValueKey('hr_orders_duration_field'),
          controller: durationController,
          label: 'Длительность (тысячные дня)',
          onChanged: onDurationChanged,
        ),
        if (controller.prepareStatus == HrOrderPrepareStatus.saved &&
            controller.prepareErrorMessage.isNotEmpty)
          Text(
            controller.prepareErrorMessage,
            key: const ValueKey('hr_orders_prepare_reconciled'),
            softWrap: true,
          ),
        if (controller.prepareStatus == HrOrderPrepareStatus.error ||
            controller.prepareStatus == HrOrderPrepareStatus.basisDenied ||
            controller.prepareStatus == HrOrderPrepareStatus.dateDenied)
          AfCard(
            key: const ValueKey('hr_orders_prepare_error'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 4,
              children: [
                Text(controller.prepareErrorMessage, softWrap: true),
                if (controller.periodResponsible.isNotEmpty)
                  Text(
                    'Ответственный за период · ${controller.periodResponsible}',
                    softWrap: true,
                  ),
              ],
            ),
          ),
        AfButton(
          key: const ValueKey('hr_orders_submit_btn'),
          primary: true,
          onPressed: controller.canPrepareNewOrder ? onSubmitPrepare : null,
          child: const Text('Сохранить черновик приказа'),
        ),
      ],
    ),
  );

  Widget _detailPanel() {
    final o = controller.activeOrder;
    return AfCard(
      key: ValueKey('hr_order_detail_${controller.selectedOrderId}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  'Приказ ${controller.selectedOrderId}',
                  key: const ValueKey('hr_order_detail_heading'),
                  softWrap: true,
                ),
              ),
              AfButton(
                key: const ValueKey('hr_orders_panel_close_btn'),
                onPressed: onClosePanel,
                child: const Text('Закрыть'),
              ),
            ],
          ),
          if (o != null && (!o.basisAllowed || !o.dateAllowed)) ...[
            AfCard(
              key: const ValueKey('hr_order_detail_denied'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    !o.basisAllowed
                        ? kHrOrdersBasisDeniedMsg
                        : kHrOrdersDateDeniedMsg,
                    softWrap: true,
                  ),
                  if ((o.periodResponsible.isNotEmpty
                          ? o.periodResponsible
                          : controller.periodResponsible)
                      .isNotEmpty)
                    Text(
                      'Ответственный за период · ${o.periodResponsible.isNotEmpty ? o.periodResponsible : controller.periodResponsible}',
                      softWrap: true,
                    ),
                ],
              ),
            ),
          ] else if (o != null) ...[
            Text(
              'Сотрудник · ${o.employeeLabel} (${o.employeeId})',
              softWrap: true,
            ),
            Text(
              'Договор · ${o.contractLabel} (${o.contractId})',
              key: const ValueKey('hr_order_detail_contract'),
              softWrap: true,
            ),
            Text(
              'Дата действия · ${o.effectiveDate}',
              key: const ValueKey('hr_order_detail_effective_date'),
              softWrap: true,
            ),
            Text(
              'Месяц отражения · ${o.postingPeriod}',
              key: const ValueKey('hr_order_detail_posting_period'),
              softWrap: true,
            ),
            Text(
              'Последствия до утверждения · ${o.consequenceSummary}',
              key: const ValueKey('hr_order_detail_consequence'),
              softWrap: true,
            ),
            if (o.closedPeriodLabel.isNotEmpty)
              Text(
                o.closedPeriodReopened
                    ? 'Период ${o.closedPeriodLabel} переоткрыт'
                    : 'Период ${o.closedPeriodLabel}: не переоткрыт',
                key: const ValueKey('hr_order_detail_period_guard'),
                softWrap: true,
              ),
            if (controller.prepareStatus == HrOrderPrepareStatus.saved &&
                controller.prepareErrorMessage.isNotEmpty)
              Text(
                controller.prepareErrorMessage,
                key: const ValueKey('hr_order_detail_reconciled'),
                softWrap: true,
              ),
          ],
        ],
      ),
    );
  }
}
