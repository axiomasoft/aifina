/// Thin state controller for B35e debit settlement offset against approved payment requests.
///
/// Mirrors `crates/aifina-treasury/src/adapters/sql/treasury_requests/lifecycle.rs`
/// and `crates/aifina-treasury/src/payment_request.rs` (B31 / Z118 / Z123 / Z124).
/// Strictly `BigInt` integer minor units (zero `double`/`num`).
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'bank_history_models.dart';
import 'bank_statement_import_models.dart';

/// Approved payment request with reserve balance (`18000000` → `11000000` after `7000000`).
final class BankPaymentRequestSummary {
  const BankPaymentRequestSummary({
    required this.requestId,
    required this.title,
    required this.basisKind,
    required this.payeeInn,
    required this.payeeAccount,
    required this.orderState,
    required this.amount,
    required this.paid,
    required this.reserveRemaining,
    required this.usedAmount,
    required this.version,
    this.externalOrderRef = '',
    this.allocatedTxIds = const <String>[],
  });

  final String requestId;
  final String title;
  final String basisKind;
  final String payeeInn;
  final String payeeAccount;
  final String orderState;
  final BankMoney amount;
  final BankMoney paid;
  final BankMoney reserveRemaining;
  final BankMoney usedAmount;
  final int version;
  final String externalOrderRef;
  final List<String> allocatedTxIds;

  BigInt get remainingMinor => amount.asBigInt - paid.asBigInt;
}

/// Server-returned allocation receipt after B31 settlement.
final class BankSettlementReceipt {
  const BankSettlementReceipt({
    required this.intentKey,
    required this.requestId,
    required this.txId,
    required this.settledAmount,
    required this.updatedRequest,
    this.idempotencyReplayed = false,
  });

  final String intentKey;
  final String requestId;
  final String txId;
  final BankMoney settledAmount;
  final BankPaymentRequestSummary updatedRequest;
  final bool idempotencyReplayed;
}

/// Port for listing approved requests, settling a debit, and recovering allocations by key.
abstract interface class BankSettlementDataSource {
  Future<List<BankPaymentRequestSummary>> listRequests({
    required String orgId,
  });

  Future<BankSettlementReceipt> settleDebit({
    required String orgId,
    required String requestId,
    required String txId,
    required int expectedRequestVersion,
    required String intentKey,
  });

  Future<BankSettlementReceipt?> readAllocationByIntent({
    required String orgId,
    required String intentKey,
  });
}

final class BankSettlementController {
  String orgId = '';
  String activeRole = '';
  bool allowNewMatching = true;
  bool canSettleForRole = true;
  int _scopeEpoch = 0;
  int _seq = 0;

  bool busy = false;
  bool accessDenied = false;
  bool pendingUnknownOutcome = false;
  bool basisWarningBlocked = false;
  bool versionConflict = false;
  int? conflictAttemptedVersion;
  BankPaymentRequestSummary? conflictConfirmedRequest;
  String pendingIntentKey = '';
  String pendingRequestId = '';
  String pendingTxId = '';
  String warningMessage = '';
  String errorCode = '';
  String errorMessage = '';
  String lastReplayedNote = '';

  List<BankPaymentRequestSummary> requests = const <BankPaymentRequestSummary>[];
  final Map<String, BankSettlementReceipt> allocationsByTx = <String, BankSettlementReceipt>{};
  String selectedRequestId = '';

  bool get hasPendingOutcome => pendingUnknownOutcome && pendingIntentKey.isNotEmpty;

  BankPaymentRequestSummary? get selectedRequest {
    for (final r in requests) {
      if (r.requestId == selectedRequestId) return r;
    }
    return null;
  }

  /// Switch the active target payment request inside the UI (Z123).
  void selectRequest(String requestId, {required VoidCallback onChanged}) {
    selectedRequestId = requestId;
    basisWarningBlocked = false;
    warningMessage = '';
    versionConflict = false;
    conflictAttemptedVersion = null;
    conflictConfirmedRequest = null;
    errorCode = '';
    errorMessage = '';
    onChanged();
  }

  String _nextKey(String txId, String reqId) {
    _seq++;
    return 'settle-$reqId-$txId-$_seq-${DateTime.now().toUtc().millisecondsSinceEpoch}';
  }

  bool _isAuthFailure(Object e) =>
      e is ProblemDetails && (e.status == 401 || e.status == 403 || e.code.startsWith('aifina.auth.'));

  bool _isUnknownOutcome(Object e) =>
      e is TimeoutException ||
      e is IOException ||
      (e is ProblemDetails &&
          !_isAuthFailure(e) &&
          (e.retryable || e.status == 0 || e.status == 408 || e.status >= 500));

  void bindContext({
    required String orgId,
    required String role,
    required bool allowNewMatching,
    required bool canSettleForRole,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    this.orgId = orgId;
    activeRole = role;
    this.allowNewMatching = allowNewMatching;
    this.canSettleForRole = canSettleForRole;
    if (orgChanged || roleChanged) {
      _scopeEpoch++;
      if (orgChanged) {
        requests = const <BankPaymentRequestSummary>[];
        allocationsByTx.clear();
        selectedRequestId = '';
        pendingIntentKey = '';
        pendingRequestId = '';
        pendingTxId = '';
        pendingUnknownOutcome = false;
      }
      accessDenied = false;
      basisWarningBlocked = false;
      versionConflict = false;
      conflictAttemptedVersion = null;
      conflictConfirmedRequest = null;
      warningMessage = '';
      errorCode = '';
      errorMessage = '';
      lastReplayedNote = '';
    }
  }

  /// Client-side pre-decision validation blocking unsafe rent allocation before calling core (Z124).
  String? validateCandidate({
    required BankHistoryMovement movement,
    required BankPaymentRequestSummary request,
  }) {
    if (!movement.basisAvailable || movement.basisKind.trim().isEmpty) {
      return 'Основание движения отсутствует — автоматическое погашение остановлено.';
    }
    if (movement.movementStatus != 'POSTED_SETTLED') {
      return 'Удержание или неподтверждённое движение не может погашать заявку.';
    }
    if (movement.counterpartyInn != request.payeeInn) {
      return 'ИНН получателя не совпадает с заявкой.';
    }
    if (movement.basisKind != request.basisKind) {
      return 'Совпадает ИНН, но основание "${movement.basisLabel.isNotEmpty ? movement.basisLabel : movement.basisKind}" не относится к заявке "${request.title}". Выбор остановлен без подтверждения.';
    }
    if (movement.amount.currency != request.amount.currency) {
      return 'Валюта движения не совпадает с валютой заявки.';
    }
    if (movement.amount.asBigInt > request.remainingMinor) {
      return 'Сумма списания (${movement.amount.minor}) превышает остаток заявки (${request.remainingMinor}).';
    }
    if (request.orderState != 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK') {
      return 'Поручение заявки не в статусе проверенной отправки в банк.';
    }
    for (final r in requests) {
      if (r.requestId != request.requestId && r.allocatedTxIds.contains(movement.id)) {
        return 'Списание ${movement.id} уже использовано в заявке ${r.requestId}.';
      }
    }
    return null;
  }

  Future<void> loadRequests(
    BankSettlementDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null) return;
    final reqEpoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final list = await source.listRequests(orgId: orgId);
      if (reqEpoch != _scopeEpoch) return;
      accessDenied = false;
      requests = list;
      if (selectedRequestId.isEmpty && list.isNotEmpty) {
        selectedRequestId = list.first.requestId;
      }
    } catch (e) {
      if (reqEpoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        requests = const <BankPaymentRequestSummary>[];
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Полномочия на сопоставление с заявками отозваны. Данные скрыты.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.settlement_load_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
    } finally {
      busy = false;
      onChanged();
    }
  }

  Future<BankSettlementReceipt?> settle(
    BankSettlementDataSource? source, {
    required BankHistoryMovement movement,
    required BankPaymentRequestSummary request,
    String? explicitIntentKey,
    required VoidCallback onChanged,
  }) async {
    if (source == null || !allowNewMatching) return null;
    if (!canSettleForRole) {
      accessDenied = true;
      errorCode = 'aifina.authz.access_denied';
      errorMessage = 'Недостаточно прав роли для зачёта по заявке.';
      onChanged();
      return null;
    }
    basisWarningBlocked = false;
    versionConflict = false;
    conflictAttemptedVersion = null;
    conflictConfirmedRequest = null;
    warningMessage = '';
    errorCode = '';
    errorMessage = '';
    lastReplayedNote = '';
    final blockReason = validateCandidate(movement: movement, request: request);
    if (blockReason != null) {
      basisWarningBlocked = true;
      warningMessage = blockReason;
      onChanged();
      return null;
    }
    final reqEpoch = _scopeEpoch;
    final key = explicitIntentKey ??
        (pendingIntentKey.isNotEmpty && pendingTxId == movement.id && pendingRequestId == request.requestId
            ? pendingIntentKey
            : _nextKey(movement.id, request.requestId));
    pendingIntentKey = key;
    pendingRequestId = request.requestId;
    pendingTxId = movement.id;
    busy = true;
    onChanged();
    try {
      final receipt = await source.settleDebit(
        orgId: orgId,
        requestId: request.requestId,
        txId: movement.id,
        expectedRequestVersion: request.version,
        intentKey: key,
      );
      if (reqEpoch != _scopeEpoch) return null;
      _applyReceipt(receipt);
      pendingUnknownOutcome = false;
      pendingIntentKey = '';
      if (receipt.idempotencyReplayed) {
        lastReplayedNote = 'Повтор ключа: дополнительное списание резерва не выполнено.';
      }
      return receipt;
    } catch (e) {
      if (reqEpoch != _scopeEpoch) return null;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        requests = const <BankPaymentRequestSummary>[];
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Полномочия отозваны при сопоставлении. Данные скрыты.';
        pendingUnknownOutcome = false;
      } else if (e is ProblemDetails && e.status == 409) {
        versionConflict = true;
        conflictAttemptedVersion = request.version;
        errorCode = e.code;
        errorMessage =
            'Конфликт версий (409): заявка изменена с другого устройства. Перечитана подтверждённая версия.';
        pendingUnknownOutcome = false;
        pendingIntentKey = '';
        try {
          final latestList = await source.listRequests(orgId: orgId);
          if (reqEpoch == _scopeEpoch) {
            requests = latestList;
            for (final r in latestList) {
              if (r.requestId == request.requestId) {
                conflictConfirmedRequest = r;
                break;
              }
            }
          }
        } catch (_) {
          // Keep versionConflict banner visible even if follow-up read fails.
        }
      } else if (_isUnknownOutcome(e)) {
        pendingUnknownOutcome = true;
        errorMessage = 'Ответ B31 потерян. Найдите принятое распределение по ключу.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.settle_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
      return null;
    } finally {
      busy = false;
      onChanged();
    }
  }

  /// Recover a B31 allocation after response drop using the preserved `pendingIntentKey`.
  Future<BankSettlementReceipt?> recoverAllocation(
    BankSettlementDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null || pendingIntentKey.isEmpty) return null;
    final reqEpoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final found = await source.readAllocationByIntent(orgId: orgId, intentKey: pendingIntentKey);
      if (reqEpoch != _scopeEpoch) return null;
      if (found != null) {
        _applyReceipt(found);
        pendingUnknownOutcome = false;
        pendingIntentKey = '';
      }
      return found;
    } catch (e) {
      if (reqEpoch != _scopeEpoch) return null;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        requests = const <BankPaymentRequestSummary>[];
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Доступ к распределению отозван.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.settle_recover_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
      return null;
    } finally {
      busy = false;
      onChanged();
    }
  }

  void _applyReceipt(BankSettlementReceipt receipt) {
    allocationsByTx[receipt.txId] = receipt;
    final idx = requests.indexWhere((r) => r.requestId == receipt.requestId);
    if (idx >= 0) {
      final copy = List<BankPaymentRequestSummary>.from(requests);
      copy[idx] = receipt.updatedRequest;
      requests = copy;
    } else {
      requests = <BankPaymentRequestSummary>[...requests, receipt.updatedRequest];
    }
  }
}
