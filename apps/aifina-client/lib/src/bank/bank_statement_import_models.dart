/// Thin client DTOs and port contract for interactive bank statement import (B34a / v2).
///
/// Mirrors live Rust contracts in:
/// - `crates/aifina-treasury/src/statement_import.rs`
/// - `crates/aifina-treasury/src/statement_valuation.rs`
/// - `crates/aifina-store-sqlite/src/engines/bank/statement/{stage,intent,accept,history}.rs`
///
/// Zero `double`/`num` for money: all amounts stay canonical decimal strings (`BigInt`).
library;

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

/// Selectable bank account or connection inside the current org scope.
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

  /// Parses a row from `GET /api/v1/bank/connections` (supports optional account fields).
  factory BankAccountOption.fromConnectionJson(PersonaJson json) {
    final connId = (json['connectionId'] ?? json['id'] ?? '').toString();
    final accId = (json['accountId'] ?? json['id'] ?? connId).toString();
    final provider = (json['provider'] ?? json['providerCode'] ?? '').toString();
    final rawLabel = (json['label'] ?? '').toString();
    final label = rawLabel.isNotEmpty
        ? rawLabel
        : (provider.isNotEmpty ? 'Подключение $provider' : 'Подключение $connId');
    return BankAccountOption(
      accountId: accId,
      account20: (json['account20'] ?? json['account_20'] ?? '').toString(),
      connectionId: connId,
      label: label,
      currency: (json['currency'] ?? json['currencyCode'] ?? 'RUB').toString(),
      lastConfirmedVersion: (json['lastConfirmedVersion'] ?? '').toString(),
      lastConfirmedDate: (json['lastConfirmedDate'] ?? '').toString(),
    );
  }

  final String accountId;
  final String account20;
  final String connectionId;
  final String label;
  final String currency;
  final String lastConfirmedVersion;
  final String lastConfirmedDate;
}

/// Exact separated per-currency totals matching BOTH live backend shapes:
/// - `CurrencyTotals` (`stage-file`, `by-intent` `ImportAttemptView`): `WireMoney` objects
///   (`newInflow`, `newOutflow`, `duplicateInflow`, `duplicateOutflow`).
/// - `SourceCurrencyTotals` (`AcceptanceReceipt`, `AttemptHistoryView`): decimal strings
///   (`newInflowMinor`, `newOutflowMinor`, ...).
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

  factory BankCurrencyTotals.fromJson(
    PersonaJson json, {
    String fallbackCurrency = 'RUB',
  }) {
    String readAmount(String wireMoneyKey, String minorKey) {
      final rawObj = json[wireMoneyKey];
      if (rawObj is PersonaJson && rawObj['minor'] != null) {
        return rawObj['minor'].toString();
      }
      final rawMinor = json[minorKey];
      if (rawMinor != null) return rawMinor.toString();
      return '0';
    }

    String resolveCurrency() {
      final direct = json['currency'];
      if (direct is String && direct.isNotEmpty) return direct;
      for (final key in const ['newInflow', 'newOutflow', 'duplicateInflow', 'duplicateOutflow']) {
        final obj = json[key];
        if (obj is PersonaJson && obj['currency'] is String && (obj['currency'] as String).isNotEmpty) {
          return obj['currency'] as String;
        }
      }
      return fallbackCurrency;
    }

    return BankCurrencyTotals(
      currency: resolveCurrency(),
      newInflowMinor: readAmount('newInflow', 'newInflowMinor'),
      newOutflowMinor: readAmount('newOutflow', 'newOutflowMinor'),
      duplicateInflowMinor: readAmount('duplicateInflow', 'duplicateInflowMinor'),
      duplicateOutflowMinor: readAmount('duplicateOutflow', 'duplicateOutflowMinor'),
      pendingInflowMinor: readAmount('pendingInflow', 'pendingInflowMinor'),
      pendingOutflowMinor: readAmount('pendingOutflow', 'pendingOutflowMinor'),
      rejectedInflowMinor: readAmount('rejectedInflow', 'rejectedInflowMinor'),
      rejectedOutflowMinor: readAmount('rejectedOutflow', 'rejectedOutflowMinor'),
      unselectedNewInflowMinor: readAmount('unselectedNewInflow', 'unselectedNewInflowMinor'),
      unselectedNewOutflowMinor: readAmount('unselectedNewOutflow', 'unselectedNewOutflowMinor'),
      totalSourceCount: (json['totalSourceCount'] as int?) ?? 0,
      invalidAmountRejectedCount: (json['invalidAmountRejectedCount'] as int?) ?? 0,
    );
  }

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

/// Localized parser error reported per line (`ParsedStatementLineError` in `stage.rs`).
final class BankLineError {
  const BankLineError({
    required this.code,
    required this.message,
    this.account20 = '',
    this.lineNumber = 0,
  });

  factory BankLineError.fromJson(PersonaJson json) => BankLineError(
        code: (json['code'] ?? 'invalid_line').toString(),
        message: (json['message'] ?? json['detail'] ?? '').toString(),
        account20: (json['account20'] ?? '').toString(),
        lineNumber: (json['lineNumber'] as int?) ?? (json['line'] as int?) ?? 0,
      );

  final String code;
  final String message;
  final String account20;
  final int lineNumber;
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
    this.connectionId = '',
    this.sourceKind = 'FILE',
    this.isPartialSource = false,
    this.openingBalance,
    this.closingBalance,
    this.previousConfirmedDate = '',
    this.unknownAccounts = const <String>[],
    this.lineErrors = const <BankLineError>[],
  });

  final String contractVersion;
  final String attemptId;
  final String intentKey;
  final int previewVersion;
  final String sourceSha256;
  final String connectionId;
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
  final List<BankLineError> lineErrors;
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
