/// Thin client state & API contracts for interactive bank statement import (B34a / v2).
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-treasury/src/statement_import.rs`
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/{stage,intent,accept,history}.rs`
/// - `crates/aifina-api/src/routes/bank_statements/attempts.rs`
///
/// Strict rules: zero business logic, zero `double`/`num` for money (canonical decimal strings),
/// zero implicit fallback to legacy `bank.statements.import_file`, and state kept outside
/// destructible widgets so pause/resume, drawer close, and resize preserve `intentKey` and
/// `pendingUnknownOutcome`.
library;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';

const String kBankImportContractVersion = '2';
const String kBankStatementsScreenId = 'aifina.bank_treasury_operator.statements';
const String kBankFallbackForbiddenNote =
    'Несовместимая версия или откат: неявный переход на устаревший импорт запрещён.';

final _kIntMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,24})$');
final _kIsoCcyRe = RegExp(r'^[A-Z]{3}$');

/// Exact monetary value serialized as integer minor units decimal string (ISO 4217).
final class BankMoney {
  const BankMoney({required this.minor, required this.currency});

  factory BankMoney.fromJson(PersonaJson json) => BankMoney(
        minor: (json['minor'] ?? '0').toString(),
        currency: (json['currency'] ?? 'RUB').toString(),
      );

  final String minor;
  final String currency;

  bool get isValid => _kIntMinorRe.hasMatch(minor) && _kIsoCcyRe.hasMatch(currency);

  BigInt get asBigInt => isValid ? BigInt.parse(minor) : BigInt.zero;

  String get display => '$minor коп. $currency';
}

/// Mutually exclusive disposition matching `aifina_treasury::statement_import::EntryDisposition`.
enum BankEntryDisposition {
  newEntry('NEW', 'Новая'),
  duplicate('DUPLICATE', 'Повтор'),
  pendingReview('PENDING_REVIEW', 'Ожидает разбора'),
  rejected('REJECTED', 'Отклонена');

  const BankEntryDisposition(this.wire, this.label);
  final String wire;
  final String label;

  static BankEntryDisposition parse(Object? raw) => switch (raw?.toString()) {
        'NEW' => BankEntryDisposition.newEntry,
        'DUPLICATE' => BankEntryDisposition.duplicate,
        'PENDING_REVIEW' => BankEntryDisposition.pendingReview,
        _ => BankEntryDisposition.rejected,
      };
}

/// Coverage status matching `aifina_treasury::statement_import::CoverageStatus`.
enum BankCoverageStatus {
  zeroLength('ZERO_LENGTH', 'Нулевой файл (отклонён)'),
  confirmedEmptyDay('CONFIRMED_EMPTY_DAY', 'Подтверждённый день без оборота'),
  missingEvidence('MISSING_EVIDENCE', 'Нет подтверждения остатков'),
  partial('PARTIAL', 'Частичное покрытие'),
  complete('COMPLETE', 'Полное покрытие');

  const BankCoverageStatus(this.wire, this.label);
  final String wire;
  final String label;

  static BankCoverageStatus parse(Object? raw) => switch (raw?.toString()) {
        'ZERO_LENGTH' => BankCoverageStatus.zeroLength,
        'CONFIRMED_EMPTY_DAY' => BankCoverageStatus.confirmedEmptyDay,
        'MISSING_EVIDENCE' => BankCoverageStatus.missingEvidence,
        'PARTIAL' => BankCoverageStatus.partial,
        'COMPLETE' => BankCoverageStatus.complete,
        _ => BankCoverageStatus.missingEvidence,
      };
}

/// UI stage of the interactive statement import flow.
enum BankImportStage {
  accounts,
  loading,
  queuedSync,
  preview,
  accepted,
  unprocessed,
  forbidden,
  error,
}

/// Selectable bank account inside the current org scope.
final class BankAccountOption {
  const BankAccountOption({
    required this.accountId,
    required this.account20,
    required this.connectionId,
    required this.label,
    required this.currency,
    this.lastConfirmedVersion = '',
    this.lastConfirmedDate = '',
  });

  final String accountId;
  final String account20;
  final String connectionId;
  final String label;
  final String currency;
  final String lastConfirmedVersion;
  final String lastConfirmedDate;
}

/// Exact separated per-currency totals matching `history::SourceCurrencyTotals`.
final class BankCurrencyTotals {
  const BankCurrencyTotals({
    required this.currency,
    this.newInflowMinor = '0',
    this.newOutflowMinor = '0',
    this.duplicateInflowMinor = '0',
    this.duplicateOutflowMinor = '0',
    this.pendingInflowMinor = '0',
    this.pendingOutflowMinor = '0',
    this.rejectedInflowMinor = '0',
    this.rejectedOutflowMinor = '0',
    this.unselectedNewInflowMinor = '0',
    this.unselectedNewOutflowMinor = '0',
    this.totalSourceCount = 0,
    this.invalidAmountRejectedCount = 0,
  });

  factory BankCurrencyTotals.fromJson(PersonaJson json) => BankCurrencyTotals(
        currency: (json['currency'] ?? 'RUB').toString(),
        newInflowMinor: (json['newInflowMinor'] ?? '0').toString(),
        newOutflowMinor: (json['newOutflowMinor'] ?? '0').toString(),
        duplicateInflowMinor: (json['duplicateInflowMinor'] ?? '0').toString(),
        duplicateOutflowMinor: (json['duplicateOutflowMinor'] ?? '0').toString(),
        pendingInflowMinor: (json['pendingInflowMinor'] ?? '0').toString(),
        pendingOutflowMinor: (json['pendingOutflowMinor'] ?? '0').toString(),
        rejectedInflowMinor: (json['rejectedInflowMinor'] ?? '0').toString(),
        rejectedOutflowMinor: (json['rejectedOutflowMinor'] ?? '0').toString(),
        unselectedNewInflowMinor: (json['unselectedNewInflowMinor'] ?? '0').toString(),
        unselectedNewOutflowMinor: (json['unselectedNewOutflowMinor'] ?? '0').toString(),
        totalSourceCount: (json['totalSourceCount'] as int?) ?? 0,
        invalidAmountRejectedCount: (json['invalidAmountRejectedCount'] as int?) ?? 0,
      );

  final String currency;
  final String newInflowMinor;
  final String newOutflowMinor;
  final String duplicateInflowMinor;
  final String duplicateOutflowMinor;
  final String pendingInflowMinor;
  final String pendingOutflowMinor;
  final String rejectedInflowMinor;
  final String rejectedOutflowMinor;
  final String unselectedNewInflowMinor;
  final String unselectedNewOutflowMinor;
  final int totalSourceCount;
  final int invalidAmountRejectedCount;
}

/// Single classified line inside a preview snapshot.
final class BankAttemptLine {
  const BankAttemptLine({
    required this.lineIndex,
    required this.disposition,
    required this.selected,
    required this.amount,
    required this.isCredit,
    required this.bookingDate,
    required this.purpose,
    this.reasonCode = '',
    this.availableAction = '',
    this.statementTxId = '',
    this.linkedDocRef = '',
    this.rawEntry,
  });

  final int lineIndex;
  final BankEntryDisposition disposition;
  final bool selected;
  final BankMoney amount;
  final bool isCredit;
  final String bookingDate;
  final String purpose;
  final String reasonCode;
  final String availableAction;
  final String statementTxId;
  final String linkedDocRef;
  final PersonaJson? rawEntry;
}

/// Zero-write preview attempt snapshot before explicit acceptance.
final class BankStatementPreview {
  const BankStatementPreview({
    required this.contractVersion,
    required this.attemptId,
    required this.intentKey,
    required this.previewVersion,
    required this.sourceSha256,
    required this.accountId,
    required this.account20,
    required this.currency,
    required this.periodStart,
    required this.periodEnd,
    required this.coverage,
    required this.lines,
    required this.totalsByCurrency,
    this.sourceKind = 'FILE',
    this.isPartialSource = false,
    this.openingBalance,
    this.closingBalance,
    this.previousConfirmedDate = '',
    this.unknownAccounts = const <String>[],
  });

  final String contractVersion;
  final String attemptId;
  final String intentKey;
  final int previewVersion;
  final String sourceSha256;
  final String accountId;
  final String account20;
  final String currency;
  final String periodStart;
  final String periodEnd;
  final BankCoverageStatus coverage;
  final String sourceKind;
  final bool isPartialSource;
  final BankMoney? openingBalance;
  final BankMoney? closingBalance;
  final String previousConfirmedDate;
  final List<String> unknownAccounts;
  final List<BankAttemptLine> lines;
  final Map<String, BankCurrencyTotals> totalsByCurrency;

  int countBy(BankEntryDisposition disposition) =>
      lines.where((l) => l.disposition == disposition).length;
}

/// Result of queueing or polling an async bank API pull (`202 QUEUED` != movement).
final class BankSyncJobStatus {
  const BankSyncJobStatus({
    required this.intentKey,
    required this.status,
    required this.mode,
    required this.periodStart,
    required this.periodEnd,
    this.stageStatus = '',
    this.errorCode = '',
    this.preview,
  });

  final String intentKey;
  final String status;
  final String mode;
  final String periodStart;
  final String periodEnd;
  final String stageStatus;
  final String errorCode;
  final BankStatementPreview? preview;

  bool get isQueuedOnly => status == 'QUEUED' || (status != 'DONE' && preview == null);
}

/// Durable receipt returned by `ACCEPT_COMMAND` / `READ_RECEIPT_QUERY`.
final class BankAcceptanceReceipt {
  const BankAcceptanceReceipt({
    required this.receiptId,
    required this.intentKey,
    required this.accountId,
    required this.previewVersion,
    required this.lastConfirmedVersion,
    required this.addedIds,
    required this.duplicateIds,
    required this.addedCount,
    required this.duplicateCount,
    required this.pendingCount,
    required this.rejectedCount,
    this.importId = '',
    this.contractVersion = kBankImportContractVersion,
    this.replayed = false,
    this.totalsByCurrency = const <String, BankCurrencyTotals>{},
    this.unknownAccounts = const <String>[],
    this.linkedDocRefs = const <String, String>{},
  });

  final String receiptId;
  final String importId;
  final String contractVersion;
  final String intentKey;
  final String accountId;
  final int previewVersion;
  final int lastConfirmedVersion;
  final List<String> addedIds;
  final List<String> duplicateIds;
  final int addedCount;
  final int duplicateCount;
  final int pendingCount;
  final int rejectedCount;
  final bool replayed;
  final Map<String, BankCurrencyTotals> totalsByCurrency;
  final List<String> unknownAccounts;
  final Map<String, String> linkedDocRefs;
}

/// Permitted unprocessed position reported after acceptance.
final class BankUnprocessedItem {
  const BankUnprocessedItem({
    required this.lineIndex,
    required this.disposition,
    required this.reasonCode,
    required this.availableAction,
    required this.purpose,
    this.amount,
  });

  final int lineIndex;
  final BankEntryDisposition disposition;
  final String reasonCode;
  final String availableAction;
  final String purpose;
  final BankMoney? amount;
}

/// Result returned by a system file picker dialog (`null` means cancelled by operator).
final class BankPickedFile {
  const BankPickedFile({
    required this.name,
    required this.base64Bytes,
    required this.byteLength,
  });

  final String name;
  final String base64Bytes;
  final int byteLength;
}

typedef BankFilePicker = Future<BankPickedFile?> Function();

/// Data source port matching `crates/aifina-api/src/routes/bank_statements/attempts.rs`.
abstract interface class BankStatementImportDataSource {
  Future<List<BankAccountOption>> listAccounts({required String orgId});

  Future<BankStatementPreview> stageFile({
    required String orgId,
    required BankAccountOption account,
    required BankPickedFile file,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  });

  Future<BankSyncJobStatus> requestSync({
    required String orgId,
    required BankAccountOption account,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  });

  Future<BankSyncJobStatus> lookupByIntent({
    required String orgId,
    required String intentKey,
  });

  Future<BankAcceptanceReceipt> acceptSelection({
    required String orgId,
    required BankStatementPreview preview,
    required List<int> selectedIndices,
    required String intentKey,
  });

  Future<BankAcceptanceReceipt?> readReceipt({
    required String orgId,
    required String intentKey,
  });

  Future<List<BankUnprocessedItem>> readUnprocessed({
    required String orgId,
    required String intentKey,
  });
}

/// Live HTTP adapter backed by `crates/aifina-api/src/routes/bank_statements/attempts.rs`.
///
/// Uses absolute `/api/v2/bank/statements/...` paths without falling back to `/api/v1`.
final class HttpBankStatementImportDataSource implements BankStatementImportDataSource {
  HttpBankStatementImportDataSource({
    required this.sendV2,
    required this.accountsLoader,
  });

  final Future<PersonaJson> Function(
    String method,
    String path, {
    PersonaJson? body,
    String? idempotencyKey,
  }) sendV2;
  final Future<List<BankAccountOption>> Function(String orgId) accountsLoader;

  @override
  Future<List<BankAccountOption>> listAccounts({required String orgId}) => accountsLoader(orgId);

  @override
  Future<BankStatementPreview> stageFile({
    required String orgId,
    required BankAccountOption account,
    required BankPickedFile file,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) async {
    final json = await sendV2(
      'POST',
      '/api/v2/bank/statements/attempts/stage-file',
      body: <String, Object?>{
        'connectionId': account.connectionId,
        'format': 'CLIENT_BANK',
        'period': <String, Object?>{'start': periodStart, 'end': periodEnd},
        'fileBase64': file.base64Bytes,
        'intentKey': intentKey,
        'contractVersion': kBankImportContractVersion,
      },
      idempotencyKey: intentKey,
    );
    return _parsePreview(json, account: account, fallbackIntentKey: intentKey);
  }

  @override
  Future<BankSyncJobStatus> requestSync({
    required String orgId,
    required BankAccountOption account,
    required String periodStart,
    required String periodEnd,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(account.connectionId);
    final json = await sendV2(
      'POST',
      '/api/v2/bank/connections/$encoded/statements/attempts/sync',
      body: <String, Object?>{
        'account20': account.account20,
        'period': <String, Object?>{'start': periodStart, 'end': periodEnd},
        'contractVersion': kBankImportContractVersion,
      },
      idempotencyKey: intentKey,
    );
    return BankSyncJobStatus(
      intentKey: intentKey,
      status: (json['status'] ?? 'QUEUED').toString(),
      mode: (json['mode'] ?? 'REVIEW_ONLY').toString(),
      periodStart: periodStart,
      periodEnd: periodEnd,
      stageStatus: (json['stageStatus'] ?? '').toString(),
    );
  }

  @override
  Future<BankSyncJobStatus> lookupByIntent({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final json = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/by-intent/$encoded?contractVersion=$kBankImportContractVersion',
    );
    final attemptJson = json['attempt'];
    final preview = attemptJson is PersonaJson
        ? _parsePreview(attemptJson, fallbackIntentKey: intentKey)
        : null;
    final period = preview != null
        ? (preview.periodStart, preview.periodEnd)
        : ('', '');
    return BankSyncJobStatus(
      intentKey: intentKey,
      status: (json['status'] ?? 'QUEUED').toString(),
      mode: (json['mode'] ?? 'REVIEW_ONLY').toString(),
      stageStatus: (json['stageStatus'] ?? '').toString(),
      periodStart: period.$1,
      periodEnd: period.$2,
      preview: preview,
    );
  }

  @override
  Future<BankAcceptanceReceipt> acceptSelection({
    required String orgId,
    required BankStatementPreview preview,
    required List<int> selectedIndices,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final json = await sendV2(
      'POST',
      '/api/v2/bank/statements/attempts/$encoded/accept',
      body: <String, Object?>{
        'accountId': preview.accountId,
        'period': <String, Object?>{'start': preview.periodStart, 'end': preview.periodEnd},
        'sourceSha256': preview.sourceSha256,
        'expectedPreviewVersion': preview.previewVersion,
        'isPartialSource': preview.isPartialSource,
        'entries': [for (final line in preview.lines) if (line.rawEntry != null) line.rawEntry],
        'selectedIndices': selectedIndices,
        'unknownAccounts': preview.unknownAccounts,
        'requestedCoverage': preview.coverage.wire,
        'acceptedAtMs': DateTime.now().toUtc().millisecondsSinceEpoch,
        'acceptEnabled': true,
        'contractVersion': kBankImportContractVersion,
      },
      idempotencyKey: intentKey,
    );
    return _parseReceipt(json);
  }

  @override
  Future<BankAcceptanceReceipt?> readReceipt({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final json = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/$encoded/receipt?contractVersion=$kBankImportContractVersion',
    );
    if (json['receipt'] is PersonaJson) {
      return _parseReceipt(json['receipt'] as PersonaJson);
    }
    if (json.containsKey('receiptId')) return _parseReceipt(json);
    return null;
  }

  @override
  Future<List<BankUnprocessedItem>> readUnprocessed({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final json = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/$encoded/unprocessed?contractVersion=$kBankImportContractVersion',
    );
    final rawItems = (json['items'] as List<Object?>?) ?? const <Object?>[];
    return [
      for (final raw in rawItems.whereType<PersonaJson>())
        BankUnprocessedItem(
          lineIndex: (raw['lineIndex'] as int?) ?? 0,
          disposition: BankEntryDisposition.parse(raw['disposition']),
          reasonCode: (raw['reasonCode'] ?? '').toString(),
          availableAction: (raw['availableAction'] ?? 'Проверить позицию').toString(),
          purpose: (raw['purpose'] ?? '').toString(),
          amount: raw['amount'] is PersonaJson ? BankMoney.fromJson(raw['amount'] as PersonaJson) : null,
        ),
    ];
  }

  BankStatementPreview _parsePreview(
    PersonaJson json, {
    BankAccountOption? account,
    required String fallbackIntentKey,
  }) {
    final accountsList = (json['accounts'] as List<Object?>?)?.whereType<PersonaJson>().toList() ?? const [];
    final first = accountsList.isNotEmpty ? accountsList.first : const <String, Object?>{};
    final period = (json['period'] is PersonaJson) ? json['period'] as PersonaJson : const <String, Object?>{};
    final rawItems = (first['items'] as List<Object?>?) ?? const <Object?>[];
    final currency = (first['currency'] ?? account?.currency ?? 'RUB').toString();
    final lines = <BankAttemptLine>[
      for (final item in rawItems.whereType<PersonaJson>())
        BankAttemptLine(
          lineIndex: (item['lineIndex'] as int?) ?? 0,
          disposition: BankEntryDisposition.parse(item['disposition']),
          selected: item['selected'] == true,
          amount: item['amount'] is PersonaJson
              ? BankMoney.fromJson(item['amount'] as PersonaJson)
              : BankMoney(minor: '0', currency: currency),
          isCredit: item['isCredit'] == true,
          bookingDate: (item['bookingDate'] ?? period['start'] ?? '').toString(),
          purpose: (item['purpose'] ?? '').toString(),
          reasonCode: (item['reasonCode'] ?? '').toString(),
          statementTxId: (item['statementTxId'] ?? '').toString(),
        ),
    ];
    final totals = <String, BankCurrencyTotals>{};
    if (first['totalsByCurrency'] is PersonaJson) {
      final map = first['totalsByCurrency'] as PersonaJson;
      for (final entry in map.entries) {
        if (entry.value is PersonaJson) {
          totals[entry.key] = BankCurrencyTotals.fromJson(entry.value as PersonaJson);
        }
      }
    }
    return BankStatementPreview(
      contractVersion: (json['contractVersion'] ?? kBankImportContractVersion).toString(),
      attemptId: (json['attemptId'] ?? '').toString(),
      intentKey: (json['intentKey'] ?? fallbackIntentKey).toString(),
      previewVersion: (json['previewVersion'] as int?) ?? 1,
      sourceSha256: (first['sourceSha256'] ?? '').toString(),
      accountId: (first['accountId'] ?? account?.accountId ?? '').toString(),
      account20: (first['account20'] ?? account?.account20 ?? '').toString(),
      currency: currency,
      periodStart: (period['start'] ?? '').toString(),
      periodEnd: (period['end'] ?? '').toString(),
      coverage: BankCoverageStatus.parse(first['coverage']),
      sourceKind: (json['sourceKind'] ?? 'FILE').toString(),
      lines: lines,
      totalsByCurrency: totals,
    );
  }

  BankAcceptanceReceipt _parseReceipt(PersonaJson json) {
    final report = json['report'] is PersonaJson ? json['report'] as PersonaJson : const <String, Object?>{};
    final added = ((json['addedIds'] as List<Object?>?) ?? const []).map((e) => e.toString()).toList();
    final dup = ((json['duplicateIds'] as List<Object?>?) ?? const []).map((e) => e.toString()).toList();
    final totals = <String, BankCurrencyTotals>{};
    if (json['totalsByCurrency'] is PersonaJson) {
      final map = json['totalsByCurrency'] as PersonaJson;
      for (final e in map.entries) {
        if (e.value is PersonaJson) totals[e.key] = BankCurrencyTotals.fromJson(e.value as PersonaJson);
      }
    }
    return BankAcceptanceReceipt(
      receiptId: (json['receiptId'] ?? '').toString(),
      importId: (json['importId'] ?? '').toString(),
      contractVersion: (json['contractVersion'] ?? kBankImportContractVersion).toString(),
      intentKey: (json['intentKey'] ?? '').toString(),
      accountId: (json['accountId'] ?? '').toString(),
      previewVersion: (json['previewVersion'] as int?) ?? 1,
      lastConfirmedVersion: (json['lastConfirmedVersion'] as int?) ?? 0,
      addedIds: added,
      duplicateIds: dup,
      addedCount: (report['addedCount'] as int?) ?? added.length,
      duplicateCount: (report['duplicateCount'] as int?) ?? dup.length,
      pendingCount: (report['pendingCount'] as int?) ?? 0,
      rejectedCount: (report['rejectedCount'] as int?) ?? 0,
      replayed: json['replayed'] == true,
      totalsByCurrency: totals,
      unknownAccounts: ((json['unknownAccounts'] as List<Object?>?) ?? const []).map((e) => e.toString()).toList(),
    );
  }
}

/// Controller residing outside the destructible widget subtree (`_ShellState`),
/// preserving pending/unknown outcomes, active `intentKey`, selected lines,
/// and `lastConfirmedVersion` across resize, drawer close, and app pause/resume.
final class BankStatementImportController {
  BankImportStage stage = BankImportStage.accounts;
  String orgId = '';
  String activeRole = '';
  bool allowNewSubmission = true;
  bool busy = false;
  bool pendingUnknownOutcome = false;
  bool stalePreviewRequired = false;
  bool fileCancelledNotice = false;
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
      stage = BankImportStage.accounts;
      errorCode = '';
      errorMessage = '';
      contactHint = '';
    }
  }

  void onAppPaused() {
    // Keep activeIntentKey, pendingUnknownOutcome, and lastConfirmedVersion intact.
    busy = false;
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
    busy = true;
    errorCode = '';
    errorMessage = '';
    stage = BankImportStage.loading;
    onChanged();
    try {
      final loaded = await source.listAccounts(orgId: expectedOrg);
      if (orgId != expectedOrg) return;
      accounts = loaded;
      selectedAccount ??= loaded.isNotEmpty ? loaded.first : null;
      if (selectedAccount != null && selectedAccount!.lastConfirmedVersion.isNotEmpty) {
        lastConfirmedVersion = selectedAccount!.lastConfirmedVersion;
      }
      stage = BankImportStage.accounts;
    } on Object catch (e) {
      if (orgId != expectedOrg) return;
      _handleFailure(e);
    } finally {
      busy = false;
      onChanged();
    }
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
      if (orgId != expectedOrg) return false;
      preview = staged;
      selectedIndices
        ..clear()
        ..addAll(staged.lines
            .where((l) => l.disposition == BankEntryDisposition.newEntry && l.selected)
            .map((l) => l.lineIndex));
      stage = BankImportStage.preview;
      return true;
    } on Object catch (e) {
      if (orgId != expectedOrg) return false;
      _handleFailure(e);
      return false;
    } finally {
      busy = false;
      onChanged();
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
    final expectedOrg = orgId;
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
      if (orgId != expectedOrg) return;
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
      if (orgId != expectedOrg) return;
      _handleFailure(e, markUnknownOnNetwork: true);
    } finally {
      busy = false;
      onChanged();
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
      if (orgId != expectedOrg) return;
      receipt = rec;
      pendingUnknownOutcome = false;
      if (rec.lastConfirmedVersion > 0) {
        lastConfirmedVersion = 'v${rec.lastConfirmedVersion}';
      }
      stage = BankImportStage.accepted;
    } on Object catch (e) {
      if (orgId != expectedOrg) return;
      _handleFailure(e, markUnknownOnNetwork: true);
    } finally {
      busy = false;
      onChanged();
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
    activeIntentKey = key;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final foundReceipt = await source.readReceipt(orgId: expectedOrg, intentKey: key);
      if (orgId != expectedOrg) return;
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
      if (orgId != expectedOrg) return;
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
      if (orgId != expectedOrg) return;
      _handleFailure(e);
    } finally {
      busy = false;
      onChanged();
    }
  }

  Future<void> openUnprocessed(
    BankStatementImportDataSource? source, {
    required VoidCallback onChanged,
  }) async {
    final key = receipt?.intentKey ?? activeIntentKey;
    if (source == null || key.isEmpty) return;
    final expectedOrg = orgId;
    busy = true;
    errorCode = '';
    errorMessage = '';
    onChanged();
    try {
      final items = await source.readUnprocessed(orgId: expectedOrg, intentKey: key);
      if (orgId != expectedOrg) return;
      unprocessedItems = items;
      stage = BankImportStage.unprocessed;
    } on Object catch (e) {
      if (orgId != expectedOrg) return;
      _handleFailure(e);
    } finally {
      busy = false;
      onChanged();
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
      if (markUnknownOnNetwork && (error.retryable || error.status == 0 || error.status == 408 || error.status >= 500)) {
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
