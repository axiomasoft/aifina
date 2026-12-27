/// Thin client state controller for treasury payment request approval,
/// escalation review, replacement comparison, and B38 action recovery (B48a).
///
/// Keeps drafts, `activeAttemptKey`, `pendingUnknownOutcome`, and selected row outside
/// destructible widgets so resize, panel close, and narrow/wide switches never drop state.
/// Zero `double`/`num` for money (`MoneyDto` decimal strings only).
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'payment_approval_models.dart';

export 'payment_approval_models.dart';

final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kCanonicalMinorRe = RegExp(r'^[1-9][0-9]{0,17}$');

String _safeProblemCode(Object error) {
  if (error is ProblemDetails && _kSafeCodeRe.hasMatch(error.code)) {
    return error.code;
  }
  return '';
}

bool _isAuthProblem(Object error) {
  if (error is! ProblemDetails) return false;
  return error.status == 401 ||
      error.status == 403 ||
      error.code.startsWith('aifina.auth.') ||
      error.code.startsWith('axioma.auth.');
}

bool _isNetworkFailure(Object error) {
  if (error is TimeoutException || error is IOException) return true;
  if (error is ProblemDetails) {
    if (_isAuthProblem(error)) return false;
    return error.retryable ||
        error.status == 0 ||
        error.status == 408 ||
        error.status == 429 ||
        error.status >= 500;
  }
  return false;
}

/// Persistent client state controller kept outside destructible Flutter widgets.
final class PaymentApprovalController extends ChangeNotifier {
  PaymentApprovalController({DateTime Function()? clock})
    : _clock = clock ?? DateTime.now;

  final DateTime Function() _clock;
  int _contextEpoch = 0;

  String orgId = '';
  String role = '';
  int policyEpoch = 0;
  int activeBudgetRevisionNo = 1;
  bool allowConfirm = true;

  bool busy = false;
  bool protectedViewLocked = false;
  bool pendingUnknownOutcome = false;
  bool missingSelectedRequest = false;
  String missingRequestId = '';
  String activeAttemptKey = '';
  String lastConfirmedVersion = '';
  String approverContact = '';
  String errorCode = '';
  String errorMessage = '';
  String notice = '';
  double? lastRecoverySeconds;

  ApprovalPanelStage stage = ApprovalPanelStage.queue;
  String selectedRequestId = '';
  String returnFocusRequestId = '';
  int selectedHistoryIndex = -1;

  List<PaymentRequestItemDto> requests = const <PaymentRequestItemDto>[];
  List<ApprovalHistoryEntryDto> history = const <ApprovalHistoryEntryDto>[];
  PaymentApproveResultDto? lastApproveResult;
  ActionResultRecoveryDto? lastRecovery;
  PaymentReplacementResultDto? lastReplacement;

  // Drafts preserved strictly across resize, panel close, and narrow/wide navigation.
  String draftRejectionReason = '';
  String draftReplacementAmountMinor = '';
  String draftReplacementPayeeId = '';
  String draftReplacementPayeeAccount = '';
  String draftReplacementReason = '';
  bool draftReplacementPayeeVerified = false;

  DateTime? _unknownStartedAt;
  int _attemptSeq = 0;

  PaymentRequestItemDto? get selectedRequest {
    if (selectedRequestId.isEmpty) return null;
    for (final r in requests) {
      if (r.requestId == selectedRequestId) return r;
    }
    return null;
  }

  /// Bind organization, role, and rollback toggle. Clears sensitive state on org/role switch
  /// while keeping recovery `activeAttemptKey` if an outcome is still unknown.
  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    bool allowConfirm = true,
    bool notify = true,
  }) {
    final contextChanged = this.orgId != orgId || this.role != role;
    this.allowConfirm = allowConfirm;
    if (contextChanged) {
      _contextEpoch++;
      this.orgId = orgId;
      this.role = role;
      this.policyEpoch = policyEpoch;
      requests = const <PaymentRequestItemDto>[];
      history = const <ApprovalHistoryEntryDto>[];
      selectedRequestId = '';
      missingSelectedRequest = false;
      missingRequestId = '';
      protectedViewLocked = false;
      lastApproveResult = null;
      lastRecovery = null;
      lastReplacement = null;
      errorCode = '';
      errorMessage = '';
      notice = '';
      if (!pendingUnknownOutcome) activeAttemptKey = '';
      stage = ApprovalPanelStage.queue;
      if (notify) notifyListeners();
    } else if (this.policyEpoch != policyEpoch) {
      this.policyEpoch = policyEpoch;
      if (notify) notifyListeners();
    }
  }

  void clearOnRevocation({bool preserveAttemptKey = true}) {
    _contextEpoch++;
    requests = const <PaymentRequestItemDto>[];
    history = const <ApprovalHistoryEntryDto>[];
    selectedRequestId = '';
    lastApproveResult = null;
    lastReplacement = null;
    protectedViewLocked = true;
    busy = false;
    if (!preserveAttemptKey && !pendingUnknownOutcome) {
      activeAttemptKey = '';
    }
    notifyListeners();
  }

  void updateDraftRejectionReason(String value) {
    draftRejectionReason = value;
  }

  void updateDraftReplacement({
    String? amountMinor,
    String? payeeId,
    String? payeeAccount,
    String? reason,
    bool? payeeVerified,
  }) {
    if (amountMinor != null) draftReplacementAmountMinor = amountMinor;
    if (payeeId != null) draftReplacementPayeeId = payeeId;
    if (payeeAccount != null) draftReplacementPayeeAccount = payeeAccount;
    if (reason != null) draftReplacementReason = reason;
    if (payeeVerified != null) draftReplacementPayeeVerified = payeeVerified;
    notifyListeners();
  }

  void selectRequest(String requestId, {bool openDetail = true}) {
    selectedRequestId = requestId;
    returnFocusRequestId = requestId;
    missingSelectedRequest = false;
    missingRequestId = '';
    final req = selectedRequest;
    if (req != null && draftReplacementAmountMinor.isEmpty) {
      draftReplacementAmountMinor = req.amount.minorString;
      draftReplacementPayeeId = req.payeeId;
      draftReplacementPayeeAccount = req.payeeAccount;
      draftReplacementPayeeVerified = req.payeeVerified;
    }
    if (openDetail) stage = ApprovalPanelStage.detail;
    notifyListeners();
  }

  void openHistory() {
    stage = ApprovalPanelStage.history;
    notifyListeners();
  }

  void openReplacementCompare({String? fromHistoryRequestId}) {
    if (fromHistoryRequestId != null && fromHistoryRequestId.isNotEmpty) {
      if (requests.any((r) => r.requestId == fromHistoryRequestId)) {
        selectedRequestId = fromHistoryRequestId;
        returnFocusRequestId = fromHistoryRequestId;
        missingSelectedRequest = false;
        missingRequestId = '';
      } else {
        missingSelectedRequest = true;
        missingRequestId = fromHistoryRequestId;
      }
    }
    final req = selectedRequest;
    if (req != null) {
      if (draftReplacementAmountMinor.isEmpty) {
        draftReplacementAmountMinor = req.amount.minorString;
      }
      if (draftReplacementPayeeId.isEmpty) {
        draftReplacementPayeeId = req.payeeId;
      }
      if (draftReplacementPayeeAccount.isEmpty) {
        draftReplacementPayeeAccount = req.payeeAccount;
      }
    }
    stage = ApprovalPanelStage.replacementCompare;
    notifyListeners();
  }

  void backToQueue() {
    stage = requests.isEmpty ? ApprovalPanelStage.history : ApprovalPanelStage.queue;
    notifyListeners();
  }

  void backToDetail() {
    if (selectedRequest != null) {
      stage = ApprovalPanelStage.detail;
    } else {
      backToQueue();
    }
    notifyListeners();
  }

  void setCustomAttemptKey(String key) {
    if (!pendingUnknownOutcome) {
      activeAttemptKey = key.trim();
      notifyListeners();
    }
  }

  String _nextAttemptKey(String action) =>
      'aifina_pay_${action}_${_contextEpoch}_${++_attemptSeq}';

  void _failLocal(String code, String message) {
    errorCode = code;
    errorMessage = message;
    notifyListeners();
  }

  Future<void> loadQueue(PaymentApprovalTransport transport) async {
    final epoch = _contextEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final snap = await transport.loadQueue(
        orgId: orgId,
        role: role,
        expectedPolicyEpoch: policyEpoch,
      );
      if (epoch != _contextEpoch) return;
      if (snap.orgId != orgId) {
        protectedViewLocked = true;
        busy = false;
        return _failLocal(
          'aifina.auth.org_mismatch',
          'Получены данные другой организации. Просмотр закрыт.',
        );
      }
      protectedViewLocked = false;
      policyEpoch = snap.policyEpoch;
      activeBudgetRevisionNo = snap.activeBudgetRevisionNo;
      approverContact = snap.approverContact;
      requests = List<PaymentRequestItemDto>.unmodifiable(snap.requests);
      history = List<ApprovalHistoryEntryDto>.unmodifiable(snap.history);
      if (selectedRequestId.isNotEmpty &&
          !requests.any((r) => r.requestId == selectedRequestId)) {
        missingSelectedRequest = true;
        missingRequestId = selectedRequestId;
        selectedRequestId = '';
      }
      if (requests.isEmpty && stage == ApprovalPanelStage.queue) {
        stage = ApprovalPanelStage.history;
        notice = 'Очередь пуста — открыта история решений.';
      }
      busy = false;
      notifyListeners();
    } catch (e) {
      if (epoch != _contextEpoch) return;
      _handleFailure(e, operation: 'загрузки очереди');
    }
  }

  Future<bool> approveSelected(
    PaymentApprovalTransport transport, {
    String? explicitAttemptKey,
    int? overrideBudgetRevisionNo,
  }) async {
    if (!allowConfirm) {
      _failLocal(
        'aifina.treasury.confirmation_disabled',
        'Подтверждение временно скрыто. История и контакт согласующего доступны.',
      );
      return false;
    }
    if (pendingUnknownOutcome) {
      _failLocal(
        'aifina.treasury.unknown_outcome_locked',
        'Результат прошлой попытки неизвестен. Сначала сверьте ключ $activeAttemptKey.',
      );
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      _failLocal('aifina.treasury.request_missing', 'Заявка не выбрана или исчезла из очереди.');
      return false;
    }
    if (req.hasCurrencyMismatch) {
      _failLocal(
        'aifina.treasury.budget_currency_mismatch',
        'Валюта заявки не совпадает с валютой лимита. Запись заблокирована.',
      );
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : (activeAttemptKey.isNotEmpty ? activeAttemptKey : _nextAttemptKey('approve'));
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notice = '';
    notifyListeners();
    try {
      final res = await transport.approveRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        amount: req.amount,
        payeeAccount: req.payeeAccount,
        expectedBudgetRevisionNo: overrideBudgetRevisionNo ?? req.budgetRevisionNo,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastApproveResult = res;
      lastConfirmedVersion = 'v${res.budgetRevisionNo}';
      pendingUnknownOutcome = false;
      busy = false;
      notice = switch (res.status.disposition) {
        DecisionDisposition.accepted =>
          res.overBudget
              ? 'Зарезервировано с предупреждением (${res.warning}). Черновик поручения: ${res.order}. Списания нет.'
              : 'Зарезервировано в пределах лимита. Черновик поручения: ${res.order}. Списания нет.',
        DecisionDisposition.stopped =>
          res.status == PaymentApprovalState.becHold ||
                  res.status == PaymentApprovalState.heldBec
              ? 'Удержание BEC: подозрительные реквизиты. Резерв не изменён, поручение не создано.'
              : 'Остановлено: требуется решение (${res.nextApproverRole.isEmpty ? 'cfo' : res.nextApproverRole}). Резерв не изменён.',
        DecisionDisposition.rejected => 'Отклонено без резерва и поручений.',
        DecisionDisposition.pending => 'Ожидает решения.',
      };
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      if (_isNetworkFailure(e)) {
        pendingUnknownOutcome = true;
        _unknownStartedAt = _clock();
        busy = false;
        errorCode = _safeProblemCode(e).isNotEmpty
            ? _safeProblemCode(e)
            : 'aifina.network.unknown_outcome';
        errorMessage =
            'Связь оборвана. Результат по ключу $key неизвестен — повтор и отмена заблокированы до сверки.';
        notifyListeners();
        return false;
      }
      _handleFailure(e, operation: 'одобрения заявки');
      return false;
    }
  }

  Future<bool> rejectSelected(
    PaymentApprovalTransport transport, {
    String? explicitAttemptKey,
  }) async {
    if (pendingUnknownOutcome) {
      _failLocal(
        'aifina.treasury.unknown_outcome_locked',
        'Сначала сверьте неизвестный результат по ключу $activeAttemptKey.',
      );
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      _failLocal('aifina.treasury.request_missing', 'Заявка не выбрана.');
      return false;
    }
    final reason = draftRejectionReason.trim();
    if (reason.isEmpty) {
      _failLocal('aifina.validation.invalid_payload', 'Укажите причину отказа.');
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('reject');
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final entry = await transport.rejectRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        reason: reason,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      history = List<ApprovalHistoryEntryDto>.unmodifiable(<ApprovalHistoryEntryDto>[
        entry,
        ...history,
      ]);
      lastConfirmedVersion = 'v${entry.budgetRevisionNo}';
      busy = false;
      notice = 'Заявка отклонена с причиной «$reason». Поручений и списаний нет.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'отклонения заявки');
      return false;
    }
  }

  Future<bool> reReviewSelected(
    PaymentApprovalTransport transport, {
    required int expectedBudgetRevisionNo,
    String? explicitAttemptKey,
  }) async {
    if (!allowConfirm) {
      _failLocal('aifina.treasury.confirmation_disabled', 'Подтверждение временно скрыто.');
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      _failLocal('aifina.treasury.request_missing', 'Заявка не выбрана.');
      return false;
    }
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('rereview');
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final res = await transport.reReviewRequest(
        orgId: orgId,
        requestId: req.requestId,
        attemptKey: key,
        amount: req.amount,
        payeeAccount: req.payeeAccount,
        expectedBudgetRevisionNo: expectedBudgetRevisionNo,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastApproveResult = res;
      lastConfirmedVersion = 'v${res.budgetRevisionNo}';
      busy = false;
      notice =
          'Повторная проверка на версии v${res.budgetRevisionNo}: ${res.status.label}. Поручение: ${res.order}, списание: ${res.payment}.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'повторной проверки');
      return false;
    }
  }

  Future<bool> submitReplacement(
    PaymentApprovalTransport transport, {
    required String newRequestId,
    String? explicitAttemptKey,
  }) async {
    if (pendingUnknownOutcome) {
      _failLocal(
        'aifina.treasury.unknown_outcome_locked',
        'Отмена и замена заблокированы до сверки ключа $activeAttemptKey.',
      );
      return false;
    }
    final req = selectedRequest;
    if (req == null) {
      _failLocal('aifina.treasury.request_missing', 'Исходная заявка не выбрана.');
      return false;
    }
    final minorStr = draftReplacementAmountMinor.trim();
    if (!_kCanonicalMinorRe.hasMatch(minorStr)) {
      _failLocal(
        'aifina.validation.money_scale_invalid',
        'Сумма замены должна быть положительным целым в младших единицах (без дроби).',
      );
      return false;
    }
    final reason = draftReplacementReason.trim();
    if (reason.isEmpty) {
      _failLocal('aifina.validation.invalid_payload', 'Укажите основание для замены.');
      return false;
    }
    final newAmount = MoneyDto.fromJson(<String, Object?>{
      'minor': minorStr,
      'currency': req.amount.currency,
    });
    final epoch = _contextEpoch;
    final key = (explicitAttemptKey != null && explicitAttemptKey.trim().isNotEmpty)
        ? explicitAttemptKey.trim()
        : _nextAttemptKey('replace');
    final priorKey = req.lastAttemptKey.isNotEmpty ? req.lastAttemptKey : activeAttemptKey;
    activeAttemptKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final result = await transport.cancelAndReplace(
        orgId: orgId,
        sourceRequestId: req.requestId,
        newRequestId: newRequestId,
        attemptKey: key,
        priorAttemptKey: priorKey,
        expectedRevision: req.requestRevisionNo,
        newAmount: newAmount,
        newPayeeId: draftReplacementPayeeId.trim().isEmpty
            ? req.payeeId
            : draftReplacementPayeeId.trim(),
        newPayeeAccount: draftReplacementPayeeAccount.trim().isEmpty
            ? req.payeeAccount
            : draftReplacementPayeeAccount.trim(),
        payeeVerified: draftReplacementPayeeVerified,
        reason: reason,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastReplacement = result;
      lastConfirmedVersion = 'v${result.newRevisionNo}';
      busy = false;
      notice = result.newState == PaymentApprovalState.becHold
          ? 'Старая заявка отменена (резерв освобождён: ${result.releasedAmount.formatDisplay()}). Замена на удержании BEC.'
          : 'Старая заявка отменена (резерв освобождён: ${result.releasedAmount.formatDisplay()}). Новая заявка ${result.newRequestId} требует нового решения.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'замены заявки');
      return false;
    }
  }

  Future<bool> recoverByAttemptKey(PaymentApprovalTransport transport) async {
    final key = activeAttemptKey.trim();
    if (key.isEmpty) {
      _failLocal('aifina.validation.invalid_payload', 'Нет ключа попытки для сверки.');
      return false;
    }
    final epoch = _contextEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    notifyListeners();
    try {
      final rec = await transport.readActionResult(
        orgId: orgId,
        attemptKey: key,
        policyEpoch: policyEpoch,
        role: role,
      );
      if (epoch != _contextEpoch) return false;
      lastRecovery = rec;
      pendingUnknownOutcome = false;
      lastConfirmedVersion = rec.sourceRevision;
      if (_unknownStartedAt != null) {
        final elapsedUs = _clock().difference(_unknownStartedAt!).inMicroseconds;
        lastRecoverySeconds = elapsedUs / 1000000.0;
        _unknownStartedAt = null;
      }
      busy = false;
      notice =
          'Сверка по ключу ${rec.attemptKey}: result=${rec.result}, поручение=${rec.orderState}, списание=${rec.paymentState}, эффектов=${rec.effects}.';
      notifyListeners();
      return true;
    } catch (e) {
      if (epoch != _contextEpoch) return false;
      _handleFailure(e, operation: 'сверки результата по ключу');
      return false;
    }
  }

  void _handleFailure(Object error, {required String operation}) {
    busy = false;
    final code = _safeProblemCode(error);
    errorCode = code.isNotEmpty ? code : 'aifina.client.request_failed';
    if (_isAuthProblem(error)) {
      if (code == 'aifina.auth.sod_conflict') {
        errorMessage =
            'Самоодобрение запрещено ($code): решение должен принять другой сотрудник.';
      } else {
        protectedViewLocked = true;
        requests = const <PaymentRequestItemDto>[];
        history = const <ApprovalHistoryEntryDto>[];
        errorMessage =
            'Нет прав для $operation ($errorCode). Сведения скрыты; запросите допуск или смените роль вручную.';
      }
    } else if (error is ProblemDetails && error.detail.trim().isNotEmpty) {
      errorMessage = '${error.detail} ($errorCode)';
    } else {
      errorMessage = 'Ошибка $operation ($errorCode).';
    }
    notifyListeners();
  }
}
