/// Stateful controller for payment-order draft handoff & reconciliation (B49a).
///
/// Resides inside `_Shell` outside the destructible widget subtree so `activeAttemptKey`,
/// `pendingUnknownOutcome`, `lastConfirmedVersion`, `selectedOrderId`, and the human proof
/// draft survive layout resize (`1366 <-> narrow`), panel close/reopen, and navigation.
library;

import 'dart:async';
import 'dart:io' show IOException;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import '../transport/client_version_compat.dart';
import 'payment_order_handoff_models.dart';

export '../transport/client_version_compat.dart';
export 'payment_order_handoff_models.dart';

const Set<String> _kAssistantRoles = <String>{
  'assistant',
  'ai_assistant',
  'ai',
  'copilot',
};

const Set<String> _kReadOnlyRoles = <String>{
  'external_auditor',
};

final _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');

final class PaymentOrderHandoffController {
  String orgId = '';
  String activeRole = '';
  bool isAssistantActor = false;
  int policyEpoch = 0;
  bool allowDraftHandoff = true;
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;

  bool busy = false;
  bool accessDenied = false;
  bool serviceUnavailable = false;
  bool objectMissing = false;
  bool pendingUnknownOutcome = false;
  bool narrowShowingDetail = false;
  bool cancelAttemptBlocked = false;

  PaymentOrderDetailTab activeTab = PaymentOrderDetailTab.overview;
  List<PaymentOrderHandoffSummary> orders = const <PaymentOrderHandoffSummary>[];
  String selectedOrderId = '';
  PaymentOrderDetail? detail;
  String activeAttemptKey = '';
  String lastConfirmedVersion = '';
  String proofDraft = '';
  String lastNotice = '';
  String errorCode = '';
  String errorMessage = '';
  String supportRef = '';
  String returnRowId = '';

  int _seq = 0;
  int _epoch = 0;

  bool get hasUnknownOutcome =>
      pendingUnknownOutcome || (detail?.handoff?.isOutcomeUnknown ?? false);

  bool get isHumanCapable =>
      !isAssistantActor &&
      !_kAssistantRoles.contains(activeRole) &&
      !_kReadOnlyRoles.contains(activeRole);

  bool get canShowPushAction =>
      allowDraftHandoff &&
      !incompatibleReadOnly &&
      !compatibility.blocksWrite &&
      isHumanCapable &&
      !accessDenied &&
      !objectMissing &&
      !hasUnknownOutcome &&
      detail != null &&
      detail!.canPushDraft &&
      !(detail!.handoff?.isTerminalRejected ?? false);

  bool get canCancelHandoff =>
      isHumanCapable &&
      !accessDenied &&
      !hasUnknownOutcome &&
      (detail?.handoff?.canCancel ?? false);

  bool get canReconcile {
    final h = detail?.handoff;
    if (accessDenied || objectMissing || detail == null) return false;
    if (hasUnknownOutcome) return true;
    if (h == null) return false;
    return h.reconcileRequired ||
        h.manualReconcileRequired ||
        h.isTerminalRejected ||
        h.outcome == PaymentOrderHandoffOutcome.queued ||
        h.statusKind == PaymentBankResponseKind.draftAccepted;
  }

  bool get canRequestNewDecisionAfterRejection =>
      isHumanCapable &&
      allowDraftHandoff &&
      !hasUnknownOutcome &&
      (detail?.handoff?.isTerminalRejected ?? false);

  void bindContext({
    required String orgId,
    required String role,
    required bool isAssistantActor,
    required int policyEpoch,
    required bool allowDraftHandoff,
    String? clientVersion,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final actorChanged = this.isAssistantActor != isAssistantActor;
    final epochChanged = this.policyEpoch > 0 && policyEpoch > 0 && this.policyEpoch != policyEpoch;
    if (clientVersion != null && clientVersion.trim().isNotEmpty) {
      final trimmed = clientVersion.trim();
      final changed = this.clientVersion != trimmed;
      this.clientVersion = trimmed;
      compatibility = evaluateClientVersionCompatibility(trimmed);
      if (changed || compatibility.blocksWrite) {
        incompatibleReadOnly = compatibility.blocksWrite;
        compatibilityPrompt = compatibility.actionPrompt;
      }
    }

    this.orgId = orgId;
    activeRole = role;
    this.isAssistantActor = isAssistantActor || _kAssistantRoles.contains(role);
    if (policyEpoch > 0) this.policyEpoch = policyEpoch;
    this.allowDraftHandoff = allowDraftHandoff;

    if (orgChanged || roleChanged || epochChanged) {
      _epoch++;
      orders = const <PaymentOrderHandoffSummary>[];
      selectedOrderId = '';
      detail = null;
      activeAttemptKey = '';
      lastConfirmedVersion = '';
      proofDraft = '';
      pendingUnknownOutcome = false;
      narrowShowingDetail = false;
      cancelAttemptBlocked = false;
      objectMissing = false;
      accessDenied = false;
      serviceUnavailable = false;
      errorCode = '';
      errorMessage = '';
      supportRef = '';
      lastNotice = '';
      returnRowId = '';
      activeTab = PaymentOrderDetailTab.overview;
    } else if (actorChanged && this.isAssistantActor) {
      // Never retain a human proof draft after switching to an assistant actor.
      proofDraft = '';
    }
  }

  void setProofDraft(String value, {VoidCallback? onChanged}) {
    if (!isHumanCapable) return;
    proofDraft = value;
    onChanged?.call();
  }

  void setTab(PaymentOrderDetailTab tab, {VoidCallback? onChanged}) {
    activeTab = tab;
    onChanged?.call();
  }

  void backToList({VoidCallback? onChanged}) {
    returnRowId = selectedOrderId;
    narrowShowingDetail = false;
    activeTab = PaymentOrderDetailTab.overview;
    onChanged?.call();
  }

  Future<void> loadOrders(
    PaymentOrderHandoffDataSource? source, {
    VoidCallback? onChanged,
  }) async {
    if (source == null) {
      _setError(
        code: 'aifina.treasury.source_unavailable',
        message: 'Источник поручений недоступен. Повторите позже.',
      );
      serviceUnavailable = true;
      onChanged?.call();
      return;
    }
    final myEpoch = _epoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    serviceUnavailable = false;
    onChanged?.call();
    try {
      final loaded = await source.listOrders(orgId: orgId);
      if (myEpoch != _epoch) return;
      accessDenied = false;
      orders = loaded;
      // Never auto-substitute a disappeared selected order with another row.
      if (selectedOrderId.isNotEmpty && !orders.any((o) => o.orderId == selectedOrderId)) {
        objectMissing = true;
        detail = null;
        lastNotice = 'Выбранное поручение исчезло из списка — автоподмена запрещена.';
      }
    } catch (failure) {
      if (myEpoch != _epoch) return;
      _applyReadFailure(failure, clearingDetail: true);
    } finally {
      if (myEpoch == _epoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  Future<void> openOrder(
    PaymentOrderHandoffDataSource? source,
    String orderId, {
    bool openDetailPane = true,
    VoidCallback? onChanged,
  }) async {
    if (source == null) {
      serviceUnavailable = true;
      _setError(
        code: 'aifina.treasury.source_unavailable',
        message: 'Источник поручений недоступен.',
      );
      onChanged?.call();
      return;
    }
    final myEpoch = _epoch;
    final switchingOrder = selectedOrderId != orderId;
    selectedOrderId = orderId;
    returnRowId = orderId;
    if (openDetailPane) narrowShowingDetail = true;
    if (switchingOrder) {
      activeTab = PaymentOrderDetailTab.overview;
      cancelAttemptBlocked = false;
      objectMissing = false;
      lastNotice = '';
      if (!pendingUnknownOutcome) {
        activeAttemptKey = '';
        proofDraft = '';
      }
    }
    busy = true;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    serviceUnavailable = false;
    onChanged?.call();
    try {
      final loaded = await source.getOrder(orgId: orgId, orderId: orderId);
      if (myEpoch != _epoch || selectedOrderId != orderId) return;
      accessDenied = false;
      objectMissing = false;
      detail = loaded;
      final h = loaded.handoff;
      if (h != null) {
        if (h.attemptKey.isNotEmpty) activeAttemptKey = h.attemptKey;
        lastConfirmedVersion = 'v${h.orderVersion}';
        pendingUnknownOutcome = h.isOutcomeUnknown;
      } else {
        lastConfirmedVersion = 'v${loaded.orderVersion}';
        if (!switchingOrder) {
          pendingUnknownOutcome = false;
        }
      }
    } catch (failure) {
      if (myEpoch != _epoch) return;
      if (failure is ProblemDetails && failure.status == 404) {
        objectMissing = true;
        detail = null;
        _setError(
          code: _safeCode(failure),
          message: 'Поручение не найдено или удалено. Автоподмена другого объекта запрещена.',
          ref: _safeRef(failure.traceId),
        );
      } else {
        _applyReadFailure(failure, clearingDetail: _isAuthFailure(failure));
      }
    } finally {
      if (myEpoch == _epoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  Future<bool> submitUnsignedDraft(
    PaymentOrderHandoffDataSource? source, {
    String? humanProofToken,
    String? explicitAttemptKey,
    VoidCallback? onChanged,
  }) async {
    final current = detail;
    if (source == null || current == null || busy) return false;
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      _setError(
        code: 'aifina.contract.incompatible_version',
        message: compatibilityPrompt ?? kIncompatibleClientVersionPrompt,
      );
      onChanged?.call();
      return false;
    }
    if (!allowDraftHandoff) {
      lastNotice = 'Передача черновиков приостановлена (режим возврата).';
      onChanged?.call();
      return false;
    }
    if (!isHumanCapable) {
      _setError(
        code: 'aifina.auth.ai_execution_forbidden',
        message: 'Помощник не может передавать неподписанный черновик поручения.',
      );
      onChanged?.call();
      return false;
    }
    if (hasUnknownOutcome) {
      lastNotice = 'Результат прошлой передачи неизвестен — сначала выполните сверку.';
      onChanged?.call();
      return false;
    }
    final token = (humanProofToken ?? proofDraft).trim();
    if (token.isEmpty) {
      _setError(
        code: 'aifina.auth.ai_execution_forbidden',
        message: 'Требуется отдельное подтверждение человека (токен MFA).',
      );
      onChanged?.call();
      return false;
    }

    final myEpoch = _epoch;
    final attemptKey = (explicitAttemptKey != null && explicitAttemptKey.isNotEmpty)
        ? explicitAttemptKey
        : (activeAttemptKey.isNotEmpty ? activeAttemptKey : _nextAttemptKey(current.orderId));
    activeAttemptKey = attemptKey;
    busy = true;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    lastNotice = '';
    cancelAttemptBlocked = false;
    onChanged?.call();

    try {
      final ack = await source.pushUnsignedDraft(
        orgId: orgId,
        orderId: current.orderId,
        orderVersion: current.orderVersion,
        humanProofToken: token,
        attemptKey: attemptKey,
      );
      if (myEpoch != _epoch) return false;
      proofDraft = '';
      pendingUnknownOutcome = false;
      lastConfirmedVersion = 'v${current.orderVersion}';
      lastNotice = 'Задание поставлено в очередь: ${ack.jobId} (оплата не подтверждена).';
      final refreshed = await source.getOrder(orgId: orgId, orderId: current.orderId);
      if (myEpoch == _epoch) detail = refreshed;
      return true;
    } catch (failure) {
      if (myEpoch != _epoch) return false;
      if (_isVersionIncompatible(failure)) {
        _markVersionIncompatible(failure);
        return false;
      }
      if (_isUnknownOutcome(failure)) {
        pendingUnknownOutcome = true;
        narrowShowingDetail = true;
        serviceUnavailable = true;
        activeTab = PaymentOrderDetailTab.history;
        _setError(
          code: _safeCode(failure).isEmpty ? 'aifina.bank.queue_response_dropped' : _safeCode(failure),
          message:
              'Связь прервана после постановки. Результат неизвестен — отмена и повторная передача закрыты до сверки.',
          ref: failure is ProblemDetails ? _safeRef(failure.traceId) : '',
        );
        return false;
      }
      if (_isAuthFailure(failure)) {
        accessDenied = true;
        proofDraft = '';
        _setError(
          code: _safeCode(failure),
          message: 'Передача отклонена проверкой прав (требуется человек и актуальный доступ).',
          ref: failure is ProblemDetails ? _safeRef(failure.traceId) : '',
        );
        return false;
      }
      final code = _safeCode(failure);
      final msg = code == 'aifina.treasury.execution_limit_exceeded'
          ? 'Превышен лимит исполнения (блокирующий режим): резерв не взят, задание не создано.'
          : 'Передача черновика отклонена сервером.';
      _setError(
        code: code,
        message: msg,
        ref: failure is ProblemDetails ? _safeRef(failure.traceId) : '',
      );
      return false;
    } finally {
      if (myEpoch == _epoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  /// Attempt cancellation while unknown/queued is fail-closed and never drops the reserve lock.
  bool attemptCancel({VoidCallback? onChanged}) {
    if (hasUnknownOutcome ||
        detail?.handoff?.outcome == PaymentOrderHandoffOutcome.queued ||
        !canCancelHandoff) {
      cancelAttemptBlocked = true;
      lastNotice =
          'Отмена закрыта: результат передачи неизвестен или задание уже в очереди. Сначала выполните сверку.';
      onChanged?.call();
      return false;
    }
    return true;
  }

  Future<PaymentOrderReconcileOutcome?> reconcileStatus(
    PaymentOrderHandoffDataSource? source, {
    required PersonaJson poll,
    VoidCallback? onChanged,
  }) async {
    final current = detail;
    if (source == null || current == null || busy) return null;
    if (!isHumanCapable) {
      _setError(
        code: 'aifina.auth.ai_execution_forbidden',
        message: 'Сверку статуса выполняет человек.',
      );
      onChanged?.call();
      return null;
    }
    final jobId = current.handoff?.jobId ?? current.orderId;
    final attemptKey = activeAttemptKey.isNotEmpty
        ? activeAttemptKey
        : (current.handoff?.attemptKey ?? '');
    if (attemptKey.isEmpty) {
      _setError(
        code: 'aifina.treasury.handoff_not_found',
        message: 'Отсутствует ключ попытки для сверки.',
      );
      onChanged?.call();
      return null;
    }
    final myEpoch = _epoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    supportRef = '';
    lastNotice = '';
    onChanged?.call();
    try {
      final result = await source.reconcileStatus(
        orgId: orgId,
        orderId: current.orderId,
        jobId: jobId,
        attemptKey: attemptKey,
        orderVersion: current.orderVersion,
        poll: poll,
        idempotencyKey: 'reconcile-${current.orderId}-${++_seq}',
      );
      if (myEpoch != _epoch) return null;
      lastConfirmedVersion = 'v${result.orderVersion}';
      if (result.manualReconcileRequired) {
        pendingUnknownOutcome = true;
        serviceUnavailable = true;
        lastNotice =
            'Источник статуса недоступен: требуется ручная сверка. Резерв сохранён, повторная передача закрыта.';
      } else if (result.kind == PaymentBankResponseKind.terminalRejected) {
        pendingUnknownOutcome = false;
        serviceUnavailable = false;
        lastNotice =
            'Подтверждён окончательный отказ банка (${result.reason ?? 'без причины'}). Резерв исполнения освобождён однократно, списаний нет.';
      } else if (result.kind == PaymentBankResponseKind.draftAccepted) {
        pendingUnknownOutcome = false;
        serviceUnavailable = false;
        lastNotice =
            'Банк принял черновик (${result.externalRef ?? result.jobId}). Оплата не подтверждена (оплачено: 0).';
      } else if (result.ignoredStaleEvent) {
        lastNotice = 'Устаревшее или чужое событие проигнорировано; состояние не изменено.';
      } else if (result.replayedEvent) {
        lastNotice = 'Повторное событие проигнорировано; счётчики не изменились.';
      }
      final refreshed = await source.getOrder(orgId: orgId, orderId: current.orderId);
      if (myEpoch == _epoch) detail = refreshed;
      return result;
    } catch (failure) {
      if (myEpoch != _epoch) return null;
      if (_isVersionIncompatible(failure)) {
        _markVersionIncompatible(failure);
        return null;
      }
      if (_isAuthFailure(failure)) {
        accessDenied = true;
      } else if (_isUnknownOutcome(failure)) {
        pendingUnknownOutcome = true;
        serviceUnavailable = true;
      }
      _setError(
        code: _safeCode(failure),
        message: _isAuthFailure(failure)
            ? 'Доступ к сверке отклонён проверкой прав.'
            : 'Не удалось сверить статус. Резерв и ключ попытки сохранены.',
        ref: failure is ProblemDetails ? _safeRef(failure.traceId) : '',
      );
      return null;
    } finally {
      if (myEpoch == _epoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  void _applyReadFailure(Object failure, {required bool clearingDetail}) {
    final code = _safeCode(failure);
    final ref = failure is ProblemDetails ? _safeRef(failure.traceId) : '';
    if (_isVersionIncompatible(failure)) {
      _markVersionIncompatible(failure);
      return;
    }
    if (_isAuthFailure(failure)) {
      accessDenied = true;
      if (clearingDetail) {
        orders = const <PaymentOrderHandoffSummary>[];
        detail = null;
        proofDraft = '';
      }
      _setError(code: code, message: 'Доступ запрещён для текущей роли или организации.', ref: ref);
    } else {
      serviceUnavailable = true;
      _setError(
        code: code,
        message: 'Сервис временно недоступен. Повторите чтение без создания нового намерения.',
        ref: ref,
      );
    }
  }

  void _setError({required String code, required String message, String ref = ''}) {
    errorCode = code;
    errorMessage = message;
    supportRef = ref;
  }

  String _nextAttemptKey(String orderId) {
    _seq++;
    return 'handoff-$orderId-$_seq-${DateTime.now().toUtc().millisecondsSinceEpoch}';
  }

  bool _isVersionIncompatible(Object failure) =>
      failure is ProblemDetails &&
      (failure.status == 426 || failure.code == 'aifina.contract.incompatible_version');

  void _markVersionIncompatible(Object failure) {
    incompatibleReadOnly = true;
    compatibilityPrompt = kIncompatibleClientVersionPrompt;
    _setError(
      code: _safeCode(failure).isNotEmpty ? _safeCode(failure) : 'aifina.contract.incompatible_version',
      message: kIncompatibleClientVersionPrompt,
      ref: failure is ProblemDetails ? _safeRef(failure.traceId) : '',
    );
  }

  bool _isAuthFailure(Object failure) =>
      failure is ProblemDetails &&
      (failure.status == 401 ||
          failure.status == 403 ||
          failure.code.startsWith('aifina.auth.') ||
          failure.code.startsWith('axioma.auth.'));

  bool _isUnknownOutcome(Object failure) {
    if (failure is TimeoutException || failure is IOException || failure is FormatException) {
      return true;
    }
    if (failure is ProblemDetails && !_isAuthFailure(failure)) {
      return failure.retryable ||
          failure.status == 0 ||
          failure.status == 408 ||
          failure.status == 429 ||
          failure.status >= 500 ||
          failure.code == 'aifina.bank.queue_response_dropped' ||
          failure.code == 'aifina.client.invalid_response';
    }
    return false;
  }

  String _safeCode(Object failure) {
    if (failure is ProblemDetails && _kSafeCodeRe.hasMatch(failure.code)) {
      return failure.code;
    }
    return '';
  }

  String _safeRef(String raw) {
    final trimmed = raw.trim();
    return _kSafeRefRe.hasMatch(trimmed) ? trimmed : '';
  }
}
