/// State and contracts for `cfo` budget what-if scenarios (`L29a` / `Z195`).
///
/// Covers `aifina.cfo.what_if` + `make_scenario`.
/// - Requires an injected [CfoWhatIfDataSource]; otherwise stays fail-closed
///   without `standalone_owner`, `lastDraft`, or synthetic data substitution.
/// - Modeling is strictly isolated from the real ledger/budget/reserves:
///   publishing January `v2` never silently mutates the scenario base `v1`,
///   and `ledgerWriteCount` / `reserveWriteCount` remain `'0'`.
/// - All money values are decimal minor-unit strings (zero `double`).
library;

import '../transport/aifina_transport.dart';

const String kCfoWhatIfScreenId = 'aifina.cfo.what_if';
const String kCfoMakeScenarioActionId = 'make_scenario';

const String kCfoWhatIfUnconfiguredMsg =
    'Источник сценарного моделирования не подключён (граница поставки: HTTP/FRB маршрут cfo/what_if / make_scenario отсутствует в sectionEndpoints persona.rs; /api/v1/bank/scenarios/* относится к банковским проводкам, а не к БДДС what-if; локальный мост не содержит роли cfo). Действие «Рассчитать вариант» закрыто без подстановки владельца.';
const String kCfoWhatIfForbiddenMsg =
    'Доступ к сценариям закрыт или отозван (требуется report.mgmt.read, допуск к базе и право моделирования).';
const String kCfoWhatIfBaseLostMsg =
    'Базовая версия плана потеряна или заменена. Сравнение закрыто — явно выберите базовый план заново.';
const String kCfoWhatIfBasisDeniedMsg =
    'Доступ к основанию базового плана запрещён. Поля закрытого документа скрыты.';
const String kCfoWhatIfRevokedMsg =
    'Права доступа изменились. Прежнее сравнение вариантов закрыто.';
const String kCfoWhatIfEmptySelectLabel = 'Выбрать базовый план';
const String kCfoWhatIfIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Вывод о разнице запрещён.';
const String kCfoWhatIfUnknownOutcomeMsg =
    'Ответ расчёта варианта потерян. Повторная отправка заблокирована до повторного чтения по ключу попытки.';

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

enum CfoWhatIfStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

enum CfoWhatIfCalcStatus {
  idle,
  submitting,
  unknownOutcome,
  reconciling,
  ready,
  baseLost,
  basisDenied,
  forbidden,
  error,
}

final class CfoWhatIfBasePlan {
  const CfoWhatIfBasePlan({
    required this.planId,
    required this.orgId,
    required this.versionLabel,
    required this.period,
    required this.baseExpenseMinor,
    this.basisAllowed = true,
    this.responsible = '',
  });

  final String planId;
  final String orgId;
  final String versionLabel;
  final String period;
  final String baseExpenseMinor;
  final bool basisAllowed;
  final String responsible;
}

final class CfoWhatIfScenarioResult {
  const CfoWhatIfScenarioResult({
    required this.orgId,
    required this.scenarioId,
    required this.basePlanId,
    required this.baseVersionLabel,
    required this.baseExpenseMinor,
    required this.deltaExpenseMinor,
    required this.variantExpenseMinor,
    required this.attemptKey,
    this.baseStillAvailable = true,
    this.basisAllowed = true,
    this.ledgerWriteCount = '0',
    this.reserveWriteCount = '0',
    this.permissionsVersion = '',
    this.note = '',
  });

  final String orgId;
  final String scenarioId;
  final String basePlanId;
  final String baseVersionLabel;
  final String baseExpenseMinor;
  final String deltaExpenseMinor;
  final String variantExpenseMinor;
  final String attemptKey;
  final bool baseStillAvailable;
  final bool basisAllowed;
  final String ledgerWriteCount;
  final String reserveWriteCount;
  final String permissionsVersion;
  final String note;
}

final class CfoWhatIfListResponse {
  const CfoWhatIfListResponse({
    required this.orgId,
    required this.canReadMgmt,
    required this.canModel,
    required this.complete,
    required this.plans,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final bool canReadMgmt;
  final bool canModel;
  final bool complete;
  final List<CfoWhatIfBasePlan> plans;
  final String permissionsVersion;
  final String? nextCursor;
}

abstract interface class CfoWhatIfDataSource {
  Future<CfoWhatIfListResponse> listBasePlans({
    required String orgId,
    String? cursor,
    int limit = 25,
  });

  Future<CfoWhatIfScenarioResult> calculateVariant({
    required String orgId,
    required String basePlanId,
    required String baseVersionLabel,
    required String deltaExpenseMinor,
    required String attemptKey,
  });

  Future<CfoWhatIfScenarioResult?> rereadVariant({
    required String orgId,
    required String attemptKey,
    String basePlanId = '',
  });
}

final class CfoWhatIfController {
  CfoWhatIfStatus status = CfoWhatIfStatus.idle;
  CfoWhatIfCalcStatus calcStatus = CfoWhatIfCalcStatus.idle;
  String boundOrgId = '';
  String boundPermissionsVersion = '';
  String errorMessage = '';
  String safeCode = '';
  String supportRef = '';
  String? nextCursor;
  bool complete = true;
  bool hasLoaded = false;
  bool canReadMgmt = false;
  bool canModel = false;

  List<CfoWhatIfBasePlan> plans = const <CfoWhatIfBasePlan>[];
  String selectedPlanId = '';
  String deltaExpenseMinor = '2000000';
  String pendingAttemptKey = '';
  String calcMessage = '';
  CfoWhatIfScenarioResult? activeScenario;
  bool showBaseSelector = false;

  int _seq = 0;
  int _attemptCounter = 0;

  bool get hasDetailOpen => activeScenario != null || showBaseSelector;
  bool get isIncompleteSnapshot => hasLoaded && !complete;
  bool get canCalculate =>
      status != CfoWhatIfStatus.unconfigured &&
      status != CfoWhatIfStatus.forbidden &&
      canReadMgmt &&
      canModel &&
      selectedPlan != null &&
      selectedPlan!.basisAllowed &&
      _kIntStrRe.hasMatch(deltaExpenseMinor.trim()) &&
      calcStatus != CfoWhatIfCalcStatus.submitting &&
      calcStatus != CfoWhatIfCalcStatus.unknownOutcome &&
      calcStatus != CfoWhatIfCalcStatus.reconciling;

  CfoWhatIfBasePlan? get selectedPlan {
    if (selectedPlanId.isEmpty) return null;
    for (final p in plans) {
      if (p.planId == selectedPlanId && p.orgId == boundOrgId) return p;
    }
    return null;
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
  }) {
    _seq++;
    boundOrgId = orgId;
    boundPermissionsVersion = permissionsVersion;
    _wipeData();
    status = CfoWhatIfStatus.idle;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied'}) {
    _seq++;
    _wipeData();
    status = CfoWhatIfStatus.forbidden;
    errorMessage = kCfoWhatIfRevokedMsg;
    safeCode = code;
  }

  void _wipeData() {
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    nextCursor = null;
    complete = true;
    hasLoaded = false;
    canReadMgmt = false;
    canModel = false;
    plans = const <CfoWhatIfBasePlan>[];
    selectedPlanId = '';
    pendingAttemptKey = '';
    calcStatus = CfoWhatIfCalcStatus.idle;
    calcMessage = '';
    activeScenario = null;
    showBaseSelector = false;
  }

  void openBaseSelector() {
    if (!canReadMgmt || status == CfoWhatIfStatus.forbidden) return;
    showBaseSelector = true;
  }

  void selectBasePlan(String planId) {
    if (status == CfoWhatIfStatus.forbidden) return;
    selectedPlanId = planId.trim();
    activeScenario = null;
    calcStatus = CfoWhatIfCalcStatus.idle;
    calcMessage = '';
    showBaseSelector = false;
  }

  void updateDelta(String raw) {
    if (status == CfoWhatIfStatus.forbidden) return;
    deltaExpenseMinor = raw.trim();
  }

  void closePanel() {
    activeScenario = null;
    showBaseSelector = false;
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

  Future<void> loadPlans(
    CfoWhatIfDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    bool loadMore = false,
    required void Function() onChanged,
  }) async {
    if (orgId.isEmpty || source == null) {
      _seq++;
      _wipeData();
      boundOrgId = orgId;
      boundPermissionsVersion = permissionsVersion;
      status = CfoWhatIfStatus.unconfigured;
      errorMessage = kCfoWhatIfUnconfiguredMsg;
      onChanged();
      return;
    }

    if (boundOrgId != orgId ||
        (boundPermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            boundPermissionsVersion != permissionsVersion)) {
      clearOnContextChange(orgId: orgId, permissionsVersion: permissionsVersion);
    }

    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final seq = ++_seq;
    status = loadMore ? CfoWhatIfStatus.loadingMore : CfoWhatIfStatus.loading;
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    onChanged();

    try {
      final resp = await source.listBasePlans(orgId: orgId, cursor: cursor);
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
      canReadMgmt = resp.canReadMgmt;
      canModel = resp.canModel;
      complete = resp.complete;
      hasLoaded = true;

      if (!resp.canReadMgmt) {
        _wipeData();
        status = CfoWhatIfStatus.forbidden;
        errorMessage = kCfoWhatIfForbiddenMsg;
        onChanged();
        return;
      }

      final filtered = resp.plans.where((p) => p.orgId == orgId);
      plans = List<CfoWhatIfBasePlan>.unmodifiable(<CfoWhatIfBasePlan>[
        if (loadMore) ...plans,
        ...filtered,
      ]);
      nextCursor = resp.nextCursor;
      if (selectedPlanId.isEmpty && plans.isNotEmpty) {
        selectedPlanId = plans.first.planId;
      } else if (selectedPlanId.isNotEmpty && selectedPlan == null) {
        selectedPlanId = '';
        activeScenario = null;
        calcStatus = CfoWhatIfCalcStatus.baseLost;
        calcMessage = kCfoWhatIfBaseLostMsg;
      }
      status = plans.isEmpty ? CfoWhatIfStatus.empty : CfoWhatIfStatus.ok;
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
        status = CfoWhatIfStatus.error;
        errorMessage = 'Не удалось загрузить базовые планы.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> calculateVariant(
    CfoWhatIfDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null) {
      status = CfoWhatIfStatus.unconfigured;
      errorMessage = kCfoWhatIfUnconfiguredMsg;
      onChanged();
      return;
    }
    final base = selectedPlan;
    if (!canCalculate || base == null) return;

    final seq = _seq;
    final attemptKey = 'whatif_${++_attemptCounter}_${base.planId}';
    calcStatus = CfoWhatIfCalcStatus.submitting;
    pendingAttemptKey = attemptKey;
    calcMessage = '';
    onChanged();

    try {
      final res = await source.calculateVariant(
        orgId: orgId,
        basePlanId: base.planId,
        baseVersionLabel: base.versionLabel,
        deltaExpenseMinor: deltaExpenseMinor.trim(),
        attemptKey: attemptKey,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      _applyScenarioResult(res);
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
        calcStatus = CfoWhatIfCalcStatus.unknownOutcome;
        calcMessage = kCfoWhatIfUnknownOutcomeMsg;
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      } else {
        calcStatus = CfoWhatIfCalcStatus.error;
        calcMessage = 'Не удалось рассчитать вариант.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> rereadVariant(
    CfoWhatIfDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null || pendingAttemptKey.isEmpty || orgId != boundOrgId) return;
    final seq = _seq;
    final attemptKey = pendingAttemptKey;
    calcStatus = CfoWhatIfCalcStatus.reconciling;
    onChanged();

    try {
      final res = await source.rereadVariant(
        orgId: orgId,
        attemptKey: attemptKey,
        basePlanId: selectedPlanId,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (res == null) {
        calcStatus = CfoWhatIfCalcStatus.unknownOutcome;
        calcMessage = 'Вариант по ключу попытки ещё не найден.';
      } else {
        _applyScenarioResult(res);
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
        calcStatus = CfoWhatIfCalcStatus.unknownOutcome;
        calcMessage = kCfoWhatIfUnknownOutcomeMsg;
      }
    }
    onChanged();
  }

  void _applyScenarioResult(CfoWhatIfScenarioResult res) {
    if (res.orgId != boundOrgId) return;
    if (!res.baseStillAvailable) {
      activeScenario = null;
      selectedPlanId = '';
      calcStatus = CfoWhatIfCalcStatus.baseLost;
      calcMessage = kCfoWhatIfBaseLostMsg;
      return;
    }
    if (!res.basisAllowed) {
      activeScenario = null;
      calcStatus = CfoWhatIfCalcStatus.basisDenied;
      calcMessage = kCfoWhatIfBasisDeniedMsg;
      return;
    }
    activeScenario = res;
    calcStatus = CfoWhatIfCalcStatus.ready;
    calcMessage =
        'Вариант ${res.variantExpenseMinor} коп. к базе ${res.baseVersionLabel} (${res.baseExpenseMinor} коп.), '
        'разница: +${res.deltaExpenseMinor} коп. '
        'Записей в журнал: ${res.ledgerWriteCount}, в резервы: ${res.reserveWriteCount}.';
  }
}
