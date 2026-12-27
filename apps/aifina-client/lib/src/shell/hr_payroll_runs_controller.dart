/// State and contracts for `hr_payroll` payroll runs preview (`L48a` / `Z214`).
///
/// Covers `aifina.hr_payroll.payroll_runs` + `preview_payroll`.
/// - Requires an injected [HrPayrollRunsDataSource]; otherwise stays fail-closed
///   without `standalone_owner`, `lastDraft`, or synthetic data substitution.
/// - Checks `payroll.summary.read`, `payroll.sensitive.read`, and
///   `payroll.run.calculate` independently.
/// - Keeps pending/unknown-outcome (`attemptKey`) state and selected row focus
///   return on the host controller outside destroyed widgets so 1366/1367 px
///   resizes never lose an in-flight preview attempt.
/// - All money values are decimal minor-unit strings (kopeks, zero `double`),
///   and day counts are decimal milli-day strings.
library;

import '../transport/aifina_transport.dart';

const String kHrPayrollRunsScreenId = 'aifina.hr_payroll.payroll_runs';
const String kHrPreviewPayrollActionId = 'preview_payroll';

const String kHrPayrollRunsUnconfiguredMsg =
    'Источник расчётов зарплаты не подключён (граница поставки: HTTP/FRB маршрут payroll_runs / preview_payroll отсутствует в aifina-api; GET /api/v1/ui/screens/hr_payroll возвращает sectionEndpoints только с pii_cards и open_employee, а локальный мост не содержит роли hr_payroll). Действие «Проверить начисления» закрыто без подстановки владельца.';
const String kHrPayrollRunsForbiddenMsg =
    'Доступ к расчёту зарплаты закрыт или отозван (требуется payroll.summary.read; отдельно payroll.sensitive.read и payroll.run.calculate).';
const String kHrPayrollRunsBasisDeniedMsg =
    'Доступ к основанию расхождения (приказ) запрещён. Поля закрытого основания скрыты.';
const String kHrPayrollRunsRevokedMsg =
    'Права доступа изменились. Прежние поля расчёта закрыты; выполните повторный вход или проверку допуска.';
const String kHrPayrollRunsReadOnlyNote =
    'Режим «Кадры и расчёт»: расчёты и расхождения с прошлым периодом. Отрицательная разница ждёт решения; автоматическое удержание, повторное начисление и подпись запрещены.';
const String kHrPayrollRunsEmptySelectLabel = 'Выбрать расчётный период';
const String kHrPayrollRunsEmptyNoAccessMsg =
    'Нет доступных расчётов. Шаг «Выбрать расчётный период» закрыт без права payroll.summary.read.';
const String kHrPayrollRunsIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Вывод об отсутствии расхождений запрещён.';
const String kHrPayrollRunsUnknownOutcomeMsg =
    'Ответ предварительного расчёта потерян. Повторная отправка заблокирована до повторного чтения по ключу попытки.';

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

String formatKopeksRu(String raw) {
  final trimmed = raw.trim();
  if (!_kIntStrRe.hasMatch(trimmed)) return '—';
  return '$trimmed коп.';
}

String formatPayrollMilliDaysRu(String raw) {
  final trimmed = raw.trim();
  if (!_kIntStrRe.hasMatch(trimmed)) return '—';
  return '$trimmed тыс. дн.';
}

enum HrPayrollRunsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

enum HrPayrollPreviewStatus {
  idle,
  submitting,
  unknownOutcome,
  reconciling,
  ready,
  basisDenied,
  forbidden,
  error,
}

final class HrPayrollRunRow {
  const HrPayrollRunRow({
    required this.rowId,
    required this.orgId,
    required this.postingPeriod,
    required this.sourcePeriod,
    required this.runVersion,
    required this.employeeId,
    required this.employeeLabel,
    required this.contractId,
    required this.contractLabel,
    required this.previousAmountMinor,
    required this.newAmountMinor,
    required this.deltaAmountMinor,
    required this.previousDaysMilli,
    required this.newDaysMilli,
    this.basisOrderId,
    this.basisAllowed = true,
    this.sensitiveAllowed = true,
    this.awaitingDecision = true,
    this.autoWithholdCount = '0',
    this.repeatAccrualCount = '0',
    this.signatureCount = '0',
    this.currency = 'RUB',
    this.responsible = '',
  });

  final String rowId;
  final String orgId;
  final String postingPeriod;
  final String sourcePeriod;
  final String runVersion;
  final String employeeId;
  final String employeeLabel;
  final String contractId;
  final String contractLabel;
  final String previousAmountMinor;
  final String newAmountMinor;
  final String deltaAmountMinor;
  final String previousDaysMilli;
  final String newDaysMilli;
  final String? basisOrderId;
  final bool basisAllowed;
  final bool sensitiveAllowed;
  final bool awaitingDecision;
  final String autoWithholdCount;
  final String repeatAccrualCount;
  final String signatureCount;
  final String currency;
  final String responsible;
}

final class HrPayrollRunsResponse {
  const HrPayrollRunsResponse({
    required this.orgId,
    required this.period,
    required this.canReadSummary,
    required this.canReadSensitive,
    required this.canCalculate,
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.snapshotLabel = '',
    this.nextCursor,
    this.responsible = '',
  });

  final String orgId;
  final String period;
  final bool canReadSummary;
  final bool canReadSensitive;
  final bool canCalculate;
  final bool complete;
  final List<HrPayrollRunRow> items;
  final String permissionsVersion;
  final String snapshotLabel;
  final String? nextCursor;
  final String responsible;
}

final class HrPayrollPreviewResult {
  const HrPayrollPreviewResult({
    required this.orgId,
    required this.rowId,
    required this.attemptKey,
    this.receiptRef = '',
    this.runVersion = '',
    this.basisOrderId,
    this.basisAllowed = true,
    this.previousAmountMinor = '',
    this.newAmountMinor = '',
    this.deltaAmountMinor = '',
    this.previousDaysMilli = '',
    this.newDaysMilli = '',
    this.awaitingDecision = true,
    this.autoWithholdCount = '0',
    this.repeatAccrualCount = '0',
    this.signatureCount = '0',
    this.permissionsVersion = '',
    this.responsible = '',
    this.updatedRow,
  });

  final String orgId;
  final String rowId;
  final String attemptKey;
  final String receiptRef;
  final String runVersion;
  final String? basisOrderId;
  final bool basisAllowed;
  final String previousAmountMinor;
  final String newAmountMinor;
  final String deltaAmountMinor;
  final String previousDaysMilli;
  final String newDaysMilli;
  final bool awaitingDecision;
  final String autoWithholdCount;
  final String repeatAccrualCount;
  final String signatureCount;
  final String permissionsVersion;
  final String responsible;
  final HrPayrollRunRow? updatedRow;
}

abstract interface class HrPayrollRunsDataSource {
  Future<HrPayrollRunsResponse> listRuns({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 25,
  });

  Future<HrPayrollPreviewResult> previewPayroll({
    required String orgId,
    required String period,
    required String rowId,
    required String attemptKey,
  });

  Future<HrPayrollPreviewResult?> rereadPreview({
    required String orgId,
    required String attemptKey,
    String rowId = '',
  });
}

final class HrPayrollRunsController {
  HrPayrollRunsStatus status = HrPayrollRunsStatus.idle;
  String boundOrgId = '';
  String selectedPeriod = '';
  String boundPermissionsVersion = '';
  String snapshotLabel = '';
  String errorMessage = '';
  String safeCode = '';
  String supportRef = '';
  String responsible = '';
  String? nextCursor;
  bool complete = true;
  bool hasLoaded = false;

  bool canReadSummary = false;
  bool canReadSensitive = false;
  bool canCalculate = false;

  List<HrPayrollRunRow> items = const <HrPayrollRunRow>[];

  String selectedRowId = '';
  String focusReturnRowId = '';
  bool showPeriodPanel = false;
  bool showBasisPanel = false;

  HrPayrollPreviewStatus previewStatus = HrPayrollPreviewStatus.idle;
  String previewRowId = '';
  String pendingAttemptKey = '';
  String previewReceiptRef = '';
  String previewMessage = '';

  int _seq = 0;
  int _attemptCounter = 0;

  bool get hasDetailOpen =>
      selectedRowId.isNotEmpty || showPeriodPanel || showBasisPanel;
  bool get isIncompleteSnapshot => hasLoaded && !complete;
  bool get canPreviewPayroll =>
      status != HrPayrollRunsStatus.unconfigured &&
      status != HrPayrollRunsStatus.forbidden &&
      canReadSummary &&
      canCalculate &&
      previewStatus != HrPayrollPreviewStatus.submitting &&
      previewStatus != HrPayrollPreviewStatus.unknownOutcome &&
      previewStatus != HrPayrollPreviewStatus.reconciling;

  List<HrPayrollRunRow> get visibleItems {
    if (status == HrPayrollRunsStatus.forbidden || !canReadSummary) {
      return const <HrPayrollRunRow>[];
    }
    return items.where((r) => r.orgId == boundOrgId).toList(growable: false);
  }

  HrPayrollRunRow? get activeRow {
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
    boundPermissionsVersion = permissionsVersion;
    _wipeData();
    status = HrPayrollRunsStatus.idle;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied'}) {
    _seq++;
    _wipeData();
    status = HrPayrollRunsStatus.forbidden;
    errorMessage = kHrPayrollRunsRevokedMsg;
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
    canReadSummary = false;
    canReadSensitive = false;
    canCalculate = false;
    items = const <HrPayrollRunRow>[];
    selectedRowId = '';
    focusReturnRowId = '';
    showPeriodPanel = false;
    showBasisPanel = false;
    previewStatus = HrPayrollPreviewStatus.idle;
    previewRowId = '';
    pendingAttemptKey = '';
    previewReceiptRef = '';
    previewMessage = '';
  }

  void openPeriodPanel() {
    if (!canReadSummary || status == HrPayrollRunsStatus.forbidden) return;
    selectedRowId = '';
    showBasisPanel = false;
    showPeriodPanel = true;
  }

  void updatePeriod(String period) {
    if (status == HrPayrollRunsStatus.forbidden) return;
    selectedPeriod = period.trim();
  }

  void openRowDetail(HrPayrollRunRow row) {
    if (status == HrPayrollRunsStatus.forbidden || !canReadSummary) return;
    showPeriodPanel = false;
    showBasisPanel = false;
    selectedRowId = row.rowId;
    focusReturnRowId = row.rowId;
  }

  void openBasis() {
    final row = activeRow;
    if (row == null || !row.basisAllowed) return;
    showBasisPanel = true;
  }

  void closePanel() {
    if (showBasisPanel) {
      showBasisPanel = false;
      return;
    }
    selectedRowId = '';
    showPeriodPanel = false;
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

  Future<void> loadRuns(
    HrPayrollRunsDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    bool loadMore = false,
    required void Function() onChanged,
  }) async {
    if (orgId.isEmpty || source == null) {
      _seq++;
      _wipeData();
      boundOrgId = orgId;
      selectedPeriod = period;
      boundPermissionsVersion = permissionsVersion;
      status = HrPayrollRunsStatus.unconfigured;
      errorMessage = kHrPayrollRunsUnconfiguredMsg;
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
    selectedPeriod = effectivePeriod;

    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final seq = ++_seq;
    status = loadMore ? HrPayrollRunsStatus.loadingMore : HrPayrollRunsStatus.loading;
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    onChanged();

    try {
      final resp = await source.listRuns(
        orgId: orgId,
        period: effectivePeriod,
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
      canReadSummary = resp.canReadSummary;
      canReadSensitive = resp.canReadSensitive;
      canCalculate = resp.canCalculate;
      snapshotLabel = resp.snapshotLabel;
      responsible = resp.responsible;
      complete = resp.complete;
      hasLoaded = true;

      if (!resp.canReadSummary) {
        items = const <HrPayrollRunRow>[];
        selectedRowId = '';
        showPeriodPanel = false;
        showBasisPanel = false;
        nextCursor = null;
        status = HrPayrollRunsStatus.forbidden;
        errorMessage = kHrPayrollRunsForbiddenMsg;
        onChanged();
        return;
      }

      final filtered = resp.items.where((r) => r.orgId == orgId);
      items = List<HrPayrollRunRow>.unmodifiable(<HrPayrollRunRow>[
        if (loadMore) ...items,
        ...filtered,
      ]);
      nextCursor = resp.nextCursor;
      if (selectedRowId.isNotEmpty && activeRow == null) {
        selectedRowId = '';
        showBasisPanel = false;
      }
      status = visibleItems.isEmpty
          ? HrPayrollRunsStatus.empty
          : HrPayrollRunsStatus.ok;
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
        status = HrPayrollRunsStatus.error;
        errorMessage = 'Не удалось загрузить расчёты зарплаты.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> previewPayroll(
    HrPayrollRunsDataSource? source, {
    required String orgId,
    required HrPayrollRunRow row,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null) {
      status = HrPayrollRunsStatus.unconfigured;
      errorMessage = kHrPayrollRunsUnconfiguredMsg;
      onChanged();
      return;
    }
    if (!canPreviewPayroll || row.orgId != orgId) return;

    final seq = _seq;
    final attemptKey = 'pr_prev_${++_attemptCounter}_${row.rowId}';
    previewStatus = HrPayrollPreviewStatus.submitting;
    previewRowId = row.rowId;
    pendingAttemptKey = attemptKey;
    previewReceiptRef = '';
    previewMessage = '';
    onChanged();

    try {
      final result = await source.previewPayroll(
        orgId: orgId,
        period: row.postingPeriod,
        rowId: row.rowId,
        attemptKey: attemptKey,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      _applyPreviewResult(result);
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
        previewStatus = HrPayrollPreviewStatus.unknownOutcome;
        previewMessage = kHrPayrollRunsUnknownOutcomeMsg;
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      } else {
        previewStatus = HrPayrollPreviewStatus.error;
        previewMessage = 'Не удалось выполнить предварительный расчёт.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> rereadPreview(
    HrPayrollRunsDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null || pendingAttemptKey.isEmpty || orgId != boundOrgId) {
      return;
    }
    final seq = _seq;
    final attemptKey = pendingAttemptKey;
    previewStatus = HrPayrollPreviewStatus.reconciling;
    onChanged();

    try {
      final result = await source.rereadPreview(
        orgId: orgId,
        attemptKey: attemptKey,
        rowId: previewRowId,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (result == null) {
        previewStatus = HrPayrollPreviewStatus.unknownOutcome;
        previewMessage =
            'Квитанция предварительного расчёта ещё не найдена. Повторная отправка заблокирована.';
      } else {
        _applyPreviewResult(result);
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
        previewStatus = HrPayrollPreviewStatus.unknownOutcome;
        previewMessage = kHrPayrollRunsUnknownOutcomeMsg;
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  void _applyPreviewResult(HrPayrollPreviewResult result) {
    if (result.orgId != boundOrgId) return;
    if (result.permissionsVersion.isNotEmpty &&
        boundPermissionsVersion.isNotEmpty &&
        result.permissionsVersion != boundPermissionsVersion) {
      clearOnRevocation();
      boundPermissionsVersion = result.permissionsVersion;
      return;
    }
    previewReceiptRef = result.receiptRef;
    if (!result.basisAllowed) {
      previewStatus = HrPayrollPreviewStatus.basisDenied;
      previewMessage = kHrPayrollRunsBasisDeniedMsg;
      items = List<HrPayrollRunRow>.unmodifiable(
        items.map((r) {
          if (r.rowId != result.rowId) return r;
          return HrPayrollRunRow(
            rowId: r.rowId,
            orgId: r.orgId,
            postingPeriod: r.postingPeriod,
            sourcePeriod: r.sourcePeriod,
            runVersion: r.runVersion,
            employeeId: r.employeeId,
            employeeLabel: r.employeeLabel,
            contractId: r.contractId,
            contractLabel: r.contractLabel,
            previousAmountMinor: r.previousAmountMinor,
            newAmountMinor: r.newAmountMinor,
            deltaAmountMinor: r.deltaAmountMinor,
            previousDaysMilli: r.previousDaysMilli,
            newDaysMilli: r.newDaysMilli,
            basisOrderId: null,
            basisAllowed: false,
            sensitiveAllowed: r.sensitiveAllowed,
            awaitingDecision: r.awaitingDecision,
            autoWithholdCount: result.autoWithholdCount,
            repeatAccrualCount: result.repeatAccrualCount,
            signatureCount: result.signatureCount,
            currency: r.currency,
            responsible: result.responsible.isNotEmpty
                ? result.responsible
                : r.responsible,
          );
        }),
      );
      return;
    }

    final updated = result.updatedRow;
    items = List<HrPayrollRunRow>.unmodifiable(
      items.map((r) {
        if (r.rowId != result.rowId) return r;
        if (updated != null && updated.orgId == boundOrgId) return updated;
        return HrPayrollRunRow(
          rowId: r.rowId,
          orgId: r.orgId,
          postingPeriod: r.postingPeriod,
          sourcePeriod: r.sourcePeriod,
          runVersion: result.runVersion.isNotEmpty ? result.runVersion : r.runVersion,
          employeeId: r.employeeId,
          employeeLabel: r.employeeLabel,
          contractId: r.contractId,
          contractLabel: r.contractLabel,
          previousAmountMinor: result.previousAmountMinor.isNotEmpty
              ? result.previousAmountMinor
              : r.previousAmountMinor,
          newAmountMinor: result.newAmountMinor.isNotEmpty
              ? result.newAmountMinor
              : r.newAmountMinor,
          deltaAmountMinor: result.deltaAmountMinor.isNotEmpty
              ? result.deltaAmountMinor
              : r.deltaAmountMinor,
          previousDaysMilli: result.previousDaysMilli.isNotEmpty
              ? result.previousDaysMilli
              : r.previousDaysMilli,
          newDaysMilli: result.newDaysMilli.isNotEmpty
              ? result.newDaysMilli
              : r.newDaysMilli,
          basisOrderId: result.basisOrderId ?? r.basisOrderId,
          basisAllowed: result.basisAllowed,
          sensitiveAllowed: r.sensitiveAllowed,
          awaitingDecision: result.awaitingDecision,
          autoWithholdCount: result.autoWithholdCount,
          repeatAccrualCount: result.repeatAccrualCount,
          signatureCount: result.signatureCount,
          currency: r.currency,
          responsible: result.responsible.isNotEmpty
              ? result.responsible
              : r.responsible,
        );
      }),
    );

    previewStatus = HrPayrollPreviewStatus.ready;
    previewMessage =
        'Предварительный расчёт подтверждён (${result.deltaAmountMinor.isNotEmpty ? formatKopeksRu(result.deltaAmountMinor) : 'без изменений'}). '
        'Удержаний: ${result.autoWithholdCount}, повторных начислений: ${result.repeatAccrualCount}, подписей: ${result.signatureCount}.';
  }
}
