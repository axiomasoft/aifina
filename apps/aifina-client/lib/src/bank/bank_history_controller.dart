/// Thin state controller for B35a bank statement history, exceptions, FX valuation,
/// two-device conflict diff, scope isolation, and restart focus restoration.
///
/// Lives outside disposable widgets (inside `_Shell` state) so window resize, drawer
/// collapse, and navigation preserve `pendingProposal`, `pendingDisputeIntentKey`,
/// `attemptKeySearch`, and `focusedTxId`.
library;

import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'bank_history_models.dart';
import 'bank_statement_import_models.dart';

export 'bank_history_models.dart';

/// Sub-view inside `Выписки → История`.
enum BankHistoryTab {
  movements,
  exceptions,
}

final class BankHistoryController {
  String orgId = '';
  String activeRole = '';
  bool allowHistoryEditing = true;
  int scopeEpoch = 0;
  int _loadEpoch = 0;
  int _seq = 0;

  String accountId = '';
  String bookingDate = '2026-12-21';
  String periodStart = '2026-12-21';
  String periodEnd = '2026-12-21';
  String attemptKeySearch = '';

  BankHistoryTab activeTab = BankHistoryTab.movements;
  bool loading = false;
  bool accessDenied = false;
  bool periodClosed = false;
  bool pendingUnknownOutcome = false;
  bool disputedDaysOpen = false;
  bool conflictVisible = false;

  String pendingDisputeIntentKey = '';
  String errorCode = '';
  String errorMessage = '';
  String contactHint = '';
  int snapshotVersion = 0;
  int lastConfirmedVersion = 0;
  int totalMatching = 0;
  int addedCount = 0;
  int duplicateCount = 0;
  int pendingCount = 0;
  int rejectedCount = 0;
  String? nextCursor;
  bool hasMore = false;

  List<BankHistoryMovement> items = const <BankHistoryMovement>[];
  List<BankUnprocessedItem> unprocessed = const <BankUnprocessedItem>[];
  List<BankFxRateQuote> fxQuotes = const <BankFxRateQuote>[];
  String focusedTxId = '';
  BankLocalProposal? pendingProposal;
  List<BankFieldDiff> conflictDiffs = const <BankFieldDiff>[];
  BankHistoryRestoreState? _savedBeforeRevocation;
  PrimaryDocHandoffStore? _snapshotStore;
  bool _snapshotRestoredForOrg = false;

  /// Attach a restart-safe persistence store reusing `PrimaryDocHandoffStore` (Z117 / Z127).
  void attachSnapshotStore(PrimaryDocHandoffStore? store) {
    _snapshotStore = store;
    if (store != null && !_snapshotRestoredForOrg && orgId.isNotEmpty) {
      restoreFromStore();
    }
  }

  /// Persist the current key-based inspector snapshot (zero PII).
  void persistSnapshot() {
    final store = _snapshotStore;
    if (store == null || orgId.isEmpty) return;
    try {
      store.write(jsonEncode(exportSnapshot().toJson()));
    } catch (_) {
      // Never block UI state updates if snapshot disk write fails.
    }
  }

  /// Restore the persisted snapshot for the active `orgId` (strictly same-org).
  bool restoreFromStore() {
    final store = _snapshotStore;
    if (store == null || orgId.isEmpty) return false;
    try {
      final raw = store.read();
      if (raw == null || raw.trim().isEmpty) return false;
      final decoded = jsonDecode(raw);
      if (decoded is! Map<Object?, Object?>) return false;
      final snap = BankHistoryRestoreState.fromJson(
        decoded.map((k, v) => MapEntry(k.toString(), v)),
      );
      if (snap.orgId != orgId) return false;
      restoreSnapshot(snap);
      _snapshotRestoredForOrg = true;
      return true;
    } catch (_) {
      return false;
    }
  }

  BankHistoryMovement? get selectedMovement {
    if (focusedTxId.isEmpty) return null;
    for (final m in items) {
      if (m.id == focusedTxId) return m;
    }
    return null;
  }

  /// Totals strictly partitioned by ISO currency code (never mixes RUB and USD).
  Map<String, BankMoney> get totalsByCurrency {
    final acc = <String, BigInt>{};
    for (final m in items) {
      if (!m.amount.isValid) continue;
      final ccy = m.amount.currency;
      acc[ccy] = (acc[ccy] ?? BigInt.zero) + m.amount.asBigInt;
    }
    return {
      for (final e in acc.entries) e.key: BankMoney(minor: e.value.toString(), currency: e.key),
    };
  }

  /// Explicit FX valuation for [movement], or `null` when no exact quote exists.
  BankFxValuation? fxValuationFor(BankHistoryMovement movement, {String targetCurrency = 'RUB'}) {
    if (movement.amount.currency == targetCurrency) return null;
    for (final q in fxQuotes) {
      if (q.fromCurrency == movement.amount.currency &&
          q.toCurrency == targetCurrency &&
          q.rateDate == movement.bookingDate) {
        final converted = q.convert(movement.amount);
        if (converted != null) {
          return BankFxValuation(
            convertedAmount: converted,
            rateDate: q.rateDate,
            source: q.source,
            rateNum: q.rateNum,
            rateDen: q.rateDen,
            rounding: q.rounding,
          );
        }
      }
    }
    return null;
  }

  String _nextKey(String prefix) {
    _seq++;
    return '$prefix-$_seq-${DateTime.now().toUtc().millisecondsSinceEpoch}';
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
    required bool allowHistoryEditing,
    int? epoch,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    final epochChanged = epoch != null && scopeEpoch != epoch;
    this.orgId = orgId;
    activeRole = role;
    this.allowHistoryEditing = allowHistoryEditing;
    if (orgChanged || roleChanged || epochChanged) {
      scopeEpoch = epoch ?? (scopeEpoch + 1);
      _loadEpoch++;
      if (orgChanged) _snapshotRestoredForOrg = false;
      _hideSensitiveData(clearRestoreState: orgChanged);
      accessDenied = false;
      errorCode = '';
      errorMessage = '';
      contactHint = '';
    }
    if (_snapshotStore != null && !_snapshotRestoredForOrg && this.orgId.isNotEmpty) {
      restoreFromStore();
    }
  }

  void _hideSensitiveData({required bool clearRestoreState}) {
    if (clearRestoreState) {
      _savedBeforeRevocation = null;
      pendingProposal = null;
      focusedTxId = '';
      attemptKeySearch = '';
      pendingDisputeIntentKey = '';
      pendingUnknownOutcome = false;
    } else if (focusedTxId.isNotEmpty || pendingProposal != null || bookingDate.isNotEmpty) {
      _savedBeforeRevocation = exportSnapshot();
    }
    items = const <BankHistoryMovement>[];
    unprocessed = const <BankUnprocessedItem>[];
    fxQuotes = const <BankFxRateQuote>[];
    conflictDiffs = const <BankFieldDiff>[];
    conflictVisible = false;
    nextCursor = null;
    hasMore = false;
    totalMatching = 0;
    loading = false;
  }

  /// Export key-based inspector snapshot for restart persistence (Z117 / Z127).
  BankHistoryRestoreState exportSnapshot() => BankHistoryRestoreState(
        orgId: orgId,
        accountId: accountId,
        bookingDate: bookingDate,
        attemptKeySearch: attemptKeySearch,
        focusedTxId: focusedTxId,
        pendingProposal: pendingProposal,
        pendingDisputeIntentKey: pendingDisputeIntentKey,
      );

  /// Restore key-based inspector snapshot after restart or re-admission (same org only!).
  void restoreSnapshot(BankHistoryRestoreState snapshot) {
    if (snapshot.orgId.isNotEmpty && orgId.isNotEmpty && snapshot.orgId != orgId) {
      return;
    }
    accountId = snapshot.accountId;
    bookingDate = snapshot.bookingDate;
    periodStart = snapshot.bookingDate;
    periodEnd = snapshot.bookingDate;
    attemptKeySearch = snapshot.attemptKeySearch;
    focusedTxId = snapshot.focusedTxId;
    pendingProposal = snapshot.pendingProposal;
    pendingDisputeIntentKey = snapshot.pendingDisputeIntentKey;
  }

  Future<void> loadMovements(
    BankHistoryDataSource? source, {
    required VoidCallback onChanged,
    bool appendPage = false,
  }) async {
    if (source == null) return;
    final reqEpoch = scopeEpoch;
    final reqLoad = ++_loadEpoch;
    final reqOrg = orgId;
    loading = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final page = await source.loadMovements(
        orgId: reqOrg,
        accountId: accountId,
        periodStart: periodStart,
        periodEnd: periodEnd,
        attemptKeySearch: attemptKeySearch,
        cursor: appendPage ? nextCursor : null,
      );
      // Drop stale or cross-org responses immediately (Z127).
      if (reqEpoch != scopeEpoch ||
          reqLoad != _loadEpoch ||
          reqOrg != orgId ||
          page.orgId != orgId) {
        return;
      }
      accessDenied = false;
      contactHint = '';
      snapshotVersion = page.snapshotVersion;
      lastConfirmedVersion = page.lastConfirmedVersion;
      totalMatching = page.totalMatching;
      nextCursor = page.nextCursor;
      hasMore = page.hasMore;
      unprocessed = page.unprocessed;
      fxQuotes = page.fxQuotes;
      addedCount = page.addedCount;
      duplicateCount = page.duplicateCount;
      pendingCount = page.pendingCount;
      rejectedCount = page.rejectedCount;
      disputedDaysOpen = page.disputedDaysOpen;
      periodClosed = page.periodClosed;
      if (appendPage) {
        final seen = <String>{for (final r in items) r.id};
        items = <BankHistoryMovement>[
          ...items,
          for (final r in page.items)
            if (seen.add(r.id)) r,
        ];
      } else {
        items = page.items;
      }
      if (_savedBeforeRevocation != null && _savedBeforeRevocation!.orgId == orgId) {
        final snap = _savedBeforeRevocation!;
        _savedBeforeRevocation = null;
        bookingDate = snap.bookingDate;
        attemptKeySearch = snap.attemptKeySearch;
        focusedTxId = snap.focusedTxId;
        pendingProposal = snap.pendingProposal;
        if (pendingProposal != null) {
          final current = selectedMovement;
          if (current != null) _computeConflictDiffs(current, pendingProposal!);
        }
      }
    } catch (e) {
      if (reqEpoch != scopeEpoch || reqLoad != _loadEpoch) return;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        _hideSensitiveData(clearRestoreState: false);
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Доступ к истории и основаниям ограничен. Данные скрыты.';
        contactHint = 'Запросите повторный допуск у администратора организации.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.history_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
    } finally {
      if (reqLoad == _loadEpoch) {
        loading = false;
        onChanged();
      }
    }
  }

  void selectRow(String txId, {required VoidCallback onChanged}) {
    focusedTxId = txId;
    final current = selectedMovement;
    if (current != null && pendingProposal != null && pendingProposal!.txId == txId) {
      _computeConflictDiffs(current, pendingProposal!);
    } else {
      conflictVisible = false;
      conflictDiffs = const <BankFieldDiff>[];
    }
    persistSnapshot();
    onChanged();
  }

  void clearSelection({required VoidCallback onChanged}) {
    focusedTxId = '';
    conflictVisible = false;
    conflictDiffs = const <BankFieldDiff>[];
    persistSnapshot();
    onChanged();
  }

  void setTab(BankHistoryTab tab, {required VoidCallback onChanged}) {
    activeTab = tab;
    onChanged();
  }

  void setAttemptKeySearch(String query, {required VoidCallback onChanged}) {
    attemptKeySearch = query;
    persistSnapshot();
    onChanged();
  }

  void setBookingDate(String date, {required VoidCallback onChanged}) {
    bookingDate = date;
    periodStart = date;
    periodEnd = date;
    persistSnapshot();
    onChanged();
  }

  /// Stage a local unsaved edit proposal separated from core confirmation (Z118).
  void stageLocalProposal({
    required BankHistoryMovement movement,
    required String proposedArticle,
    required String proposedPurpose,
    required String proposedAmountMinor,
    required VoidCallback onChanged,
  }) {
    final prop = BankLocalProposal(
      txId: movement.id,
      baseVersion: movement.version,
      proposedArticle: proposedArticle,
      proposedPurpose: proposedPurpose,
      proposedAmountMinor: proposedAmountMinor,
      currency: movement.amount.currency,
    );
    pendingProposal = prop;
    _computeConflictDiffs(movement, prop);
    persistSnapshot();
    onChanged();
  }

  void _computeConflictDiffs(BankHistoryMovement core, BankLocalProposal proposal) {
    final diffs = <BankFieldDiff>[];
    final coreArticle = core.latestArticle?.articleCode ?? '—';
    if (proposal.proposedArticle != coreArticle) {
      diffs.add(BankFieldDiff(
        fieldLabel: 'Статья',
        confirmedValue: coreArticle,
        localProposalValue: proposal.proposedArticle,
      ));
    }
    if (proposal.proposedPurpose != core.purpose) {
      diffs.add(BankFieldDiff(
        fieldLabel: 'Назначение',
        confirmedValue: core.purpose,
        localProposalValue: proposal.proposedPurpose,
      ));
    }
    if (proposal.proposedAmountMinor != core.amount.minor) {
      diffs.add(BankFieldDiff(
        fieldLabel: 'Сумма банка (${core.amount.currency})',
        confirmedValue: core.amount.minor,
        localProposalValue: proposal.proposedAmountMinor,
        immutable: true,
      ));
    }
    conflictDiffs = diffs;
    conflictVisible = diffs.isNotEmpty;
  }

  /// Save manual article revision; surfaces 409 conflict diff without overwriting bank fact.
  Future<void> saveArticleRevision(
    BankHistoryDataSource? source, {
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required VoidCallback onChanged,
  }) async {
    if (source == null || !allowHistoryEditing || periodClosed) return;
    final reqEpoch = scopeEpoch;
    final key = _nextKey('article');
    loading = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final updated = await source.saveArticleRevision(
        orgId: orgId,
        txId: txId,
        expectedVersion: expectedVersion,
        articleCode: articleCode,
        articleLabel: articleLabel,
        reason: reason,
        intentKey: key,
      );
      if (reqEpoch != scopeEpoch) return;
      _replaceItem(updated);
      lastConfirmedVersion = updated.version;
      pendingUnknownOutcome = false;
      pendingDisputeIntentKey = '';
      conflictVisible = false;
      pendingProposal = null;
    } catch (e) {
      if (reqEpoch != scopeEpoch) return;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        _hideSensitiveData(clearRestoreState: false);
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Доступ отозван при сохранении правки. Данные скрыты.';
      } else if (e is ProblemDetails && e.status == 409) {
        errorCode = e.code;
        if (e.code.contains('closed') || e.code.contains('HARD_CLOSED')) {
          periodClosed = true;
          errorMessage = 'Период закрыт — изменение статьи запрещено.';
        } else {
          errorMessage = 'Конфликт версий: другое устройство уже сохранило изменение.';
          final latest = await _safeReread(source, txId, reqEpoch);
          if (latest != null && pendingProposal != null) {
            _computeConflictDiffs(latest, pendingProposal!);
          }
        }
      } else if (_isUnknownOutcome(e)) {
        pendingUnknownOutcome = true;
        pendingDisputeIntentKey = key;
        errorMessage = 'Связь оборвана. Перечитайте подтверждённую версию по ключу.';
        persistSnapshot();
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.article_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
    } finally {
      loading = false;
      onChanged();
    }
  }

  /// Apply B26 dispute decision (`LEAVE_PENDING`, `LINK_EXISTING`, `CONFIRM_SEPARATE`).
  Future<void> decideDispute(
    BankHistoryDataSource? source, {
    required BankHistoryMovement movement,
    required String decisionKind,
    String? targetTxId,
    String? bankEvidenceRef,
    required String reason,
    required VoidCallback onChanged,
  }) async {
    if (source == null || !allowHistoryEditing || movement.disputeId == null) return;
    if (decisionKind == 'LINK_EXISTING' && (bankEvidenceRef == null || bankEvidenceRef.trim().isEmpty)) {
      errorCode = 'aifina.bank.missing_evidence';
      errorMessage = 'Для привязки повтора требуется подтверждение банка со ссылкой.';
      onChanged();
      return;
    }
    final reqEpoch = scopeEpoch;
    final key = pendingDisputeIntentKey.isNotEmpty ? pendingDisputeIntentKey : _nextKey('dispute');
    pendingDisputeIntentKey = key;
    persistSnapshot();
    loading = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final updated = await source.decideDispute(
        orgId: orgId,
        disputeId: movement.disputeId!,
        txId: movement.id,
        expectedRevision: movement.disputeRevisions.length,
        decisionKind: decisionKind,
        targetTxId: targetTxId,
        bankEvidenceRef: bankEvidenceRef,
        reason: reason,
        intentKey: key,
      );
      if (reqEpoch != scopeEpoch) return;
      _replaceItem(updated);
      lastConfirmedVersion = updated.version;
      pendingUnknownOutcome = false;
      pendingDisputeIntentKey = '';
    } catch (e) {
      if (reqEpoch != scopeEpoch) return;
      if (_isAuthFailure(e)) {
        accessDenied = true;
        _hideSensitiveData(clearRestoreState: false);
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Нет прав на решение по исключению. Данные скрыты.';
      } else if (_isUnknownOutcome(e)) {
        pendingUnknownOutcome = true;
        errorMessage = 'Ответ по решению потерян. Перечитайте решение B26.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.dispute_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
    } finally {
      loading = false;
      onChanged();
    }
  }

  /// Re-read one movement and its confirmed decision (recovery after drop or conflict).
  Future<void> rereadMovement(
    BankHistoryDataSource? source, {
    required String txId,
    required VoidCallback onChanged,
  }) async {
    if (source == null) return;
    final reqEpoch = scopeEpoch;
    loading = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    final updated = await _safeReread(source, txId, reqEpoch);
    if (reqEpoch != scopeEpoch) return;
    if (updated != null) {
      lastConfirmedVersion = updated.version;
      pendingUnknownOutcome = false;
      if (pendingProposal != null && pendingProposal!.txId == txId) {
        _computeConflictDiffs(updated, pendingProposal!);
      }
    }
    loading = false;
    onChanged();
  }

  Future<BankHistoryMovement?> _safeReread(
    BankHistoryDataSource source,
    String txId,
    int reqEpoch,
  ) async {
    try {
      final updated = await source.rereadMovement(orgId: orgId, txId: txId);
      if (reqEpoch != scopeEpoch) return null;
      _replaceItem(updated);
      return updated;
    } catch (e) {
      if (_isAuthFailure(e)) {
        accessDenied = true;
        _hideSensitiveData(clearRestoreState: false);
        errorCode = e is ProblemDetails ? e.code : 'aifina.authz.access_denied';
        errorMessage = 'Доступ ограничен при перечитывании решения.';
      } else {
        errorCode = e is ProblemDetails ? e.code : 'aifina.client.reread_error';
        errorMessage = e is ProblemDetails ? e.detail : e.toString();
      }
      return null;
    }
  }

  void _replaceItem(BankHistoryMovement updated) {
    final idx = items.indexWhere((r) => r.id == updated.id);
    if (idx < 0) {
      items = <BankHistoryMovement>[...items, updated];
    } else {
      final copy = List<BankHistoryMovement>.from(items);
      copy[idx] = updated;
      items = copy;
    }
  }

  /// Apply an externally updated draft link without mutating other movement fields (B35b).
  void applyDraftLink(String txId, BankDraftLink link, {required VoidCallback onChanged}) {
    final idx = items.indexWhere((r) => r.id == txId);
    if (idx < 0) return;
    final copy = List<BankHistoryMovement>.from(items);
    copy[idx] = copy[idx].copyWith(draftLink: link);
    items = copy;
    onChanged();
  }
}
