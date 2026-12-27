/// State and contracts for `hr_payroll` timesheets deviation check (`L47a` / `Z213`).
///
/// Covers `aifina.hr_payroll.timesheets` + `check_time`.
/// - Requires an injected [HrTimesheetsDataSource]; otherwise stays fail-closed
///   without `standalone_owner`, `lastDraft`, or synthetic data substitution.
/// - Checks `hr.employee.read`, department timesheet access, and basis order
///   access independently.
/// - Keeps pending/unknown-outcome (`attemptKey`) state on the host controller
///   outside destroyed panel widgets so 1366/1367 px resizes and collapse/expand
///   cycles never lose an in-flight clarification attempt or trigger a duplicate write.
/// - Uses epoch/seq/org/permissionsVersion fencing to discard stale responses and
///   wipes fields immediately on `p7` -> `p8` revocation, 401/403, org switch, or
///   route removal from the rail.
library;

import '../transport/aifina_transport.dart';

const String kHrTimesheetsScreenId = 'aifina.hr_payroll.timesheets';
const String kHrCheckTimeActionId = 'check_time';

const String kHrTimesheetsUnconfiguredMsg =
    'Источник табелей не подключён (граница поставки: HTTP/FRB маршрут чтения и проверки отклонений timesheets / check_time отсутствует в aifina-api; GET /api/v1/ui/screens/hr_payroll возвращает sectionEndpoints только с pii_cards и open_employee, POST /api/v1/seams/attendance/batches предназначен только для подписанного импорта ЗУП, а локальный мост не содержит роли hr_payroll). Действие «Проверить отклонения» закрыто без подстановки владельца.';
const String kHrTimesheetsForbiddenMsg =
    'Доступ к табелям закрыт или отозван (требуется hr.employee.read и отдельное право на табель подразделения).';
const String kHrTimesheetsDeptDeniedMsg =
    'Право на табель выбранного подразделения отсутствует. Строки других подразделений не раскрываются.';
const String kHrTimesheetsBasisDeniedMsg =
    'Доступ к основанию отклонения (приказ) запрещён. Поля закрытого документа скрыты.';
const String kHrTimesheetsRevokedMsg =
    'Права доступа изменились. Прежние данные табеля закрыты; выполните повторный вход или проверку допуска.';
const String kHrTimesheetsReadOnlyNote =
    'Режим «Кадры и расчёт»: месяц и отклонения времени по подразделениям. Автоматическое начисление при отсутствии основания запрещено.';
const String kHrTimesheetsEmptySelectLabel = 'Выбрать месяц и подразделение';
const String kHrTimesheetsEmptyNoAccessMsg =
    'Нет доступных строк табеля. Шаг «Выбрать месяц и подразделение» закрыт без прав hr.employee.read и допуска к табелю подразделения.';
const String kHrTimesheetsIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии отклонений запрещён.';
const String kHrTimesheetsUnknownOutcomeMsg =
    'Ответ запроса уточнения потерян. Повторная отправка заблокирована до повторного чтения по ключу попытки.';

final _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');
final _kPeriodRe = RegExp(r'^\d{4}-\d{2}$');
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

String formatMilliDaysRu(String raw) {
  final trimmed = raw.trim();
  if (!_kIntStrRe.hasMatch(trimmed)) return '—';
  return '$trimmed тыс. дн.';
}

enum HrTimesheetsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

enum HrTimesheetClarifyStatus {
  idle,
  submitting,
  unknownOutcome,
  reconciling,
  notified,
  linked,
  basisDenied,
  forbidden,
  error,
}

final class HrDepartmentRef {
  const HrDepartmentRef({
    required this.departmentId,
    required this.departmentLabel,
    required this.orgId,
  });

  final String departmentId;
  final String departmentLabel;
  final String orgId;
}

final class HrTimesheetDeviationRow {
  const HrTimesheetDeviationRow({
    required this.rowId,
    required this.orgId,
    required this.period,
    required this.departmentId,
    required this.departmentLabel,
    required this.employeeId,
    required this.employeeLabel,
    required this.contractId,
    required this.contractLabel,
    required this.initialDaysMilli,
    required this.deviationDaysMilli,
    this.basisOrderId,
    this.basisAllowed = true,
    this.departmentAllowed = true,
    this.displacedDaysMilli,
    this.remainingDaysMilli,
    this.autoAccrualCount = '0',
    this.status = 'missing_basis',
    this.note = '',
    this.responsible = '',
  });

  final String rowId;
  final String orgId;
  final String period;
  final String departmentId;
  final String departmentLabel;
  final String employeeId;
  final String employeeLabel;
  final String contractId;
  final String contractLabel;
  final String initialDaysMilli;
  final String deviationDaysMilli;
  final String? basisOrderId;
  final bool basisAllowed;
  final bool departmentAllowed;
  final String? displacedDaysMilli;
  final String? remainingDaysMilli;
  final String autoAccrualCount;
  final String status;
  final String note;
  final String responsible;
}

final class HrTimesheetsListResponse {
  const HrTimesheetsListResponse({
    required this.orgId,
    required this.period,
    required this.canReadEmployee,
    required this.canReadDepartmentTimesheet,
    required this.allowedDepartmentIds,
    this.availableDepartments = const <HrDepartmentRef>[],
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.snapshotLabel = '',
    this.nextCursor,
    this.responsible = '',
  });

  final String orgId;
  final String period;
  final bool canReadEmployee;
  final bool canReadDepartmentTimesheet;
  final List<String> allowedDepartmentIds;
  final List<HrDepartmentRef> availableDepartments;
  final bool complete;
  final List<HrTimesheetDeviationRow> items;
  final String permissionsVersion;
  final String snapshotLabel;
  final String? nextCursor;
  final String responsible;
}

final class HrTimesheetClarifyResult {
  const HrTimesheetClarifyResult({
    required this.orgId,
    required this.rowId,
    required this.departmentId,
    required this.attemptKey,
    this.receiptRef = '',
    this.basisOrderId,
    this.basisAllowed = true,
    this.displacedDaysMilli,
    this.remainingDaysMilli,
    this.autoAccrualCount = '0',
    required this.status,
    this.updatedRow,
    this.duplicateOfExisting = false,
    this.permissionsVersion = '',
    this.responsible = '',
  });

  final String orgId;
  final String rowId;
  final String departmentId;
  final String attemptKey;
  final String receiptRef;
  final String? basisOrderId;
  final bool basisAllowed;
  final String? displacedDaysMilli;
  final String? remainingDaysMilli;
  final String autoAccrualCount;
  final String status;
  final HrTimesheetDeviationRow? updatedRow;
  final bool duplicateOfExisting;
  final String permissionsVersion;
  final String responsible;
}

abstract interface class HrTimesheetsDataSource {
  Future<HrTimesheetsListResponse> listDeviations({
    required String orgId,
    required String period,
    String departmentId = '',
    String? cursor,
    int limit = 25,
  });

  Future<HrTimesheetClarifyResult> requestClarification({
    required String orgId,
    required String period,
    required String departmentId,
    required String rowId,
    required String attemptKey,
  });

  Future<HrTimesheetClarifyResult?> rereadClarification({
    required String orgId,
    required String attemptKey,
    String rowId = '',
    String departmentId = '',
  });
}

final class HrTimesheetsController {
  HrTimesheetsStatus status = HrTimesheetsStatus.idle;
  String boundOrgId = '';
  String selectedPeriod = '';
  String selectedDepartmentId = '';
  String boundPermissionsVersion = '';
  String snapshotLabel = '';
  String errorMessage = '';
  String safeCode = '';
  String supportRef = '';
  String responsible = '';
  String? nextCursor;
  bool complete = true;
  bool canReadEmployee = false;
  bool canReadDepartmentTimesheet = false;
  bool hasLoaded = false;

  List<String> allowedDepartmentIds = const <String>[];
  List<HrDepartmentRef> availableDepartments = const <HrDepartmentRef>[];
  List<HrTimesheetDeviationRow> items = const <HrTimesheetDeviationRow>[];

  String selectedRowId = '';
  String focusReturnRowId = '';
  bool showSelectionPanel = false;

  HrTimesheetClarifyStatus clarifyStatus = HrTimesheetClarifyStatus.idle;
  String clarifyRowId = '';
  String clarifyDepartmentId = '';
  String pendingAttemptKey = '';
  String clarifyReceiptRef = '';
  String clarifyMessage = '';
  String clarifyResponsible = '';
  bool clarifyDuplicate = false;

  int _seq = 0;
  int _attemptCounter = 0;

  bool get hasDetailOpen => selectedRowId.isNotEmpty || showSelectionPanel;
  bool get isIncompleteSnapshot => hasLoaded && !complete;
  bool get canSelectMonthAndDepartment =>
      canReadEmployee && canReadDepartmentTimesheet;
  bool get canRequestClarification =>
      status != HrTimesheetsStatus.unconfigured &&
      status != HrTimesheetsStatus.forbidden &&
      canReadEmployee &&
      canReadDepartmentTimesheet &&
      clarifyStatus != HrTimesheetClarifyStatus.submitting &&
      clarifyStatus != HrTimesheetClarifyStatus.unknownOutcome &&
      clarifyStatus != HrTimesheetClarifyStatus.reconciling;

  List<HrTimesheetDeviationRow> get visibleItems {
    if (status == HrTimesheetsStatus.forbidden ||
        !canReadEmployee ||
        !canReadDepartmentTimesheet) {
      return const <HrTimesheetDeviationRow>[];
    }
    return items
        .where(
          (row) =>
              row.orgId == boundOrgId &&
              row.departmentAllowed &&
              allowedDepartmentIds.contains(row.departmentId) &&
              (selectedDepartmentId.isEmpty ||
                  row.departmentId == selectedDepartmentId),
        )
        .toList(growable: false);
  }

  HrTimesheetDeviationRow? get activeRow {
    if (selectedRowId.isEmpty) return null;
    for (final row in visibleItems) {
      if (row.rowId == selectedRowId) return row;
    }
    return null;
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _seq++;
    boundOrgId = orgId;
    selectedPeriod = period;
    selectedDepartmentId = '';
    boundPermissionsVersion = permissionsVersion;
    _wipeData();
    status = HrTimesheetsStatus.idle;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied'}) {
    _seq++;
    _wipeData();
    canReadEmployee = false;
    canReadDepartmentTimesheet = false;
    status = HrTimesheetsStatus.forbidden;
    errorMessage = kHrTimesheetsRevokedMsg;
    safeCode = code;
  }

  void _wipeData() {
    snapshotLabel = '';
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    responsible = '';
    nextCursor = null;
    complete = true;
    hasLoaded = false;
    canReadEmployee = false;
    canReadDepartmentTimesheet = false;
    allowedDepartmentIds = const <String>[];
    availableDepartments = const <HrDepartmentRef>[];
    items = const <HrTimesheetDeviationRow>[];
    selectedRowId = '';
    focusReturnRowId = '';
    showSelectionPanel = false;
    _clearClarify();
  }

  void _clearClarify() {
    clarifyStatus = HrTimesheetClarifyStatus.idle;
    clarifyRowId = '';
    clarifyDepartmentId = '';
    pendingAttemptKey = '';
    clarifyReceiptRef = '';
    clarifyMessage = '';
    clarifyResponsible = '';
    clarifyDuplicate = false;
  }

  void openSelectionPanel() {
    if (!canSelectMonthAndDepartment || status == HrTimesheetsStatus.forbidden) {
      return;
    }
    selectedRowId = '';
    showSelectionPanel = true;
  }

  void selectDepartment(String departmentId) {
    if (status == HrTimesheetsStatus.forbidden) return;
    selectedDepartmentId = departmentId.trim();
    if (selectedRowId.isNotEmpty && activeRow == null) {
      selectedRowId = '';
    }
  }

  void updatePeriod(String period) {
    if (status == HrTimesheetsStatus.forbidden) return;
    selectedPeriod = period.trim();
  }

  void openRowDetail(HrTimesheetDeviationRow row) {
    if (status == HrTimesheetsStatus.forbidden ||
        !canReadEmployee ||
        !canReadDepartmentTimesheet ||
        !row.departmentAllowed ||
        !allowedDepartmentIds.contains(row.departmentId)) {
      return;
    }
    showSelectionPanel = false;
    selectedRowId = row.rowId;
    focusReturnRowId = row.rowId;
  }

  void closeDetailPanel() {
    selectedRowId = '';
    showSelectionPanel = false;
  }

  bool _isStale(int seq, String orgId, String permissionsVersion) {
    if (seq != _seq) return true;
    if (boundOrgId != orgId) return true;
    if (permissionsVersion.isNotEmpty &&
        boundPermissionsVersion.isNotEmpty &&
        permissionsVersion != boundPermissionsVersion) {
      return true;
    }
    return false;
  }

  Future<void> loadDeviations(
    HrTimesheetsDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    String departmentId = '',
    bool loadMore = false,
    required void Function() onChanged,
  }) async {
    if (orgId.isEmpty || source == null) {
      _seq++;
      _wipeData();
      boundOrgId = orgId;
      selectedPeriod = period;
      boundPermissionsVersion = permissionsVersion;
      status = HrTimesheetsStatus.unconfigured;
      errorMessage = kHrTimesheetsUnconfiguredMsg;
      onChanged();
      return;
    }

    if (boundOrgId != orgId ||
        (boundPermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            boundPermissionsVersion != permissionsVersion)) {
      clearOnContextChange(
        orgId: orgId,
        period: period,
        permissionsVersion: permissionsVersion,
      );
    }

    final effectivePeriod = period.trim().isNotEmpty
        ? period.trim()
        : selectedPeriod.trim();
    final effectiveDept = departmentId.trim().isNotEmpty
        ? departmentId.trim()
        : selectedDepartmentId.trim();
    selectedPeriod = effectivePeriod;
    selectedDepartmentId = effectiveDept;

    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final seq = ++_seq;
    status = loadMore ? HrTimesheetsStatus.loadingMore : HrTimesheetsStatus.loading;
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    onChanged();

    try {
      final resp = await source.listDeviations(
        orgId: orgId,
        period: effectivePeriod,
        departmentId: effectiveDept,
        cursor: cursor,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (resp.orgId != orgId) return;
      if (resp.permissionsVersion.isNotEmpty &&
          boundPermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != boundPermissionsVersion) {
        clearOnRevocation();
        boundPermissionsVersion = resp.permissionsVersion;
        onChanged();
        return;
      }

      boundOrgId = orgId;
      if (resp.permissionsVersion.isNotEmpty) {
        boundPermissionsVersion = resp.permissionsVersion;
      }
      if (resp.period.isNotEmpty && _kPeriodRe.hasMatch(resp.period)) {
        selectedPeriod = resp.period;
      }
      canReadEmployee = resp.canReadEmployee;
      canReadDepartmentTimesheet = resp.canReadDepartmentTimesheet;
      snapshotLabel = resp.snapshotLabel;
      responsible = resp.responsible;
      complete = resp.complete;
      hasLoaded = true;

      if (!resp.canReadEmployee || !resp.canReadDepartmentTimesheet) {
        items = const <HrTimesheetDeviationRow>[];
        allowedDepartmentIds = const <String>[];
        availableDepartments = const <HrDepartmentRef>[];
        selectedRowId = '';
        showSelectionPanel = false;
        nextCursor = null;
        status = HrTimesheetsStatus.forbidden;
        errorMessage = !resp.canReadEmployee
            ? kHrTimesheetsForbiddenMsg
            : kHrTimesheetsDeptDeniedMsg;
        onChanged();
        return;
      }

      final allowed = List<String>.unmodifiable(resp.allowedDepartmentIds);
      allowedDepartmentIds = allowed;
      availableDepartments = List<HrDepartmentRef>.unmodifiable(
        resp.availableDepartments.where(
          (d) => d.orgId == orgId && allowed.contains(d.departmentId),
        ),
      );

      final filtered = resp.items.where(
        (r) =>
            r.orgId == orgId &&
            r.departmentAllowed &&
            allowed.contains(r.departmentId) &&
            (effectiveDept.isEmpty || r.departmentId == effectiveDept),
      );

      final merged = <HrTimesheetDeviationRow>[
        if (loadMore) ...items,
        ...filtered,
      ];
      items = List<HrTimesheetDeviationRow>.unmodifiable(merged);
      nextCursor = resp.nextCursor;
      if (selectedRowId.isNotEmpty && activeRow == null) {
        selectedRowId = '';
      }
      status = visibleItems.isEmpty
          ? HrTimesheetsStatus.empty
          : HrTimesheetsStatus.ok;
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e).isNotEmpty
              ? _safeProblemCode(e)
              : 'aifina.auth.permission_denied',
        );
        supportRef = _safeSupportRef(e);
      } else {
        status = HrTimesheetsStatus.error;
        errorMessage = 'Не удалось загрузить отклонения табеля.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> requestClarification(
    HrTimesheetsDataSource? source, {
    required String orgId,
    required HrTimesheetDeviationRow row,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null) {
      status = HrTimesheetsStatus.unconfigured;
      errorMessage = kHrTimesheetsUnconfiguredMsg;
      onChanged();
      return;
    }
    if (!canRequestClarification ||
        row.orgId != orgId ||
        !row.departmentAllowed ||
        !allowedDepartmentIds.contains(row.departmentId)) {
      return;
    }

    final seq = _seq;
    final attemptKey = 'ts_clarify_${++_attemptCounter}_${row.rowId}';
    clarifyStatus = HrTimesheetClarifyStatus.submitting;
    clarifyRowId = row.rowId;
    clarifyDepartmentId = row.departmentId;
    pendingAttemptKey = attemptKey;
    clarifyReceiptRef = '';
    clarifyMessage = '';
    clarifyResponsible = row.responsible;
    clarifyDuplicate = false;
    onChanged();

    try {
      final result = await source.requestClarification(
        orgId: orgId,
        period: row.period,
        departmentId: row.departmentId,
        rowId: row.rowId,
        attemptKey: attemptKey,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      _applyClarifyResult(result);
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e).isNotEmpty
              ? _safeProblemCode(e)
              : 'aifina.auth.permission_denied',
        );
        supportRef = _safeSupportRef(e);
      } else if (_isUnknownOutcome(e)) {
        clarifyStatus = HrTimesheetClarifyStatus.unknownOutcome;
        clarifyMessage = kHrTimesheetsUnknownOutcomeMsg;
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      } else {
        clarifyStatus = HrTimesheetClarifyStatus.error;
        clarifyMessage = 'Не удалось отправить запрос уточнения.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> rereadClarification(
    HrTimesheetsDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null || pendingAttemptKey.isEmpty || orgId != boundOrgId) {
      return;
    }
    final seq = _seq;
    final attemptKey = pendingAttemptKey;
    clarifyStatus = HrTimesheetClarifyStatus.reconciling;
    onChanged();

    try {
      final result = await source.rereadClarification(
        orgId: orgId,
        attemptKey: attemptKey,
        rowId: clarifyRowId,
        departmentId: clarifyDepartmentId,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (result == null) {
        clarifyStatus = HrTimesheetClarifyStatus.unknownOutcome;
        clarifyMessage =
            'Квитанция по ключу попытки ещё не найдена. Повторная отправка заблокирована.';
      } else {
        _applyClarifyResult(result);
      }
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e).isNotEmpty
              ? _safeProblemCode(e)
              : 'aifina.auth.permission_denied',
        );
        supportRef = _safeSupportRef(e);
      } else {
        clarifyStatus = HrTimesheetClarifyStatus.unknownOutcome;
        clarifyMessage = kHrTimesheetsUnknownOutcomeMsg;
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  void _applyClarifyResult(HrTimesheetClarifyResult result) {
    if (result.orgId != boundOrgId ||
        !allowedDepartmentIds.contains(result.departmentId)) {
      return;
    }
    clarifyReceiptRef = result.receiptRef;
    clarifyDuplicate = result.duplicateOfExisting;
    clarifyResponsible = result.responsible;
    if (result.permissionsVersion.isNotEmpty) {
      boundPermissionsVersion = result.permissionsVersion;
    }

    if (!result.basisAllowed) {
      clarifyStatus = HrTimesheetClarifyStatus.basisDenied;
      clarifyMessage = kHrTimesheetsBasisDeniedMsg;
      items = List<HrTimesheetDeviationRow>.unmodifiable(
        items.map((r) {
          if (r.rowId != result.rowId) return r;
          return HrTimesheetDeviationRow(
            rowId: r.rowId,
            orgId: r.orgId,
            period: r.period,
            departmentId: r.departmentId,
            departmentLabel: r.departmentLabel,
            employeeId: r.employeeId,
            employeeLabel: r.employeeLabel,
            contractId: r.contractId,
            contractLabel: r.contractLabel,
            initialDaysMilli: r.initialDaysMilli,
            deviationDaysMilli: r.deviationDaysMilli,
            basisOrderId: null,
            basisAllowed: false,
            departmentAllowed: r.departmentAllowed,
            displacedDaysMilli: null,
            remainingDaysMilli: null,
            autoAccrualCount: result.autoAccrualCount,
            status: 'basis_denied',
            note: '',
            responsible: result.responsible.isNotEmpty
                ? result.responsible
                : r.responsible,
          );
        }),
      );
      return;
    }

    final updated = result.updatedRow;
    items = List<HrTimesheetDeviationRow>.unmodifiable(
      items.map((r) {
        if (r.rowId != result.rowId) return r;
        if (updated != null &&
            updated.orgId == boundOrgId &&
            updated.departmentAllowed &&
            allowedDepartmentIds.contains(updated.departmentId)) {
          return updated;
        }
        return HrTimesheetDeviationRow(
          rowId: r.rowId,
          orgId: r.orgId,
          period: r.period,
          departmentId: r.departmentId,
          departmentLabel: r.departmentLabel,
          employeeId: r.employeeId,
          employeeLabel: r.employeeLabel,
          contractId: r.contractId,
          contractLabel: r.contractLabel,
          initialDaysMilli: r.initialDaysMilli,
          deviationDaysMilli: r.deviationDaysMilli,
          basisOrderId: result.basisOrderId,
          basisAllowed: result.basisAllowed,
          departmentAllowed: r.departmentAllowed,
          displacedDaysMilli: result.displacedDaysMilli,
          remainingDaysMilli: result.remainingDaysMilli,
          autoAccrualCount: result.autoAccrualCount,
          status: result.status,
          note: r.note,
          responsible: result.responsible.isNotEmpty
              ? result.responsible
              : r.responsible,
        );
      }),
    );

    if (result.basisOrderId != null && result.basisOrderId!.isNotEmpty) {
      clarifyStatus = HrTimesheetClarifyStatus.linked;
      clarifyMessage = result.duplicateOfExisting
          ? 'Повторное уведомление учтено без дублирования: основание ${result.basisOrderId}, '
                'вытеснено ${formatMilliDaysRu(result.displacedDaysMilli ?? '0')}, '
                'остаётся ${formatMilliDaysRu(result.remainingDaysMilli ?? '0')}, '
                'автоначислений: ${result.autoAccrualCount}.'
          : 'Основание ${result.basisOrderId} связано: '
                'вытеснено ${formatMilliDaysRu(result.displacedDaysMilli ?? '0')}, '
                'остаётся ${formatMilliDaysRu(result.remainingDaysMilli ?? '0')}, '
                'автоначислений: ${result.autoAccrualCount}.';
    } else {
      clarifyStatus = HrTimesheetClarifyStatus.notified;
      clarifyMessage =
          'Запрос уточнения зарегистрирован. Основание ещё не получено; автоматических начислений: ${result.autoAccrualCount}.';
    }
  }
}
