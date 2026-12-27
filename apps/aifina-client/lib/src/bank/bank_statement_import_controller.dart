/// Thin client state controller for interactive bank statement import (B34a / v2).
///
/// Resides outside the destructible widget subtree (`_ShellState`), preserving
/// `activeIntentKey`, `pendingUnknownOutcome`, selected lines, and `lastConfirmedVersion`
/// across resize, drawer collapse, and app pause/resume.
///
/// Zero business logic, zero `double`/`num` for money, zero implicit fallback to
/// legacy `bank.statements.import_file`.
library;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';
import 'bank_statement_import_models.dart';

export 'bank_statement_import_http_source.dart';
export 'bank_statement_import_models.dart';

final class BankStatementImportController {
  BankImportStage stage = BankImportStage.accounts;
  String orgId = '';
  String activeRole = '';
  bool allowNewSubmission = true;
  bool busy = false;
  bool pendingUnknownOutcome = false;
  bool stalePreviewRequired = false;
  bool fileCancelledNotice = false;
  bool accessRequestSubmitted = false;
  String lastTrigger = '';
  String activeIntentKey = '';
  String lastConfirmedVersion = '';
  String periodStart = '2026-12-21';
  String periodEnd = '2026-12-21';
  String errorCode = '';
  String errorMessage = '';
  String contactHint = '';
  List<BankAccountOption> accounts = const <BankAccountOption>[];
  BankAccountOption? selectedAccount;
  BankSyncJobStatus? syncJob;
  BankStatementPreview? preview;
  BankAcceptanceReceipt? receipt;
  List<BankUnprocessedItem> unprocessedItems = const <BankUnprocessedItem>[];
  final Set<int> selectedIndices = <int>{};
  int _seq = 0;

  bool get hasPendingOutcome => pendingUnknownOutcome && activeIntentKey.isNotEmpty;

  String _nextIntentKey(String prefix) {
    _seq++;
    return '$prefix-$_seq-${DateTime.now().toUtc().millisecondsSinceEpoch}';
  }

  void bindContext({
    required String orgId,
    required String role,
    required bool allowNewSubmission,
  }) {
    final orgChanged = this.orgId.isNotEmpty && this.orgId != orgId;
    final roleChanged = activeRole.isNotEmpty && activeRole != role;
    this.orgId = orgId;
    activeRole = role;
    this.allowNewSubmission = allowNewSubmission;
    if (orgChanged || roleChanged) {
      // Clear sensitive rows on org/role change; never leak data across scopes.
      accounts = const <BankAccountOption>[];
      selectedAccount = null;
      preview = null;
      receipt = null;
      unprocessedItems = const <BankUnprocessedItem>[];
      selectedIndices.clear();
      syncJob = null;
      pendingUnknownOutcome = false;
      activeIntentKey = '';
      stalePreviewRequired = false;
      accessRequestSubmitted = false;
      stage = BankImportStage.accounts;
      if (orgChanged) lastConfirmedVersion = '';
      errorCode = '';
      errorMessage = '';
      contactHint = '';
    }
  }

  void clearOnRevocation() {
    orgId = '';
    activeRole = '';
    busy = false;
    accounts = const <BankAccountOption>[];
    selectedAccount = null;
    preview = null;
    receipt = null;
    unprocessedItems = const <BankUnprocessedItem>[];
    selectedIndices.clear();
    syncJob = null;
    pendingUnknownOutcome = false;
    activeIntentKey = '';
    lastConfirmedVersion = '';
    stalePreviewRequired = false;
    fileCancelledNotice = false;
    accessRequestSubmitted = false;
    stage = BankImportStage.accounts;
    errorCode = '';
    errorMessage = '';
    contactHint = '';
  }

  void onAppPaused() {
    // Keep activeIntentKey, pendingUnknownOutcome, and lastConfirmedVersion intact.
    busy = false;
  }

  void requestAccess({required VoidCallback onChanged}) {
    // Keep role, lastConfirmedVersion, and hidden preview intact; never auto-retry forbidden action.
    accessRequestSubmitted = true;
    onChanged();
  }

  Future<void> loadAccounts(
    BankStatementImportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      stage = BankImportStage.error;
      errorCode = 'aifina.bank.source_unconfigured';
      errorMessage = 'Источник выписок не подключён.';
      onChanged();
      return;
    }
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    busy = true;
    errorCode = '';
    errorMessage = '';
    stage = BankImportStage.loading;
    onChanged();
    try {
      final loaded = await source.listAccounts(orgId: expectedOrg);
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      accounts = loaded;
      selectedAccount = _resolveSelectedAccount(loaded, selectedAccount);
      if (selectedAccount != null && selectedAccount!.lastConfirmedVersion.isNotEmpty) {
        lastConfirmedVersion = selectedAccount!.lastConfirmedVersion;
      }
      stage = BankImportStage.accounts;
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      _handleFailure(e);
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  BankAccountOption? _resolveSelectedAccount(
    List<BankAccountOption> loaded,
    BankAccountOption? current,
  ) {
    if (current == null) return loaded.isNotEmpty ? loaded.first : null;
    for (final acc in loaded) {
      if (acc.accountId == current.accountId && acc.connectionId == current.connectionId) {
        return acc;
      }
    }
    // Do not silently substitute a vanished account with another one.
    return null;
  }

  void selectAccount(BankAccountOption account, {required VoidCallback onChanged}) {
    selectedAccount = account;
    if (account.lastConfirmedVersion.isNotEmpty) {
      lastConfirmedVersion = account.lastConfirmedVersion;
    }
    preview = null;
    syncJob = null;
    selectedIndices.clear();
    stalePreviewRequired = false;
    fileCancelledNotice = false;
    errorCode = '';
    errorMessage = '';
    stage = BankImportStage.accounts;
    onChanged();
  }

  Future<bool> pickAndStageFile(
    BankStatementImportDataSource? source,
    BankFilePicker? picker, {
    String? intentKeyOverride,
    required VoidCallback onChanged,
  }) async {
    lastTrigger = 'file';
    fileCancelledNotice = false;
    if (!allowNewSubmission) {
      errorCode = 'aifina.bank.import_version_disabled';
      errorMessage = 'Новая отправка временно отключена. Доступна история подтверждённых операций.';
      onChanged();
      return false;
    }
    final account = selectedAccount;
    if (source == null || picker == null || account == null) {
      errorCode = 'aifina.bank.channel_unavailable';
      errorMessage = 'Выбор файла или счёт недоступен.';
      onChanged();
      return false;
    }
    final picked = await picker();
    if (picked == null) {
      fileCancelledNotice = true;
      onChanged();
      return false;
    }
    if (picked.byteLength == 0 || picked.base64Bytes.isEmpty) {
      errorCode = 'aifina.bank.empty_statement_file';
      errorMessage = 'Файл пуст (ZERO_LENGTH). Выберите непустую выписку.';
      stage = BankImportStage.preview;
      preview = BankStatementPreview(
        contractVersion: kBankImportContractVersion,
        attemptId: '',
        intentKey: intentKeyOverride ?? _nextIntentKey('file'),
        previewVersion: 0,
        sourceSha256: '',
        connectionId: account.connectionId,
        accountId: account.accountId,
        account20: account.account20,
        currency: account.currency,
        periodStart: periodStart,
        periodEnd: periodEnd,
        coverage: BankCoverageStatus.zeroLength,
        lines: const <BankAttemptLine>[],
        totalsByCurrency: const <String, BankCurrencyTotals>{},
      );
      selectedIndices.clear();
      onChanged();
      return true;
    }
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    final intent = intentKeyOverride ?? _nextIntentKey('file');
    activeIntentKey = intent;
    busy = true;
    errorCode = '';
    errorMessage = '';
    stalePreviewRequired = false;
    onChanged();
    try {
      final staged = await source.stageFile(
        orgId: expectedOrg,
        account: account,
        file: picked,
        periodStart: periodStart,
        periodEnd: periodEnd,
        intentKey: intent,
      );
      if (orgId != expectedOrg || activeRole != expectedRole) return false;
      preview = staged;
      selectedIndices
        ..clear()
        ..addAll(staged.lines
            .where((l) => l.disposition == BankEntryDisposition.newEntry && l.selected)
            .map((l) => l.lineIndex));
      stage = BankImportStage.preview;
      return true;
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return false;
      _handleFailure(e);
      return false;
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  Future<void> requestBankSync(
    BankStatementImportDataSource? source, {
    String? intentKeyOverride,
    required VoidCallback onChanged,
  }) async {
    lastTrigger = 'sync';
    if (!allowNewSubmission) {
      errorCode = 'aifina.bank.import_version_disabled';
      errorMessage = 'Новая отправка временно отключена. Доступна история подтверждённых операций.';
      onChanged();
      return;
    }
    final account = selectedAccount;
    if (source == null || account == null) return;
    if (account.account20.trim().isEmpty) {
      errorCode = 'aifina.bank.account20_required';
      errorMessage = 'Для запроса у банка требуется 20-значный номер счёта.';
      onChanged();
      return;
    }
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    final intent = intentKeyOverride ?? _nextIntentKey('sync');
    activeIntentKey = intent;
    busy = true;
    pendingUnknownOutcome = false;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final job = await source.requestSync(
        orgId: expectedOrg,
        account: account,
        periodStart: periodStart,
        periodEnd: periodEnd,
        intentKey: intent,
      );
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      syncJob = job;
      if (job.preview != null) {
        preview = job.preview;
        selectedIndices
          ..clear()
          ..addAll(job.preview!.lines
              .where((l) => l.disposition == BankEntryDisposition.newEntry && l.selected)
              .map((l) => l.lineIndex));
        stage = BankImportStage.preview;
      } else {
        stage = BankImportStage.queuedSync;
      }
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      _handleFailure(e, markUnknownOnNetwork: true);
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  void toggleLine(int lineIndex, {required VoidCallback onChanged}) {
    final p = preview;
    if (p == null) return;
    final match = p.lines.where((l) => l.lineIndex == lineIndex).firstOrNull;
    if (match == null || match.disposition != BankEntryDisposition.newEntry) return;
    if (!selectedIndices.remove(lineIndex)) selectedIndices.add(lineIndex);
    onChanged();
  }

  void cancelPreview({required VoidCallback onChanged}) {
    preview = null;
    selectedIndices.clear();
    stalePreviewRequired = false;
    pendingUnknownOutcome = false;
    errorCode = '';
    errorMessage = '';
    stage = BankImportStage.accounts;
    onChanged();
  }

  Future<void> acceptSelected(
    BankStatementImportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    if (!allowNewSubmission) {
      errorCode = 'aifina.bank.import_version_disabled';
      errorMessage = 'Новая отправка временно отключена. Доступна история подтверждённых операций.';
      onChanged();
      return;
    }
    final p = preview;
    if (source == null || p == null) return;
    if (p.coverage == BankCoverageStatus.zeroLength) return;
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    final intent = activeIntentKey.isNotEmpty ? activeIntentKey : p.intentKey;
    activeIntentKey = intent;
    busy = true;
    errorCode = '';
    errorMessage = '';
    stalePreviewRequired = false;
    onChanged();
    try {
      final sorted = selectedIndices.toList()..sort();
      final rec = await source.acceptSelection(
        orgId: expectedOrg,
        preview: p,
        selectedIndices: sorted,
        intentKey: intent,
      );
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      receipt = rec;
      pendingUnknownOutcome = false;
      if (rec.lastConfirmedVersion > 0) {
        lastConfirmedVersion = 'v${rec.lastConfirmedVersion}';
      }
      stage = BankImportStage.accepted;
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      _handleFailure(e, markUnknownOnNetwork: true);
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  /// Read-only recovery after network drop, timeout, or app pause. Never re-POSTs mutations.
  Future<void> recoverByIntent(
    BankStatementImportDataSource? source, {
    String? intentKey,
    required VoidCallback onChanged,
  }) async {
    final key = (intentKey ?? activeIntentKey).trim();
    if (source == null || key.isEmpty) return;
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    activeIntentKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final foundReceipt = await source.readReceipt(orgId: expectedOrg, intentKey: key);
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      if (foundReceipt != null) {
        receipt = foundReceipt;
        pendingUnknownOutcome = false;
        if (foundReceipt.lastConfirmedVersion > 0) {
          lastConfirmedVersion = 'v${foundReceipt.lastConfirmedVersion}';
        }
        stage = BankImportStage.accepted;
        return;
      }
      final job = await source.lookupByIntent(orgId: expectedOrg, intentKey: key);
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      syncJob = job;
      if (job.preview != null) {
        preview = job.preview;
        pendingUnknownOutcome = false;
        selectedIndices
          ..clear()
          ..addAll(job.preview!.lines
              .where((l) => l.disposition == BankEntryDisposition.newEntry && l.selected)
              .map((l) => l.lineIndex));
        stage = BankImportStage.preview;
      } else {
        stage = BankImportStage.queuedSync;
      }
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      _handleFailure(e);
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  Future<void> openUnprocessed(
    BankStatementImportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    final key = receipt?.intentKey ?? activeIntentKey;
    if (source == null || key.isEmpty) return;
    final expectedOrg = orgId;
    final expectedRole = activeRole;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final items = await source.readUnprocessed(orgId: expectedOrg, intentKey: key);
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      unprocessedItems = items;
      stage = BankImportStage.unprocessed;
    } on Object catch (e) {
      if (orgId != expectedOrg || activeRole != expectedRole) return;
      _handleFailure(e);
    } finally {
      if (orgId == expectedOrg && activeRole == expectedRole) {
        busy = false;
        onChanged();
      }
    }
  }

  void backToAccounts({required VoidCallback onChanged}) {
    stage = BankImportStage.accounts;
    errorCode = '';
    errorMessage = '';
    onChanged();
  }

  void _handleFailure(Object error, {bool markUnknownOnNetwork = false}) {
    if (error is ProblemDetails) {
      errorCode = error.code;
      if (error.status == 401 || error.status == 403 || error.code.startsWith('aifina.auth.')) {
        // Hide sensitive data immediately while keeping role and last confirmed version.
        preview = null;
        receipt = null;
        unprocessedItems = const <BankUnprocessedItem>[];
        selectedIndices.clear();
        stage = BankImportStage.forbidden;
        errorMessage = 'Недостаточно прав для операции с выпиской.';
        contactHint = 'Обратитесь к администратору организации или запросите доступ к разделу выписок.';
        return;
      }
      if (error.status == 409 && error.code.contains('stale')) {
        stalePreviewRequired = true;
        errorMessage = 'Выписка изменилась. Повторите просмотр перед принятием.';
        return;
      }
      if (error.status == 409 && error.code.contains('payload_mismatch')) {
        errorMessage = 'Тело запроса не совпадает с ранее отправленным ключом.';
        return;
      }
      if (error.status == 409 && error.code.contains('disabled')) {
        allowNewSubmission = false;
        errorMessage = 'Новая отправка отключена откатом версии. $kBankFallbackForbiddenNote';
        return;
      }
      if (error.status == 426) {
        errorMessage = 'Версия контракта импорта не поддерживается. $kBankFallbackForbiddenNote';
        return;
      }
      if (markUnknownOnNetwork &&
          (error.retryable || error.status == 0 || error.status == 408 || error.status >= 500)) {
        pendingUnknownOutcome = true;
        errorMessage = 'Связь прервана. Не повторяйте запись вручную — проверьте результат по ключу.';
        return;
      }
      errorMessage = error.detail.isNotEmpty ? error.detail : error.title;
      if (stage == BankImportStage.loading) stage = BankImportStage.error;
      return;
    }
    if (markUnknownOnNetwork) {
      pendingUnknownOutcome = true;
      errorCode = 'aifina.network.unknown_outcome';
      errorMessage = 'Связь прервана. Не повторяйте запись вручную — проверьте результат по ключу.';
      return;
    }
    errorCode = 'aifina.bank.operation_failed';
    errorMessage = 'Не удалось выполнить операцию. Повторите проверку.';
    if (stage == BankImportStage.loading) stage = BankImportStage.error;
  }
}
