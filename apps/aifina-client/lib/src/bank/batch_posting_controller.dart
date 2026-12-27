/// Thin state controller for B57a confirmed batch posting outcome, history reading,
/// rollback guard, and post-disconnect recovery.
///
/// Lives outside disposable widgets (inside shell state) so resize, narrow-screen
/// navigation, and drawer collapses preserve `pendingBatchIntentKey`, `activeFilter`,
/// `focusedTxId`, and loaded durable outcomes.
///
/// Re-opening history is strictly read-only and NEVER triggers posting.
/// Posting requires separate `canPostForRole` (`doc.primary.post`) and forbids
/// transferring consent (`confirmedDigest`) to a different document list.
library;

import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import '../transport/client_version_compat.dart';
import 'batch_posting_http_source.dart';
import 'batch_posting_models.dart';
import 'bulk_decision_http_source.dart' show BulkDecisionDataSource;
import 'bulk_decision_models.dart' show PostingQueueRecord;

export '../transport/client_version_compat.dart';
export 'batch_posting_http_source.dart';
export 'batch_posting_models.dart';

final class BatchPostingController {
  String orgId = '';
  String activeRole = '';
  int policyEpoch = 0;
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;
  bool canPostForRole = false;
  bool postingEnabled = true;
  int _scopeEpoch = 0;
  int _seq = 0;

  bool busy = false;
  bool accessDenied = false;
  bool pendingUnknownOutcome = false;
  bool consentMismatchRejected = false;
  bool historyReadOnlyLoaded = false;
  bool explicitReconfirmationReady = false;

  String pendingBatchIntentKey = '';
  String pendingQueueIntentKey = '';
  String pendingConfirmedDigest = '';
  String? pendingPriorBatchIntentKey;
  String lastBatchIntentKey = '';
  int lastConfirmedVersion = 0;
  String confirmedDigestForCurrentList = '';
  String errorCode = '';
  String errorMessage = '';
  String contactHint = '';
  String focusedTxId = '';
  BatchRowFilter activeFilter = BatchRowFilter.all;

  PostingQueueRecord? pendingQueueRecord;
  List<ConfirmedQueueItem> pendingConfirmedItems = const <ConfirmedQueueItem>[];
  PostingBatchRecord? batchRecord;

  bool _isAuthFailure(Object e) =>
      e is ProblemDetails && (e.status == 401 || e.status == 403 || e.code.startsWith('aifina.auth.'));

  bool _isUnknownOutcome(Object e) =>
      e is TimeoutException ||
      e is IOException ||
      (e is ProblemDetails &&
          !_isAuthFailure(e) &&
          (e.retryable || e.status == 0 || e.status == 408 || e.status == 429 || e.status >= 500));

  bool _isConsentOrTamperConflict(Object e) =>
      e is ProblemDetails &&
      e.status == 409 &&
      (e.code == 'aifina.bank.digest_mismatch' ||
          e.code == 'aifina.idempotency.payload_mismatch' ||
          e.code == 'aifina.bank.document_link_conflict' ||
          e.code == 'aifina.bank.posting_batch_disabled');

  String _nextKey() {
    _seq++;
    return 'batch_${_seq}_${DateTime.now().toUtc().millisecondsSinceEpoch}';
  }

  bool _handleVersionIncompatible(ProblemDetails e) {
    if (e.status != 426 && e.code != 'aifina.contract.incompatible_version') {
      return false;
    }
    incompatibleReadOnly = true;
    compatibilityPrompt = kIncompatibleClientVersionPrompt;
    errorCode = e.code.isNotEmpty ? e.code : 'aifina.contract.incompatible_version';
    errorMessage = kIncompatibleClientVersionPrompt;
    return true;
  }

  /// Bind organization, role, policy epoch, and rollback flag (`postingEnabled`).
  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required bool canPostForRole,
    required bool postingEnabled,
    String? clientVersion,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final epochRegressed = this.policyEpoch > 0 && policyEpoch < this.policyEpoch;
    if (clientVersion != null && clientVersion.trim().isNotEmpty) {
      final trimmed = clientVersion.trim();
      final changed = this.clientVersion != trimmed;
      this.clientVersion = trimmed;
      compatibility = evaluateClientVersionCompatibility(trimmed);
      if (changed) {
        incompatibleReadOnly = compatibility.blocksWrite;
        compatibilityPrompt = compatibility.actionPrompt;
      } else if (compatibility.blocksWrite) {
        incompatibleReadOnly = true;
        compatibilityPrompt = compatibility.actionPrompt;
      }
    }
    this.orgId = orgId;
    activeRole = role;
    this.policyEpoch = policyEpoch;
    this.canPostForRole = canPostForRole && role != 'readonly_auditor' && !incompatibleReadOnly;
    this.postingEnabled = postingEnabled;
    if (orgChanged) {
      _scrubState(clearKeys: true);
    } else if (roleChanged || epochRegressed) {
      _scrubState(clearKeys: false);
    }
  }

  void _scrubState({required bool clearKeys}) {
    _scopeEpoch++;
    busy = false;
    pendingQueueRecord = null;
    pendingConfirmedItems = const <ConfirmedQueueItem>[];
    pendingConfirmedDigest = '';
    pendingPriorBatchIntentKey = null;
    explicitReconfirmationReady = false;
    batchRecord = null;
    focusedTxId = '';
    confirmedDigestForCurrentList = '';
    errorCode = '';
    errorMessage = '';
    consentMismatchRejected = false;
    if (clearKeys) {
      pendingBatchIntentKey = '';
      pendingQueueIntentKey = '';
      lastBatchIntentKey = '';
      pendingUnknownOutcome = false;
      lastConfirmedVersion = 0;
    }
  }

  void _handleAuthRevoked(ProblemDetails e) {
    _scrubState(clearKeys: false);
    accessDenied = true;
    errorCode = e.code;
    errorMessage = 'Право проведения или чтения отозвано. Чужой состав скрыт.';
    contactHint = e.traceId.isNotEmpty
        ? 'Обратитесь к администратору (код обращения: ${e.traceId}).'
        : 'Обратитесь к администратору для повторного допуска.';
  }

  List<PostingBatchRow> get filteredRows {
    final rows = batchRecord?.rows ?? const <PostingBatchRow>[];
    return switch (activeFilter) {
      BatchRowFilter.all => rows,
      BatchRowFilter.posted => rows.where((r) => r.outcome.isPosted).toList(growable: false),
      BatchRowFilter.unaccepted => rows.where((r) => r.outcome.isUnaccepted).toList(growable: false),
      BatchRowFilter.refused => rows.where((r) => r.outcome.isRefused).toList(growable: false),
      BatchRowFilter.open =>
        rows.where((r) => r.outcome.kind == BatchRowOutcomeKind.open).toList(growable: false),
    };
  }

  PostingBatchRow? get focusedRow {
    if (focusedTxId.isEmpty || batchRecord == null) return null;
    for (final r in batchRecord!.rows) {
      if (r.txId == focusedTxId) return r;
    }
    return null;
  }

  bool get hasConfirmableList =>
      (pendingConfirmedItems.isNotEmpty &&
          pendingConfirmedDigest.isNotEmpty &&
          pendingQueueIntentKey.isNotEmpty) ||
      (batchRecord != null &&
          batchRecord!.rows.isNotEmpty &&
          batchRecord!.queueIntentKey.isNotEmpty &&
          batchRecord!.confirmedDigest.isNotEmpty &&
          (batchRecord!.openCount > 0 || batchRecord!.stoppedReason != null));

  bool get canExecuteBatchPost =>
      !busy &&
      !accessDenied &&
      !incompatibleReadOnly &&
      !compatibility.blocksWrite &&
      canPostForRole &&
      postingEnabled &&
      hasConfirmableList;

  /// Read-only load of a posting queue composition for initial confirmed posting
  /// or explicit corrective reconfirmation after a refusal (e.g. `period_closed` in Z146).
  Future<void> loadQueueForConfirmation(
    BulkDecisionDataSource queueSource, {
    required String queueIntentKey,
    String? priorBatchIntentKey,
    bool allowReconfirm = false,
    VoidCallback? onChanged,
  }) async {
    final trimmedKey = queueIntentKey.trim();
    if (trimmedKey.isEmpty) {
      errorCode = 'aifina.idempotency.key_missing';
      errorMessage = 'Укажите ключ очереди проведения.';
      onChanged?.call();
      return;
    }
    final epoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    consentMismatchRejected = false;
    onChanged?.call();
    try {
      final queue = await queueSource.readPostingQueueStatus(
        orgId: orgId,
        intentKey: trimmedKey,
      );
      if (epoch != _scopeEpoch) return;
      final items = confirmedItemsFromQueue(queue);
      final digest = computeQueueBatchDigest(
        orgId: orgId,
        queueIntentKey: queue.intentKey,
        items: items,
      );
      if (!allowReconfirm &&
          confirmedDigestForCurrentList.isNotEmpty &&
          confirmedDigestForCurrentList != digest) {
        consentMismatchRejected = true;
        errorCode = 'aifina.bank.digest_mismatch';
        errorMessage =
            'Нельзя перенести прежнее согласие на другой список документов. Используйте явное новое подтверждение.';
        return;
      }
      accessDenied = false;
      pendingQueueRecord = queue;
      pendingQueueIntentKey = queue.intentKey;
      pendingConfirmedItems = items;
      pendingConfirmedDigest = digest;
      if (allowReconfirm) {
        final explicitPrior = priorBatchIntentKey?.trim() ?? '';
        final fallbackPrior =
            (batchRecord != null && batchRecord!.refusedCount > 0) ? batchRecord!.intentKey : '';
        final resolvedPrior = explicitPrior.isNotEmpty ? explicitPrior : fallbackPrior;
        pendingPriorBatchIntentKey = resolvedPrior.isNotEmpty ? resolvedPrior : null;
        confirmedDigestForCurrentList = digest;
        explicitReconfirmationReady = true;
        pendingBatchIntentKey = '';
        pendingUnknownOutcome = false;
      } else {
        pendingPriorBatchIntentKey =
            (priorBatchIntentKey?.trim().isNotEmpty ?? false) ? priorBatchIntentKey!.trim() : null;
        explicitReconfirmationReady = false;
        confirmedDigestForCurrentList = digest;
      }
      if (queue.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = queue.lastConfirmedVersion;
      }
    } on ProblemDetails catch (e) {
      if (epoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        _handleAuthRevoked(e);
      } else if (!_handleVersionIncompatible(e)) {
        errorCode = e.code;
        errorMessage = e.detail;
      }
    } catch (e) {
      if (epoch != _scopeEpoch) return;
      errorMessage = e.toString();
    } finally {
      if (epoch == _scopeEpoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  void setFilter(BatchRowFilter filter, {VoidCallback? onChanged}) {
    activeFilter = filter;
    onChanged?.call();
  }

  void focusRow(String txId, {VoidCallback? onChanged}) {
    focusedTxId = txId;
    onChanged?.call();
  }

  void clearFocus({VoidCallback? onChanged}) {
    focusedTxId = '';
    onChanged?.call();
  }

  /// Read-only history lookup (NEVER executes posting or mutates ledger).
  Future<void> readHistory(
    BatchPostingDataSource source, {
    required String intentKey,
    VoidCallback? onChanged,
  }) async {
    final epoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final rec = await source.readBatchStatus(orgId: orgId, intentKey: intentKey);
      if (epoch != _scopeEpoch) return;
      accessDenied = false;
      batchRecord = rec;
      lastBatchIntentKey = rec.intentKey;
      confirmedDigestForCurrentList = rec.confirmedDigest;
      historyReadOnlyLoaded = true;
      pendingUnknownOutcome = rec.openCount > 0 || rec.stoppedReason != null;
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      if (rec.openCount == 0 && rec.refusedCount == 0 && rec.stoppedReason == null) {
        pendingBatchIntentKey = '';
      }
    } on ProblemDetails catch (e) {
      if (epoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        _handleAuthRevoked(e);
      } else if (!_handleVersionIncompatible(e)) {
        errorCode = e.code;
        errorMessage = e.detail;
      }
    } catch (e) {
      if (epoch != _scopeEpoch) return;
      errorMessage = e.toString();
    } finally {
      if (epoch == _scopeEpoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  /// Execute or resume a separately confirmed batch posting run.
  /// Rejects transferring consent (`expectedDigest`) to a different document list.
  Future<void> postConfirmedBatch(
    BatchPostingDataSource source, {
    required String queueIntentKey,
    required List<ConfirmedQueueItem> confirmedItems,
    required String confirmedDigest,
    String? priorBatchIntentKey,
    String? intentKey,
    bool? postingEnabledOverride,
    int? postedAtMs,
    VoidCallback? onChanged,
  }) async {
    final effectiveEnabled = postingEnabledOverride ?? postingEnabled;
    if (!effectiveEnabled) {
      errorCode = 'aifina.bank.posting_batch_disabled';
      errorMessage =
          'Массовая команда проведения отключена (режим возврата). Ссылки на принятые группы сохранены.';
      onChanged?.call();
      return;
    }
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      onChanged?.call();
      return;
    }
    if (!canPostForRole) {
      errorCode = 'aifina.auth.forbidden';
      errorMessage = 'Нет отдельного права проведения (doc.primary.post).';
      onChanged?.call();
      return;
    }
    if (confirmedDigestForCurrentList.isNotEmpty &&
        confirmedDigestForCurrentList != confirmedDigest) {
      consentMismatchRejected = true;
      errorCode = 'aifina.bank.digest_mismatch';
      errorMessage = 'Нельзя перенести согласие на другой список документов.';
      onChanged?.call();
      return;
    }
    final epoch = _scopeEpoch;
    final resumeExisting = intentKey == null &&
        priorBatchIntentKey == null &&
        pendingBatchIntentKey.isEmpty &&
        batchRecord != null &&
        batchRecord!.confirmedDigest == confirmedDigest &&
        (batchRecord!.openCount > 0 || batchRecord!.stoppedReason != null);
    final key = intentKey ??
        (resumeExisting
            ? batchRecord!.intentKey
            : (pendingUnknownOutcome && pendingBatchIntentKey.isNotEmpty
                ? pendingBatchIntentKey
                : _nextKey()));
    pendingBatchIntentKey = key;
    busy = true;
    consentMismatchRejected = false;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final rec = await source.postConfirmedBatch(
        orgId: orgId,
        intentKey: key,
        queueIntentKey: queueIntentKey,
        priorBatchIntentKey: priorBatchIntentKey,
        confirmedItems: confirmedItems,
        confirmedDigest: confirmedDigest,
        postingEnabled: effectiveEnabled,
        postedAtMs: postedAtMs ?? DateTime.now().toUtc().millisecondsSinceEpoch,
      );
      if (epoch != _scopeEpoch) return;
      batchRecord = rec;
      lastBatchIntentKey = rec.intentKey;
      confirmedDigestForCurrentList = rec.confirmedDigest;
      pendingUnknownOutcome = rec.openCount > 0 || rec.stoppedReason != null;
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      if (!pendingUnknownOutcome) {
        pendingBatchIntentKey = '';
        pendingQueueRecord = null;
        pendingConfirmedItems = const <ConfirmedQueueItem>[];
        pendingConfirmedDigest = '';
        pendingPriorBatchIntentKey = null;
        explicitReconfirmationReady = false;
      }
    } on ProblemDetails catch (e) {
      if (epoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        _handleAuthRevoked(e);
      } else if (_handleVersionIncompatible(e)) {
        // Keep journal/previously confirmed groups intact in read-only mode (Z155).
      } else if (_isUnknownOutcome(e)) {
        pendingUnknownOutcome = true;
        errorCode = e.code;
        errorMessage =
            'Ответ потерян. Ключ попытки сохранён: $key. Запросите журнал и восстановите остаток.';
      } else if (_isConsentOrTamperConflict(e)) {
        consentMismatchRejected = true;
        errorCode = e.code;
        errorMessage = e.detail;
      } else {
        errorCode = e.code;
        errorMessage = e.detail;
      }
    } catch (e) {
      if (epoch != _scopeEpoch) return;
      pendingUnknownOutcome = true;
      errorMessage = 'Ответ потерян. Ключ попытки сохранён: $key.';
    } finally {
      if (epoch == _scopeEpoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }
}
