/// Thin state controller for B35b accounting draft creation and link lookup (`draft.rs` / B30).
///
/// Lives outside disposable widgets so resize, drawer collapse, and navigation preserve
/// `pendingDraftIntentKey`, `pendingTxId`, `unknownOutcome`, and loaded `draftLinks`.
/// Zero business logic, zero `double`/`num` for money.
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'bank_history_models.dart';

/// Server-returned permission & article revision snapshot checked before draft creation.
final class BankDraftPreflight {
  const BankDraftPreflight({
    required this.canCreateDraft,
    required this.articleVersion,
    required this.periodClosed,
    this.existingDraft,
  });

  final bool canCreateDraft;
  final int articleVersion;
  final bool periodClosed;
  final BankDraftLink? existingDraft;
}

/// Port for creating and re-reading B30 `BANK_STATEMENT` drafts bound to a statement row.
abstract interface class BankDraftActionDataSource {
  Future<BankDraftPreflight> checkPreflight({
    required String orgId,
    required String txId,
  });

  Future<BankDraftLink> createDraft({
    required String orgId,
    required String txId,
    required int expectedArticleVersion,
    required String intentKey,
  });

  Future<BankDraftLink?> readDraftLink({
    required String orgId,
    required String txId,
  });
}

final class BankDraftActionController {
  String orgId = '';
  String activeRole = '';
  bool allowDraftCreation = true;
  bool canCreateForRole = true;
  int _scopeEpoch = 0;
  int _seq = 0;

  bool busy = false;
  bool pendingUnknownOutcome = false;
  bool periodClosed = false;
  bool readOnlyDenied = false;
  bool ambiguousLink = false;
  bool versionConflict = false;
  final Set<String> closedTxIds = <String>{};
  String pendingDraftIntentKey = '';
  String pendingTxId = '';
  String errorCode = '';
  String errorMessage = '';

  final Map<String, BankDraftLink> draftLinksByTx = <String, BankDraftLink>{};
  final Set<String> createdIntentKeys = <String>{};

  bool get hasPendingOutcome => pendingUnknownOutcome && pendingDraftIntentKey.isNotEmpty;

  bool isPeriodClosedFor(String txId) => closedTxIds.contains(txId);

  BankDraftLink? linkFor(String txId) => draftLinksByTx[txId];

  String _nextKey(String txId) {
    _seq++;
    return 'draft-$txId-$_seq-${DateTime.now().toUtc().millisecondsSinceEpoch}';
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
    required bool allowDraftCreation,
    required bool canCreateForRole,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    this.orgId = orgId;
    activeRole = role;
    this.allowDraftCreation = allowDraftCreation;
    this.canCreateForRole = canCreateForRole;
    if (orgChanged || roleChanged) {
      _scopeEpoch++;
      if (orgChanged) {
        draftLinksByTx.clear();
        createdIntentKeys.clear();
        closedTxIds.clear();
        pendingDraftIntentKey = '';
        pendingTxId = '';
        pendingUnknownOutcome = false;
      }
      readOnlyDenied = false;
      periodClosed = false;
      ambiguousLink = false;
      versionConflict = false;
      errorCode = '';
      errorMessage = '';
    }
  }

  /// Create a single B30 draft for [txId] after re-reading permissions and article version.
  Future<BankDraftLink?> createDraftForTx(
    BankDraftActionDataSource? source, {
    required String txId,
    required VoidCallback onChanged,
  }) async {
    if (source == null || !allowDraftCreation) return null;
    if (!canCreateForRole) {
      readOnlyDenied = true;
      errorCode = 'aifina.authz.access_denied';
      errorMessage = 'Роль только для чтения: создание учётного черновика недоступно.';
      onChanged();
      return null;
    }
    final reqEpoch = _scopeEpoch;
    final key = pendingDraftIntentKey.isNotEmpty && pendingTxId == txId
        ? pendingDraftIntentKey
        : _nextKey(txId);
    pendingTxId = txId;
    pendingDraftIntentKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    readOnlyDenied = false;
    ambiguousLink = false;
    versionConflict = false;
    periodClosed = closedTxIds.contains(txId);
    onChanged();
    try {
      final preflight = await source.checkPreflight(orgId: orgId, txId: txId);
      if (reqEpoch != _scopeEpoch) return null;
      if (preflight.existingDraft != null) {
        draftLinksByTx[txId] = preflight.existingDraft!;
        pendingUnknownOutcome = false;
        pendingDraftIntentKey = '';
        return preflight.existingDraft;
      }
      if (preflight.periodClosed) {
        periodClosed = true;
        closedTxIds.add(txId);
        errorCode = 'aifina.ledger.period_closed';
        errorMessage = 'Период закрыт — создание или проведение черновика запрещено.';
        pendingUnknownOutcome = false;
        pendingDraftIntentKey = '';
        return null;
      }
      if (!preflight.canCreateDraft) {
        readOnlyDenied = true;
        errorCode = 'aifina.authz.access_denied';
        errorMessage = 'Недостаточно прав для создания учётного черновика.';
        pendingUnknownOutcome = false;
        pendingDraftIntentKey = '';
        return null;
      }
      final created = await source.createDraft(
        orgId: orgId,
        txId: txId,
        expectedArticleVersion: preflight.articleVersion,
        intentKey: key,
      );
      if (reqEpoch != _scopeEpoch) return null;
      draftLinksByTx[txId] = created;
      createdIntentKeys.add(key);
      pendingUnknownOutcome = false;
      pendingDraftIntentKey = '';
      return created;
    } catch (e) {
      if (reqEpoch != _scopeEpoch) return null;
      if (_isAuthFailure(e)) {
        readOnlyDenied = true;
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Доступ ограничен: история доступна, команда создания запрещена.';
        pendingUnknownOutcome = false;
        pendingDraftIntentKey = '';
      } else if (e is ProblemDetails && e.status == 409) {
        errorCode = e.code;
        if (e.code.contains('ambiguous_draft_link')) {
          ambiguousLink = true;
          errorMessage = 'Найдено несколько черновиков по строке (конфликт 409).';
        } else if (e.code.contains('period_closed') ||
            e.code.contains('HARD_CLOSED') ||
            e.code.contains('closed')) {
          periodClosed = true;
          closedTxIds.add(txId);
          errorMessage = 'Период закрыт (409) — изменение невозможно.';
        } else {
          versionConflict = true;
          periodClosed = false;
          errorMessage =
              'Конфликт версий (409): другое устройство обновило строку. Перечитываем подтверждённую версию.';
          try {
            final latest = await source.readDraftLink(orgId: orgId, txId: txId);
            if (reqEpoch == _scopeEpoch && latest != null) {
              draftLinksByTx[txId] = latest;
            }
          } catch (_) {
            // Keep conflict state visible even if follow-up read fails.
          }
        }
        pendingUnknownOutcome = false;
        pendingDraftIntentKey = '';
      } else if (_isUnknownOutcome(e)) {
        pendingUnknownOutcome = true;
        errorMessage = 'Ответ на создание черновика потерян. Перечитайте ссылки строки.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.draft_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
      return null;
    } finally {
      busy = false;
      onChanged();
    }
  }

  /// Re-read the persisted `draftLink` for [txId] after an unknown outcome or restart.
  Future<BankDraftLink?> rereadDraftLink(
    BankDraftActionDataSource? source, {
    required String txId,
    required VoidCallback onChanged,
  }) async {
    if (source == null) return null;
    final reqEpoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final link = await source.readDraftLink(orgId: orgId, txId: txId);
      if (reqEpoch != _scopeEpoch) return null;
      if (link != null) {
        draftLinksByTx[txId] = link;
        if (pendingTxId == txId) {
          pendingUnknownOutcome = false;
          pendingDraftIntentKey = '';
        }
      }
      return link;
    } catch (e) {
      if (reqEpoch != _scopeEpoch) return null;
      if (_isAuthFailure(e)) {
        readOnlyDenied = true;
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Нет прав на чтение ссылки черновика.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.draft_read_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
      return null;
    } finally {
      busy = false;
      onChanged();
    }
  }
}
