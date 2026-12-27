/// Stateful controller for «Бюджет денег → Разобрать отклонение» and
/// «История версий» (B47a).
///
/// Resides on `_Shell` outside the destructible widget subtree so `activeAttemptKey`,
/// `pendingOutcome`, publish draft fields, `selectedLimitId`, `selectedPeriod`,
/// `selectedRevisionNo`, and narrow/wide navigation state survive resize (`1366 <-> narrow`),
/// panel close/reopen, and route switches.
library;

import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'budget_plan_fact_models.dart';

export 'budget_plan_fact_models.dart';

enum BudgetPlanFactPhase {
  idle,
  loading,
  empty,
  ready,
  publishing,
  unknownOutcome,
  conflict,
  denied,
  incompatible,
  unavailable,
  vanished,
  error,
}

final class BudgetPlanFactController extends ChangeNotifier {
  BudgetPlanFactController({DateTime Function()? clock})
      : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;

  String orgId = '';
  String activeRole = '';
  int policyEpoch = 0;
  String clientVersion = '1.0';
  bool canRead = true;
  bool canPublish = false;
  bool allowBudgetPublish = true;
  List<String> allowedPeriods = const <String>[];

  BudgetCompatibilityDecision compatibility =
      evaluateBudgetClientCompatibility('1.0');
  BudgetPlanFactPhase phase = BudgetPlanFactPhase.idle;
  BudgetPlanFactTab activeTab = BudgetPlanFactTab.planFact;
  bool narrowShowingDetail = false;
  bool busy = false;

  List<BudgetLimitSummary> limits = const <BudgetLimitSummary>[];
  List<String> publishedPeriods = const <String>[];
  String selectedLimitId = '';
  String selectedPeriod = '';
  int? selectedRevisionNo;
  BudgetPlanFactSnapshot? snapshot;
  BudgetHistorySnapshot? history;
  BudgetLimitPreview? preview;

  String activeAttemptKey = '';
  BudgetPendingOutcome? pendingOutcome;
  int? lastConfirmedRevisionNo;
  String lastConfirmedPeriod = '';
  double? lastRecoverySeconds;
  String returnRowId = '';

  String draftTargetPeriod = '';
  String draftPlanMinorText = '';
  String draftBasisRef = '';
  BudgetLimitPolicy draftPolicy = BudgetLimitPolicy.signal;
  BudgetLimitPolicy? draftExecutionPolicy;
  String draftExecutionMinorText = '';
  String previewAmountMinorText = '';

  String errorCode = '';
  String errorMessage = '';
  String supportRef = '';
  String lastNotice = '';
  bool offerRepublishForPeriod = false;
  bool publishFormOpen = false;

  int _seq = 0;
  int _contextEpoch = 0;

  bool get hasUnknownOutcome => pendingOutcome != null;

  bool get canShowPublishForm =>
      allowBudgetPublish &&
      canPublish &&
      compatibility.writeAllowed &&
      phase != BudgetPlanFactPhase.denied &&
      phase != BudgetPlanFactPhase.incompatible &&
      !hasUnknownOutcome;

  bool get canReadCurrent =>
      canRead &&
      compatibility.readAllowed &&
      phase != BudgetPlanFactPhase.incompatible;

  void _clearReportData() {
    limits = const <BudgetLimitSummary>[];
    publishedPeriods = const <String>[];
    selectedLimitId = '';
    selectedRevisionNo = null;
    snapshot = null;
    history = null;
    preview = null;
    returnRowId = '';
    lastNotice = '';
    offerRepublishForPeriod = false;
    publishFormOpen = false;
  }

  void _clearDrafts() {
    draftTargetPeriod = '';
    draftPlanMinorText = '';
    draftBasisRef = '';
    draftExecutionMinorText = '';
    draftExecutionPolicy = null;
    previewAmountMinorText = '';
  }

  void _applyCompatibility() {
    compatibility = evaluateBudgetClientCompatibility(clientVersion);
  }

  /// Synchronize tenant/role/policy/version context. Clears report on scope changes (Z155).
  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required String clientVersion,
    required bool canRead,
    required bool canPublish,
    required bool allowBudgetPublish,
    required List<String> allowedPeriods,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final epochChanged = this.policyEpoch > 0 && policyEpoch > 0 && this.policyEpoch != policyEpoch;
    final versionChanged = this.clientVersion != clientVersion;

    this.orgId = orgId;
    activeRole = role;
    this.policyEpoch = policyEpoch;
    this.clientVersion = clientVersion;
    this.canRead = canRead;
    this.canPublish = canPublish;
    this.allowBudgetPublish = allowBudgetPublish;
    this.allowedPeriods = List<String>.unmodifiable(allowedPeriods);
    _applyCompatibility();

    if (orgChanged || roleChanged || epochChanged || !canRead) {
      _contextEpoch++;
      _seq++;
      _clearReportData();
      _clearDrafts();
      if (orgChanged) {
        pendingOutcome = null;
        activeAttemptKey = '';
        lastConfirmedRevisionNo = null;
        lastConfirmedPeriod = '';
      }
      errorCode = '';
      errorMessage = '';
      supportRef = '';
      selectedPeriod = this.allowedPeriods.isNotEmpty ? this.allowedPeriods.first : '';
      narrowShowingDetail = false;
      if (!canRead) {
        phase = BudgetPlanFactPhase.denied;
        errorMessage = 'Нет права на просмотр бюджета в текущей области.';
      } else {
        phase = BudgetPlanFactPhase.idle;
      }
    } else if (versionChanged) {
      _contextEpoch++;
      _seq++;
      if (!compatibility.readAllowed) {
        _clearReportData();
        phase = BudgetPlanFactPhase.incompatible;
        errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      } else if (phase == BudgetPlanFactPhase.incompatible) {
        errorMessage = '';
        phase = BudgetPlanFactPhase.idle;
      }
    } else if (selectedPeriod.isEmpty && this.allowedPeriods.isNotEmpty) {
      selectedPeriod = this.allowedPeriods.first;
    }

    if (!compatibility.readAllowed) {
      _clearReportData();
      phase = BudgetPlanFactPhase.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
    }
  }

  bool _isCurrent(int reqSeq, int reqEpoch, String reqOrg) =>
      reqSeq == _seq && reqEpoch == _contextEpoch && reqOrg == orgId;

  Future<void> loadWorkspace(
    BudgetPlanFactDataSource? source, {
    String? preferredLimitId,
    String? preferredPeriod,
    int? preferredRevisionNo,
  }) async {
    _applyCompatibility();
    if (!compatibility.readAllowed) {
      _clearReportData();
      phase = BudgetPlanFactPhase.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      notifyListeners();
      return;
    }
    if (!canRead) {
      _clearReportData();
      phase = BudgetPlanFactPhase.denied;
      errorMessage = 'Нет права на чтение бюджета.';
      notifyListeners();
      return;
    }
    if (source == null) {
      phase = BudgetPlanFactPhase.empty;
      notifyListeners();
      return;
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    phase = BudgetPlanFactPhase.loading;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    notifyListeners();

    try {
      final loadedLimits = await source.listLimits(orgId: reqOrg);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      limits = loadedLimits;
      if (loadedLimits.isEmpty) {
        snapshot = null;
        history = null;
        publishedPeriods = const <String>[];
        phase = BudgetPlanFactPhase.empty;
        busy = false;
        notifyListeners();
        return;
      }
      final nextLimit = (preferredLimitId != null &&
              loadedLimits.any((l) => l.limitId == preferredLimitId))
          ? preferredLimitId
          : (selectedLimitId.isNotEmpty &&
                  loadedLimits.any((l) => l.limitId == selectedLimitId))
              ? selectedLimitId
              : loadedLimits.first.limitId;
      selectedLimitId = nextLimit;

      final periods = await source.listPublishedPeriods(orgId: reqOrg, limitId: nextLimit);
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      publishedPeriods = allowedPeriods.isEmpty
          ? periods
          : periods.where((p) => allowedPeriods.contains(p)).toList(growable: false);

      final nextPeriod = _resolvePeriod(preferredPeriod);
      selectedPeriod = nextPeriod;

      if (nextPeriod.isEmpty) {
        snapshot = null;
        history = await source.loadHistory(orgId: reqOrg, limitId: nextLimit);
        if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
        phase = BudgetPlanFactPhase.empty;
        busy = false;
        notifyListeners();
        return;
      }

      await _loadPeriodAndHistory(
        source,
        reqSeq: reqSeq,
        reqEpoch: reqEpoch,
        reqOrg: reqOrg,
        limitId: nextLimit,
        periodMonth: nextPeriod,
        revisionNo: preferredRevisionNo,
      );
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      _handleError(e);
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  String _resolvePeriod(String? preferred) {
    if (preferred != null && preferred.isNotEmpty) {
      if (allowedPeriods.isEmpty || allowedPeriods.contains(preferred)) {
        return preferred;
      }
    }
    if (selectedPeriod.isNotEmpty &&
        (allowedPeriods.isEmpty || allowedPeriods.contains(selectedPeriod))) {
      return selectedPeriod;
    }
    if (allowedPeriods.isNotEmpty) return allowedPeriods.first;
    if (publishedPeriods.isNotEmpty) return publishedPeriods.first;
    return '';
  }

  Future<void> _loadPeriodAndHistory(
    BudgetPlanFactDataSource source, {
    required int reqSeq,
    required int reqEpoch,
    required String reqOrg,
    required String limitId,
    required String periodMonth,
    int? revisionNo,
  }) async {
    final snap = await source.loadPlanFact(
      orgId: reqOrg,
      limitId: limitId,
      periodMonth: periodMonth,
      revisionNo: revisionNo,
    );
    if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
    final hist = await source.loadHistory(
      orgId: reqOrg,
      limitId: limitId,
      periodMonth: periodMonth,
    );
    if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
    snapshot = snap;
    history = hist;
    selectedPeriod = snap.periodMonth;
    selectedRevisionNo = snap.selectedRevision?.revisionNo;
    if (snap.activeRevisionNo != null) {
      lastConfirmedRevisionNo = snap.activeRevisionNo;
    }
    lastConfirmedPeriod = snap.selectedRevision?.periodMonth ?? lastConfirmedPeriod;
    offerRepublishForPeriod = !snap.hasPublishedPlan;
    publishFormOpen = false;
    if (!hasUnknownOutcome) {
      phase = snap.hasPublishedPlan
          ? BudgetPlanFactPhase.ready
          : BudgetPlanFactPhase.empty;
    } else {
      phase = BudgetPlanFactPhase.unknownOutcome;
    }
    preview = null;
  }

  Future<void> selectLimit(
    BudgetPlanFactDataSource? source,
    String limitId, {
    bool openDetailPane = false,
  }) async {
    selectedLimitId = limitId;
    returnRowId = limitId;
    if (openDetailPane) narrowShowingDetail = true;
    await loadWorkspace(source, preferredLimitId: limitId, preferredPeriod: selectedPeriod);
  }

  Future<void> selectPeriod(
    BudgetPlanFactDataSource? source,
    String periodMonth, {
    int? revisionNo,
  }) async {
    if (allowedPeriods.isNotEmpty && !allowedPeriods.contains(periodMonth)) {
      errorMessage = 'Период $periodMonth недоступен в текущей области.';
      selectedPeriod = allowedPeriods.first;
      notifyListeners();
      return;
    }
    selectedPeriod = periodMonth;
    selectedRevisionNo = revisionNo;
    publishFormOpen = false;
    if (source == null || selectedLimitId.isEmpty) {
      notifyListeners();
      return;
    }
    if (!compatibility.readAllowed) {
      phase = BudgetPlanFactPhase.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      notifyListeners();
      return;
    }
    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      await _loadPeriodAndHistory(
        source,
        reqSeq: reqSeq,
        reqEpoch: reqEpoch,
        reqOrg: reqOrg,
        limitId: selectedLimitId,
        periodMonth: periodMonth,
        revisionNo: revisionNo,
      );
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return;
      _handleError(e);
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  Future<void> selectRevision(
    BudgetPlanFactDataSource? source,
    BudgetPlanRevision rev, {
    bool openDetailPane = false,
  }) async {
    returnRowId = rev.revisionId;
    if (openDetailPane) narrowShowingDetail = true;
    await selectPeriod(source, rev.periodMonth, revisionNo: rev.revisionNo);
  }

  void setTab(BudgetPlanFactTab tab) {
    activeTab = tab;
    notifyListeners();
  }

  void backToList() {
    narrowShowingDetail = false;
    notifyListeners();
  }

  void openPublishForm({String? targetPeriod}) {
    if (!canShowPublishForm) return;
    final nextPeriod = (targetPeriod ?? '').trim();
    draftTargetPeriod = nextPeriod.isNotEmpty
        ? nextPeriod
        : (draftTargetPeriod.trim().isNotEmpty ? draftTargetPeriod.trim() : selectedPeriod);
    publishFormOpen = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
  }

  void closePublishForm() {
    publishFormOpen = false;
    notifyListeners();
  }

  void setDraftFields({
    String? targetPeriod,
    String? planMinorText,
    String? basisRef,
    BudgetLimitPolicy? policy,
    BudgetLimitPolicy? executionPolicy,
    String? executionMinorText,
    String? previewAmountText,
  }) {
    if (targetPeriod != null) draftTargetPeriod = targetPeriod;
    if (planMinorText != null) draftPlanMinorText = planMinorText;
    if (basisRef != null) draftBasisRef = basisRef;
    if (policy != null) draftPolicy = policy;
    if (executionPolicy != null) draftExecutionPolicy = executionPolicy;
    if (executionMinorText != null) draftExecutionMinorText = executionMinorText;
    if (previewAmountText != null) previewAmountMinorText = previewAmountText;
  }

  /// Evaluate Z130 request overrun preview strictly via integer minor units (no transfer/debit).
  BudgetLimitPreview? runLimitPreview({
    required MoneyDto limit,
    required MoneyDto reservedBefore,
    required MoneyDto requestAmount,
    required BudgetLimitPolicy policy,
  }) {
    preview = BudgetLimitPreview.evaluate(
      limit: limit,
      reservedBefore: reservedBefore,
      requestAmount: requestAmount,
      policy: policy,
    );
    notifyListeners();
    return preview;
  }

  /// Publish a new immutable budget revision (`treasury.bdds_limit.publish`).
  Future<bool> publishRevision(
    BudgetPlanFactDataSource? source, {
    required String revisionId,
    required String operationId,
    required String periodMonth,
    required String periodStartDay,
    required String periodEndDay,
    required String attemptKey,
  }) async {
    _applyCompatibility();
    if (!compatibility.writeAllowed) {
      phase = compatibility.readAllowed
          ? BudgetPlanFactPhase.ready
          : BudgetPlanFactPhase.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Запись недоступна для этой версии клиента.';
      notifyListeners();
      return false;
    }
    if (!allowBudgetPublish || !canPublish) {
      errorMessage = 'Публикация запрещена действующими правами или режимом возврата.';
      notifyListeners();
      return false;
    }
    if (hasUnknownOutcome) {
      errorMessage = 'Сначала проверьте результат предыдущей попытки по ключу.';
      notifyListeners();
      return false;
    }
    if (source == null || selectedLimitId.isEmpty) return false;

    if (!RegExp(r'^\d{4}-(0[1-9]|1[0-2])$').hasMatch(periodMonth)) {
      errorMessage = 'Укажите целевой период в формате YYYY-MM (например, 2027-01).';
      notifyListeners();
      return false;
    }
    if (allowedPeriods.isNotEmpty && !allowedPeriods.contains(periodMonth)) {
      errorMessage = 'Период $periodMonth недоступен в текущей области.';
      notifyListeners();
      return false;
    }

    final planMinor = BigInt.tryParse(draftPlanMinorText.trim());
    if (planMinor == null || planMinor < BigInt.zero) {
      errorMessage = 'Укажите сумму плана целым числом в минимальных единицах.';
      notifyListeners();
      return false;
    }
    final basis = draftBasisRef.trim();
    if (basis.isEmpty) {
      errorMessage = 'Укажите основание публикации.';
      notifyListeners();
      return false;
    }
    final key = attemptKey.trim();
    if (key.length < 8 || key.length > 128) {
      errorMessage = 'Ключ попытки должен быть от 8 до 128 символов.';
      notifyListeners();
      return false;
    }

    final limitSummary = limits.firstWhere(
      (l) => l.limitId == selectedLimitId,
      orElse: () => BudgetLimitSummary(
        limitId: selectedLimitId,
        articleTitle: '',
        directionId: '',
        articleId: '',
        currency: snapshot?.currency ?? 'RUB',
      ),
    );
    MoneyDto? execMoney;
    final trimmedExec = draftExecutionMinorText.trim();
    if (trimmedExec.isNotEmpty) {
      final em = BigInt.tryParse(trimmedExec);
      if (em == null || em < BigInt.zero) {
        errorMessage = 'Лимит исполнения должен быть целым неотрицательным числом.';
        notifyListeners();
        return false;
      }
      if (draftExecutionPolicy == null) {
        errorMessage = 'Выберите политику исполнения для указанного лимита исполнения.';
        notifyListeners();
        return false;
      }
      execMoney = MoneyDto.fromJson(<String, Object?>{
        'minor': em.toString(),
        'currency': limitSummary.currency,
      });
    }

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    activeAttemptKey = key;
    busy = true;
    phase = BudgetPlanFactPhase.publishing;
    errorCode = '';
    errorMessage = '';
    lastNotice = '';
    notifyListeners();

    try {
      final created = await source.publishRevision(
        orgId: reqOrg,
        request: BudgetPublishRequest(
          limitId: selectedLimitId,
          revisionId: revisionId,
          operationId: operationId,
          directionId: limitSummary.directionId,
          articleId: limitSummary.articleId,
          periodMonth: periodMonth,
          periodStartDay: periodStartDay,
          periodEndDay: periodEndDay,
          limit: MoneyDto.fromJson(<String, Object?>{
            'minor': planMinor.toString(),
            'currency': limitSummary.currency,
          }),
          policy: draftPolicy,
          executionLimit: execMoney,
          executionPolicy: execMoney != null ? draftExecutionPolicy : null,
          basisRef: basis,
          expectedRevisionNo: history?.activeRevisionNo ?? snapshot?.activeRevisionNo,
          attemptKey: key,
          policyEpoch: policyEpoch > 0 ? policyEpoch : null,
        ),
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      pendingOutcome = null;
      lastConfirmedRevisionNo = created.revisionNo;
      lastConfirmedPeriod = created.periodMonth;
      offerRepublishForPeriod = false;
      publishFormOpen = false;
      if (!publishedPeriods.contains(created.periodMonth)) {
        publishedPeriods = <String>[...publishedPeriods, created.periodMonth]..sort();
      }
      lastNotice = 'Опубликована редакция v${created.revisionNo} (${created.periodMonth}).';
      _clearDrafts();
      await _loadPeriodAndHistory(
        source,
        reqSeq: reqSeq,
        reqEpoch: reqEpoch,
        reqOrg: reqOrg,
        limitId: selectedLimitId,
        periodMonth: created.periodMonth,
        revisionNo: created.revisionNo,
      );
      return true;
    } on IOException catch (_) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      _markUnknownOutcome(key, periodMonth);
      return false;
    } on BudgetPlanFactProblem catch (p) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      if (p.status == 409) {
        phase = BudgetPlanFactPhase.conflict;
        errorCode = p.code;
        errorMessage = 'Конфликт версий: план изменён на другом устройстве. Перечитайте историю.';
        supportRef = p.supportRef;
      } else if (p.status == 426) {
        phase = BudgetPlanFactPhase.incompatible;
        errorCode = p.code;
        errorMessage = p.message;
        supportRef = p.supportRef;
      } else if (p.status == 403) {
        _handleError(p);
      } else if (p.status == 503 || p.status == 504 || p.status == 0) {
        _markUnknownOutcome(key, periodMonth, supportRefValue: p.supportRef);
      } else {
        _handleError(p);
      }
      return false;
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return false;
      _handleError(e);
      return false;
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  void _markUnknownOutcome(String key, String periodMonth, {String supportRefValue = ''}) {
    pendingOutcome = BudgetPendingOutcome(
      attemptKey: key,
      limitId: selectedLimitId,
      periodMonth: periodMonth,
      orgId: orgId,
      policyEpoch: policyEpoch,
      startedAtMs: _clock().millisecondsSinceEpoch,
      message: 'Ответ публикации потерян. Проверьте результат по ключу попытки без повторной отправки.',
    );
    supportRef = supportRefValue;
    phase = BudgetPlanFactPhase.unknownOutcome;
    errorMessage = pendingOutcome!.message;
  }

  /// Idempotent read-only lookup after lost response (Z133/Z155).
  Future<BudgetPlanRevision?> recoverByAttemptKey(
    BudgetPlanFactDataSource? source, {
    String? attemptKey,
  }) async {
    final key = (attemptKey ?? activeAttemptKey).trim();
    if (key.isEmpty || source == null) return null;
    _applyCompatibility();
    if (!compatibility.readAllowed) {
      _clearReportData();
      phase = BudgetPlanFactPhase.incompatible;
      errorMessage = compatibility.actionPrompt ?? 'Версия клиента не поддерживается.';
      notifyListeners();
      return null;
    }
    if (!canRead) {
      _clearReportData();
      phase = BudgetPlanFactPhase.denied;
      errorMessage = 'Нет права на проверку результата по ключу.';
      notifyListeners();
      return null;
    }
    final targetLimit = pendingOutcome?.limitId.isNotEmpty == true
        ? pendingOutcome!.limitId
        : selectedLimitId;
    if (targetLimit.isEmpty) return null;

    final reqSeq = ++_seq;
    final reqEpoch = _contextEpoch;
    final reqOrg = orgId;
    final startMs = pendingOutcome?.attemptKey == key
        ? pendingOutcome!.startedAtMs
        : _clock().millisecondsSinceEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final found = await source.lookupByAttemptKey(
        orgId: reqOrg,
        limitId: targetLimit,
        attemptKey: key,
      );
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      if (found == null) {
        phase = BudgetPlanFactPhase.vanished;
        errorMessage = 'Публикация по ключу $key не найдена в текущей организации.';
        return null;
      }
      final elapsedMs = _clock().millisecondsSinceEpoch - startMs;
      lastRecoverySeconds = (elapsedMs < 0 ? 0 : elapsedMs) / 1000.0;
      pendingOutcome = null;
      activeAttemptKey = key;
      lastConfirmedRevisionNo = found.revisionNo;
      lastConfirmedPeriod = found.periodMonth;
      selectedLimitId = targetLimit;
      offerRepublishForPeriod = false;
      if (!publishedPeriods.contains(found.periodMonth)) {
        publishedPeriods = <String>[...publishedPeriods, found.periodMonth]..sort();
      }
      lastNotice = 'Найдена подтверждённая редакция v${found.revisionNo} (${found.periodMonth}).';
      await _loadPeriodAndHistory(
        source,
        reqSeq: reqSeq,
        reqEpoch: reqEpoch,
        reqOrg: reqOrg,
        limitId: targetLimit,
        periodMonth: found.periodMonth,
        revisionNo: found.revisionNo,
      );
      return found;
    } catch (e) {
      if (!_isCurrent(reqSeq, reqEpoch, reqOrg)) return null;
      _handleError(e);
      return null;
    } finally {
      if (_isCurrent(reqSeq, reqEpoch, reqOrg)) {
        busy = false;
        notifyListeners();
      }
    }
  }

  void _handleError(Object error) {
    if (error is BudgetPlanFactProblem) {
      errorCode = error.code;
      supportRef = error.supportRef;
      if (error.status == 403 || error.status == 401) {
        _clearReportData();
        _clearDrafts();
        selectedPeriod = allowedPeriods.isNotEmpty ? allowedPeriods.first : '';
        phase = BudgetPlanFactPhase.denied;
        errorMessage = 'Доступ к бюджету запрещён (403). Отчёт очищен.';
      } else if (error.status == 426) {
        _clearReportData();
        phase = BudgetPlanFactPhase.incompatible;
        errorMessage = error.message;
      } else if (error.status == 503) {
        phase = BudgetPlanFactPhase.unavailable;
        errorMessage = 'Сервис бюджета временно недоступен (503). Повторите чтение вручную.';
      } else if (error.status == 404) {
        snapshot = null;
        phase = BudgetPlanFactPhase.vanished;
        errorMessage = 'Выбранная редакция недоступна или удалена.';
      } else if (error.status == 409) {
        phase = BudgetPlanFactPhase.conflict;
        errorMessage = error.message;
      } else {
        phase = BudgetPlanFactPhase.error;
        errorMessage = error.message;
      }
      return;
    }
    phase = BudgetPlanFactPhase.error;
    errorMessage = error.toString();
  }
}
