/// Thin state controller for B56a bulk statement decision review, drift gating,
/// acceptance recovery, and separate posting-queue handoff.
///
/// Lives outside disposable widgets (inside shell state) so window resize,
/// narrow-screen navigation, and drawer collapses preserve selection, drift state,
/// `pendingAcceptIntentKey`, `pendingQueueIntentKey`, and `focusedTxId`.
///
/// Zero business logic: confirmation never creates drafts, posts documents,
/// or initiates bank transfers. Queue handoff requires explicit `canQueueForRole`.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import '../transport/client_version_compat.dart';
import 'bank_history_models.dart' show BankDisputeStatus, BankHistoryMovement;
import 'bulk_decision_http_source.dart';
import 'bulk_decision_models.dart';

export '../transport/client_version_compat.dart';
export 'bulk_decision_http_source.dart';
export 'bulk_decision_models.dart';

/// Maps loaded statement movements into server-checked proposal inputs.
///
/// Zero classification logic: the Rust backend (`selection_review.rs`)
/// authoritatively computes eligibility, canonical ordering, totals, and digest.
List<BulkRowProposal> buildBulkProposalsFromMovements(
  List<BankHistoryMovement> movements,
) =>
    movements
        .map((m) {
          final hasOpenDispute =
              m.disputeId != null && m.disputeStatus == BankDisputeStatus.open;
          final article = m.latestArticle;
          final code = article?.articleCode.trim() ?? '';
          if (hasOpenDispute) {
            return BulkRowProposal(
              txId: m.id,
              rowVersion: m.version,
              exclusionReason: 'dispute_open',
              currencyCode: m.amount.currency,
            );
          }
          if (article != null && code.isNotEmpty) {
            if (!article.confirmedByCore) {
              return BulkRowProposal(
                txId: m.id,
                rowVersion: m.version,
                proposedArticle: code,
                suggestionKey: 'art_${m.id}_v${article.version}',
                ambiguous: true,
                exclusionReason: 'unconfirmed_proposal',
                currencyCode: m.amount.currency,
              );
            }
            return BulkRowProposal(
              txId: m.id,
              rowVersion: m.version,
              proposedArticle: code,
              suggestionKey: 'art_${m.id}_v${article.version}',
              currencyCode: m.amount.currency,
            );
          }
          return BulkRowProposal(
            txId: m.id,
            rowVersion: m.version,
            ambiguous: true,
            exclusionReason: 'requires_review',
            currencyCode: m.amount.currency,
          );
        })
        .toList(growable: false);

enum BulkDecisionSubView {
  proposals,
  exclusions,
  history,
}

final class BulkDecisionController {
  String orgId = '';
  String activeRole = '';
  int policyEpoch = 0;
  String clientVersion = '1.0';
  ClientCompatibilityDecision compatibility = evaluateClientVersionCompatibility('1.0');
  bool incompatibleReadOnly = false;
  String? compatibilityPrompt;
  bool canDecideForRole = false;
  bool canQueueForRole = false;
  int _scopeEpoch = 0;
  int _seq = 0;

  bool busy = false;
  bool accessDenied = false;
  bool pendingAcceptUnknownOutcome = false;
  bool pendingQueueUnknownOutcome = false;
  bool driftBlocksConfirmation = false;
  bool explicitlyReselectedUnchanged = false;
  bool tamperRejected = false;
  bool historyRestoredReadOnly = false;

  String pendingAcceptIntentKey = '';
  String pendingQueueIntentKey = '';
  String lastAcceptIntentKey = '';
  String lastQueueIntentKey = '';
  int lastConfirmedVersion = 0;
  String errorCode = '';
  String errorMessage = '';
  String contactHint = '';
  String focusedTxId = '';
  BulkDecisionSubView activeView = BulkDecisionSubView.proposals;

  SelectionReviewSnapshot? snapshot;
  ReviewComparisonReport? comparison;
  SelectionAcceptRecord? acceptRecord;
  PostingQueueRecord? queueRecord;
  List<BulkRowProposal> currentProposals = const <BulkRowProposal>[];
  final Set<String> selectedTxIds = <String>{};
  final Set<String> acceptedTxIdsAccumulated = <String>{};
  final List<String> acceptIntentKeysHistory = <String>[];

  PrimaryDocHandoffStore? _snapshotStore;
  bool _snapshotRestoredForOrg = false;

  void attachSnapshotStore(PrimaryDocHandoffStore? store) {
    _snapshotStore = store;
    if (store != null && !_snapshotRestoredForOrg && orgId.isNotEmpty) {
      restoreFromStore();
    }
  }

  void persistSnapshot() {
    final store = _snapshotStore;
    if (store == null || orgId.isEmpty) return;
    try {
      store.write(
        jsonEncode(
          BulkDecisionRestoreState(
            orgId: orgId,
            reviewId: snapshot?.reviewId ?? '',
            acceptIntentKey: lastAcceptIntentKey.isNotEmpty
                ? lastAcceptIntentKey
                : pendingAcceptIntentKey,
            queueIntentKey: lastQueueIntentKey.isNotEmpty
                ? lastQueueIntentKey
                : pendingQueueIntentKey,
            focusedTxId: focusedTxId,
            lastConfirmedVersion: lastConfirmedVersion,
          ).toJson(),
        ),
      );
    } catch (_) {
      // Never block UI state updates on optional snapshot storage errors.
    }
  }

  bool restoreFromStore() {
    final store = _snapshotStore;
    if (store == null || orgId.isEmpty) return false;
    try {
      final raw = store.read();
      if (raw == null || raw.trim().isEmpty) return false;
      final decoded = jsonDecode(raw);
      if (decoded is! Map<Object?, Object?>) return false;
      final state = BulkDecisionRestoreState.fromJson(
        decoded.map((k, v) => MapEntry(k.toString(), v)),
      );
      if (state.orgId != orgId) return false;
      lastAcceptIntentKey = state.acceptIntentKey;
      lastQueueIntentKey = state.queueIntentKey;
      focusedTxId = state.focusedTxId;
      if (state.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = state.lastConfirmedVersion;
      }
      _snapshotRestoredForOrg = true;
      return true;
    } catch (_) {
      return false;
    }
  }

  bool _isAuthFailure(Object e) =>
      e is ProblemDetails && (e.status == 401 || e.status == 403 || e.code.startsWith('aifina.auth.'));

  bool _isUnknownOutcome(Object e) =>
      e is TimeoutException ||
      e is IOException ||
      (e is ProblemDetails &&
          !_isAuthFailure(e) &&
          (e.retryable || e.status == 0 || e.status == 408 || e.status == 429 || e.status >= 500));

  bool _isTamperOrConflict(Object e) =>
      e is ProblemDetails &&
      (e.status == 409 &&
          (e.code == 'aifina.bank.document_link_conflict' ||
              e.code == 'aifina.idempotency.payload_mismatch' ||
              e.code == 'aifina.bank.selection_attach_forbidden' ||
              e.code == 'aifina.bank.selection_snapshot_mismatch'));

  String _nextKey(String prefix) {
    _seq++;
    return '${prefix}_${_seq}_${DateTime.now().toUtc().millisecondsSinceEpoch}';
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

  /// Bind organization, active role, and separate permissions.
  /// Any change in org/role/epoch drop immediately scrubs foreign selection (Z147).
  void bindContext({
    required String orgId,
    required String role,
    required int policyEpoch,
    required bool canDecideForRole,
    required bool canQueueForRole,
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
    this.canDecideForRole = canDecideForRole && role != 'readonly_auditor' && !incompatibleReadOnly;
    this.canQueueForRole = canQueueForRole && role != 'readonly_auditor' && !incompatibleReadOnly;
    if (orgChanged) {
      _snapshotRestoredForOrg = false;
      _scrubForeignState(clearAttemptKeys: true);
    } else if (roleChanged || epochRegressed) {
      _scrubForeignState(clearAttemptKeys: false);
    }
  }

  void _scrubForeignState({required bool clearAttemptKeys}) {
    _scopeEpoch++;
    busy = false;
    snapshot = null;
    comparison = null;
    acceptRecord = null;
    queueRecord = null;
    currentProposals = const <BulkRowProposal>[];
    selectedTxIds.clear();
    acceptedTxIdsAccumulated.clear();
    if (clearAttemptKeys) {
      acceptIntentKeysHistory.clear();
      pendingAcceptIntentKey = '';
      pendingQueueIntentKey = '';
      lastAcceptIntentKey = '';
      lastQueueIntentKey = '';
      pendingAcceptUnknownOutcome = false;
      pendingQueueUnknownOutcome = false;
      lastConfirmedVersion = 0;
    }
    driftBlocksConfirmation = false;
    explicitlyReselectedUnchanged = false;
    focusedTxId = '';
    errorCode = '';
    errorMessage = '';
  }

  void _handleAuthRevoked(ProblemDetails e) {
    _scrubForeignState(clearAttemptKeys: false);
    accessDenied = true;
    errorCode = e.code;
    errorMessage = 'Доступ отозван или изменён состав прав. Чужой состав скрыт.';
    contactHint = e.traceId.isNotEmpty
        ? 'Обратитесь к администратору (код обращения: ${e.traceId}).'
        : 'Обратитесь к администратору для повторного допуска.';
  }

  /// Exact per-currency totals for currently selected candidates (`BigInt`, zero float).
  Map<String, CurrencyBucketTotals> get selectedTotalsByCurrency =>
      _bucketCandidates(
        (snapshot?.candidates ?? const <SnapshotCandidate>[])
            .where((c) => selectedTxIds.contains(c.txId)),
      );

  /// Exact per-currency totals for candidates currently unchecked by user.
  Map<String, CurrencyBucketTotals> get unselectedTotalsByCurrency =>
      _bucketCandidates(
        (snapshot?.candidates ?? const <SnapshotCandidate>[])
            .where((c) => !selectedTxIds.contains(c.txId)),
      );

  /// Exact per-currency totals for excluded rows (`SnapshotExclusion`).
  Map<String, CurrencyBucketTotals> get excludedTotalsByCurrency {
    final excls = snapshot?.exclusions ?? acceptRecord?.originalExclusions ?? const <SnapshotExclusion>[];
    final counts = <String, int>{};
    final out = <String, BigInt>{};
    final inc = <String, BigInt>{};
    for (final e in excls) {
      counts[e.currency] = (counts[e.currency] ?? 0) + 1;
      if (e.isCredit) {
        inc[e.currency] = (inc[e.currency] ?? BigInt.zero) + e.amountBigInt;
      } else {
        out[e.currency] = (out[e.currency] ?? BigInt.zero) + e.amountBigInt;
      }
    }
    return {
      for (final ccy in counts.keys)
        ccy: CurrencyBucketTotals(
          currency: ccy,
          count: counts[ccy] ?? 0,
          outflowMinor: (out[ccy] ?? BigInt.zero).toString(),
          inflowMinor: (inc[ccy] ?? BigInt.zero).toString(),
        ),
    };
  }

  Map<String, CurrencyBucketTotals> _bucketCandidates(Iterable<SnapshotCandidate> items) {
    final counts = <String, int>{};
    final out = <String, BigInt>{};
    final inc = <String, BigInt>{};
    for (final c in items) {
      counts[c.currency] = (counts[c.currency] ?? 0) + 1;
      if (c.isCredit) {
        inc[c.currency] = (inc[c.currency] ?? BigInt.zero) + c.amountBigInt;
      } else {
        out[c.currency] = (out[c.currency] ?? BigInt.zero) + c.amountBigInt;
      }
    }
    return {
      for (final ccy in counts.keys)
        ccy: CurrencyBucketTotals(
          currency: ccy,
          count: counts[ccy] ?? 0,
          outflowMinor: (out[ccy] ?? BigInt.zero).toString(),
          inflowMinor: (inc[ccy] ?? BigInt.zero).toString(),
        ),
    };
  }

  int get totalStatementRows =>
      (snapshot?.candidates.length ?? 0) + (snapshot?.exclusions.length ?? 0);

  bool get canSubmitConfirmation =>
      !busy &&
      !accessDenied &&
      canDecideForRole &&
      snapshot != null &&
      selectedTxIds.isNotEmpty &&
      (!driftBlocksConfirmation || explicitlyReselectedUnchanged);

  bool get canEnqueueToPostingQueue =>
      !busy &&
      !accessDenied &&
      canQueueForRole &&
      (acceptIntentKeysHistory.isNotEmpty || lastAcceptIntentKey.isNotEmpty);

  /// Human-readable status explanation for any row in the statement.
  String explainRowStatus(String txId) {
    if (queueRecord != null) {
      for (final q in queueRecord!.items) {
        if (q.txId == txId) {
          if (q.status == PostingQueueItemStatus.linked && q.draftId != null) {
            return 'В очереди проведения: черновик ${q.draftId} (не проведён)';
          }
          return 'Ожидает передачи в очередь${q.reason != null ? ": ${q.reason}" : ""}';
        }
      }
    }
    if (acceptRecord != null) {
      for (final a in acceptRecord!.items) {
        if (a.txId == txId) {
          return a.reason != null ? '${a.outcome.label} (${a.reason})' : a.outcome.label;
        }
      }
    }
    if (comparison != null) {
      for (final d in comparison!.drifted) {
        if (d.txId == txId) return 'Изменена (${d.reason}) — требуется новый просмотр';
      }
    }
    final excls = snapshot?.exclusions ?? const <SnapshotExclusion>[];
    for (final e in excls) {
      if (e.txId == txId) return 'Вне отбора: ${e.reason}';
    }
    if (selectedTxIds.contains(txId)) return 'Выбрана для подтверждения';
    return 'Снята с выбора пользователем';
  }

  void setSubView(BulkDecisionSubView view, {VoidCallback? onChanged}) {
    activeView = view;
    onChanged?.call();
  }

  void focusRow(String txId, {VoidCallback? onChanged}) {
    focusedTxId = txId;
    persistSnapshot();
    onChanged?.call();
  }

  void clearFocus({VoidCallback? onChanged}) {
    focusedTxId = '';
    persistSnapshot();
    onChanged?.call();
  }

  /// Toggle a single candidate selection and recalculate exact counts/totals immediately.
  void toggleCandidate(String txId, {VoidCallback? onChanged}) {
    if (snapshot == null || accessDenied) return;
    final inSnapshot = snapshot!.candidates.any((c) => c.txId == txId);
    if (!inSnapshot) {
      tamperRejected = true;
      errorCode = 'aifina.bank.selection_attach_forbidden';
      errorMessage = 'Нельзя добавить строку вне исходного снимка.';
      onChanged?.call();
      return;
    }
    if (driftBlocksConfirmation) {
      // If user toggles a drifted row back on, block until unchanged rows are explicitly re-selected.
      final isDrifted = comparison?.drifted.any((d) => d.txId == txId) ?? false;
      if (isDrifted && !selectedTxIds.contains(txId)) {
        errorCode = 'aifina.bank.drifted_row_blocked';
        errorMessage = 'Изменённая строка требует нового просмотра и отдельного решения.';
        onChanged?.call();
        return;
      }
    }
    if (selectedTxIds.contains(txId)) {
      selectedTxIds.remove(txId);
    } else {
      selectedTxIds.add(txId);
    }
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
  }

  /// Explicitly re-select ONLY unchanged rows after drift comparison (Z144).
  void explicitlyReselectUnchanged({VoidCallback? onChanged}) {
    final cmp = comparison;
    if (cmp == null || accessDenied) return;
    selectedTxIds
      ..clear()
      ..addAll(cmp.unchanged.map((c) => c.txId));
    explicitlyReselectedUnchanged = true;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
  }

  /// Update local current proposals (e.g. from another session refresh) before compare.
  void updateCurrentProposals(List<BulkRowProposal> next, {VoidCallback? onChanged}) {
    currentProposals = List<BulkRowProposal>.unmodifiable(next);
    onChanged?.call();
  }

  /// Create an immutable review snapshot (zero drafts, zero postings, zero transfers).
  Future<void> createReview(
    BulkDecisionDataSource source, {
    required String connectionId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    required String criterion,
    required List<BulkRowProposal> proposals,
    String? intentKey,
    int? createdAtMs,
    VoidCallback? onChanged,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      onChanged?.call();
      return;
    }
    final epoch = _scopeEpoch;
    final key = intentKey ?? _nextKey('rev');
    busy = true;
    accessDenied = false;
    tamperRejected = false;
    errorCode = '';
    errorMessage = '';
    currentProposals = List<BulkRowProposal>.unmodifiable(proposals);
    onChanged?.call();
    try {
      final snap = await source.createReview(
        orgId: orgId,
        connectionId: connectionId,
        accountId: accountId,
        periodStart: periodStart,
        periodEnd: periodEnd,
        criterion: criterion,
        intentKey: key,
        proposals: proposals,
        createdAtMs: createdAtMs ?? DateTime.now().toUtc().millisecondsSinceEpoch,
      );
      if (epoch != _scopeEpoch) return;
      snapshot = snap;
      comparison = null;
      driftBlocksConfirmation = false;
      explicitlyReselectedUnchanged = false;
      historyRestoredReadOnly = false;
      selectedTxIds
        ..clear()
        ..addAll(snap.candidates.map((c) => c.txId));
      lastConfirmedVersion = snap.version > lastConfirmedVersion ? snap.version : lastConfirmedVersion;
      persistSnapshot();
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

  /// Compare the active snapshot against current proposals/DB state.
  /// Detects drift and blocks old confirmation until user explicitly re-selects unchanged rows.
  Future<void> compareCurrent(
    BulkDecisionDataSource source, {
    List<BulkRowProposal>? overrideProposals,
    VoidCallback? onChanged,
  }) async {
    final snap = snapshot;
    if (snap == null) return;
    final epoch = _scopeEpoch;
    final props = overrideProposals ?? currentProposals;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final report = await source.compareReview(
        orgId: orgId,
        reviewId: snap.reviewId,
        currentProposals: props,
      );
      if (epoch != _scopeEpoch) return;
      if (overrideProposals != null) {
        currentProposals = List<BulkRowProposal>.unmodifiable(overrideProposals);
      }
      comparison = report;
      if (!report.snapshotDigestMatches || report.drifted.isNotEmpty) {
        driftBlocksConfirmation = true;
        explicitlyReselectedUnchanged = false;
      } else {
        driftBlocksConfirmation = false;
        explicitlyReselectedUnchanged = true;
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

  /// Confirm explicitly selected unchanged rows (zero drafts, zero postings, zero transfers).
  Future<void> confirmSelection(
    BulkDecisionDataSource source, {
    String? intentKey,
    bool? batchEnabled,
    int? decidedAtMs,
    VoidCallback? onChanged,
  }) async {
    final snap = snapshot;
    if (snap == null) return;
    if (driftBlocksConfirmation && !explicitlyReselectedUnchanged) {
      errorCode = 'aifina.bank.stale_confirmation_blocked';
      errorMessage =
          'Старое подтверждение запрещено после изменения строки. Явно выберите неизменные строки заново.';
      onChanged?.call();
      return;
    }
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      onChanged?.call();
      return;
    }
    if (!canDecideForRole) {
      errorCode = 'aifina.auth.forbidden';
      errorMessage = 'Недостаточно прав для подтверждения предложений.';
      onChanged?.call();
      return;
    }
    final epoch = _scopeEpoch;
    final key = intentKey ??
        (pendingAcceptUnknownOutcome && pendingAcceptIntentKey.isNotEmpty
            ? pendingAcceptIntentKey
            : _nextKey('acc'));
    pendingAcceptIntentKey = key;
    busy = true;
    tamperRejected = false;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final sortedSelection = selectedTxIds.toList()..sort();
      final rec = await source.acceptSelection(
        orgId: orgId,
        reviewId: snap.reviewId,
        expectedSnapshotDigest: snap.snapshotDigest,
        intentKey: key,
        selectedTxIds: sortedSelection,
        currentProposals: currentProposals,
        batchEnabled: batchEnabled,
        decidedAtMs: decidedAtMs ?? DateTime.now().toUtc().millisecondsSinceEpoch,
      );
      if (epoch != _scopeEpoch) return;
      pendingAcceptUnknownOutcome = false;
      acceptRecord = rec;
      lastAcceptIntentKey = rec.intentKey;
      if (!acceptIntentKeysHistory.contains(rec.intentKey)) {
        acceptIntentKeysHistory.add(rec.intentKey);
      }
      for (final item in rec.items) {
        if (item.outcome == SelectionRowOutcome.accepted) {
          acceptedTxIdsAccumulated.add(item.txId);
        }
      }
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      persistSnapshot();
    } on ProblemDetails catch (e) {
      if (epoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        _handleAuthRevoked(e);
      } else if (_handleVersionIncompatible(e)) {
        // Keep journal/previously confirmed effects intact in read-only mode (Z155).
      } else if (_isUnknownOutcome(e)) {
        pendingAcceptUnknownOutcome = true;
        errorCode = e.code;
        errorMessage = 'Ответ потерян. Ключ попытки сохранён: $key. Повторите сверку.';
      } else if (_isTamperOrConflict(e)) {
        tamperRejected = true;
        errorCode = e.code;
        errorMessage = e.detail;
      } else {
        errorCode = e.code;
        errorMessage = e.detail;
      }
    } catch (e) {
      if (epoch != _scopeEpoch) return;
      pendingAcceptUnknownOutcome = true;
      errorMessage = 'Ответ потерян. Ключ попытки сохранён: $key.';
    } finally {
      if (epoch == _scopeEpoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  /// Restore durable acceptance decision from history (read-only query, Z145/Z147).
  Future<void> restoreAcceptFromHistory(
    BulkDecisionDataSource source, {
    required String intentKey,
    VoidCallback? onChanged,
  }) async {
    final epoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final rec = await source.readAcceptStatus(orgId: orgId, intentKey: intentKey);
      if (epoch != _scopeEpoch) return;
      accessDenied = false;
      acceptRecord = rec;
      lastAcceptIntentKey = rec.intentKey;
      historyRestoredReadOnly = true;
      if (!acceptIntentKeysHistory.contains(rec.intentKey)) {
        acceptIntentKeysHistory.add(rec.intentKey);
      }
      for (final item in rec.items) {
        if (item.outcome == SelectionRowOutcome.accepted) {
          acceptedTxIdsAccumulated.add(item.txId);
        }
      }
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      pendingAcceptUnknownOutcome = false;
      persistSnapshot();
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

  /// Hand off accepted decisions to the posting queue (requires separate `canQueueForRole`).
  /// Reuses `pendingQueueIntentKey` on retry after interruption so only missing drafts are added.
  Future<void> handoffToPostingQueue(
    BulkDecisionDataSource source, {
    List<String>? acceptIntentKeys,
    List<String>? selectedTxIds,
    Map<String, String>? expectedDraftIds,
    String? intentKey,
    bool? queueEnabled,
    int? queuedAtMs,
    VoidCallback? onChanged,
  }) async {
    if (incompatibleReadOnly || compatibility.blocksWrite) {
      errorCode = 'aifina.contract.incompatible_version';
      errorMessage = compatibilityPrompt ?? kIncompatibleClientVersionPrompt;
      onChanged?.call();
      return;
    }
    if (!canQueueForRole) {
      errorCode = 'aifina.auth.forbidden';
      errorMessage = 'Нет отдельного права на передачу принятых строк в очередь проведения.';
      onChanged?.call();
      return;
    }
    final keys = acceptIntentKeys ??
        (acceptIntentKeysHistory.isNotEmpty
            ? List<String>.unmodifiable(acceptIntentKeysHistory)
            : (lastAcceptIntentKey.isNotEmpty ? <String>[lastAcceptIntentKey] : const <String>[]));
    if (keys.isEmpty) {
      errorCode = 'aifina.bank.missing_accept_intent';
      errorMessage = 'Нет подтверждённых решений для передачи в очередь.';
      onChanged?.call();
      return;
    }
    final epoch = _scopeEpoch;
    final key = intentKey ??
        (pendingQueueUnknownOutcome && pendingQueueIntentKey.isNotEmpty
            ? pendingQueueIntentKey
            : _nextKey('queue'));
    pendingQueueIntentKey = key;
    busy = true;
    tamperRejected = false;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final rec = await source.enqueuePostingQueue(
        orgId: orgId,
        intentKey: key,
        acceptIntentKeys: keys,
        selectedTxIds: selectedTxIds,
        expectedDraftIds: expectedDraftIds,
        queueEnabled: queueEnabled,
        queuedAtMs: queuedAtMs ?? DateTime.now().toUtc().millisecondsSinceEpoch,
      );
      if (epoch != _scopeEpoch) return;
      queueRecord = rec;
      lastQueueIntentKey = rec.intentKey;
      pendingQueueUnknownOutcome = rec.stoppedReason != null || rec.openCount > 0;
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      persistSnapshot();
    } on ProblemDetails catch (e) {
      if (epoch != _scopeEpoch) return;
      if (_isAuthFailure(e)) {
        _handleAuthRevoked(e);
      } else if (_handleVersionIncompatible(e)) {
        // Keep journal/previously confirmed effects intact in read-only mode (Z155).
      } else if (_isUnknownOutcome(e)) {
        pendingQueueUnknownOutcome = true;
        errorCode = e.code;
        errorMessage =
            'Передача прервана. Ключ попытки сохранён: $key. Повтор доведёт только недостающие черновики.';
      } else if (_isTamperOrConflict(e)) {
        tamperRejected = true;
        errorCode = e.code;
        errorMessage = e.detail;
      } else {
        errorCode = e.code;
        errorMessage = e.detail;
      }
    } catch (e) {
      if (epoch != _scopeEpoch) return;
      pendingQueueUnknownOutcome = true;
      errorMessage = 'Передача прервана. Ключ попытки сохранён: $key.';
    } finally {
      if (epoch == _scopeEpoch) {
        busy = false;
        onChanged?.call();
      }
    }
  }

  /// Read durable posting queue status without mutating drafts or posting documents.
  Future<void> rereadPostingQueue(
    BulkDecisionDataSource source, {
    required String intentKey,
    VoidCallback? onChanged,
  }) async {
    final epoch = _scopeEpoch;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged?.call();
    try {
      final rec = await source.readPostingQueueStatus(orgId: orgId, intentKey: intentKey);
      if (epoch != _scopeEpoch) return;
      accessDenied = false;
      queueRecord = rec;
      lastQueueIntentKey = rec.intentKey;
      pendingQueueUnknownOutcome = rec.stoppedReason != null || rec.openCount > 0;
      if (rec.lastConfirmedVersion > lastConfirmedVersion) {
        lastConfirmedVersion = rec.lastConfirmedVersion;
      }
      persistSnapshot();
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
}
