/// Live HTTP adapter backed by `crates/aifina-api/src/routes/bank_statements/attempts.rs`.
///
/// Uses absolute `/api/v2/bank/statements/...` paths without falling back to `/api/v1`,
/// unwraps `{ "data": ... }` API envelopes, hydrates `rawBatches`/`rawBatch` entries via
/// `by-intent` so `acceptSelection()` sends exact `connectionId` and `entries`, and parses
/// both `WireMoney` (`CurrencyTotals`) and `*Minor` (`SourceCurrencyTotals`) payloads.
library;

import '../transport/aifina_transport.dart';
import 'bank_statement_import_models.dart';

final _kSha256HexRe = RegExp(r'^[0-9a-f]{64}$');

final class HttpBankStatementImportDataSource implements BankStatementImportDataSource {
  HttpBankStatementImportDataSource({
    required this.sendV2,
    required this.accountsLoader,
  });

  /// Builds a live adapter backed directly by [HttpPersonaTransport] (`aifina-api`).
  factory HttpBankStatementImportDataSource.fromPersonaTransport(
    BankStatementsV2Api api, {
    Future<List<BankAccountOption>> Function(String orgId)? accountsLoader,
  }) =>
      HttpBankStatementImportDataSource(
        sendV2: api.bankV2Request,
        accountsLoader: accountsLoader ??
            (_) async {
              final raw = await api.listBankConnections();
              final unwrapped = raw['data'];
              final list = unwrapped is List<Object?>
                  ? unwrapped
                  : (raw['connections'] as List<Object?>? ?? const <Object?>[]);
              return [
                for (final row in list.whereType<PersonaJson>())
                  BankAccountOption.fromConnectionJson(row),
              ];
            },
      );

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
    final raw = await sendV2(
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
    final staged = _unwrapObject(raw);
    if (staged == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:invalid-stage-response',
        code: 'aifina.bank.invalid_response',
        status: 502,
        title: 'Invalid stage-file response',
        detail: 'stage-file returned an empty payload',
      );
    }
    var preview = _parsePreview(
      staged,
      account: account,
      fallbackIntentKey: intentKey,
      fallbackConnectionId: account.connectionId,
    );
    // Live `stage-file` returns `ImportAttemptView` without `rawBatches`/`lineErrors`.
    // Hydrate from `by-intent` (read-only) so `acceptSelection` carries exact raw entries.
    final needsHydration = preview.lines.any((l) => l.disposition == BankEntryDisposition.newEntry && l.rawEntry == null);
    if (needsHydration || preview.sourceSha256.isEmpty) {
      final hydrated = await lookupByIntent(orgId: orgId, intentKey: intentKey);
      if (hydrated.preview != null) {
        preview = hydrated.preview!;
      }
    }
    return preview;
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
    final raw = await sendV2(
      'POST',
      '/api/v2/bank/connections/$encoded/statements/attempts/sync',
      body: <String, Object?>{
        'account20': account.account20,
        'period': <String, Object?>{'start': periodStart, 'end': periodEnd},
        'contractVersion': kBankImportContractVersion,
      },
      idempotencyKey: intentKey,
    );
    final json = _unwrapObject(raw) ?? const <String, Object?>{};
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
    final raw = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/by-intent/$encoded?contractVersion=$kBankImportContractVersion',
    );
    final json = _unwrapObject(raw);
    if (json == null) {
      return BankSyncJobStatus(
        intentKey: intentKey,
        status: 'NOT_FOUND',
        mode: 'REVIEW_ONLY',
        periodStart: '',
        periodEnd: '',
      );
    }
    final attemptJson = json['attempt'];
    final preview = attemptJson is PersonaJson
        ? _parsePreview(
            attemptJson,
            fallbackIntentKey: intentKey,
            fallbackConnectionId: (json['connectionId'] ?? '').toString(),
            fallbackSourceSha256: (json['sourceSha256'] ?? json['batchSha256'] ?? '').toString(),
            rawBatchesJson: _extractRawBatches(json),
            lineErrorsJson: json['lineErrors'] as List<Object?>?,
          )
        : null;
    final period = preview != null ? (preview.periodStart, preview.periodEnd) : ('', '');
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
    if (preview.connectionId.trim().isEmpty) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:missing-connection-id',
        code: 'aifina.validation.invalid_payload',
        status: 422,
        title: 'Missing connectionId',
        detail: 'connectionId is required to accept bank statement selection',
      );
    }
    if (!_kSha256HexRe.hasMatch(preview.sourceSha256)) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:invalid-source-digest',
        code: 'aifina.validation.invalid_payload',
        status: 422,
        title: 'Invalid sourceSha256',
        detail: 'sourceSha256 must be 64 lowercase hex characters',
      );
    }
    final sortedLines = [...preview.lines]..sort((a, b) => a.lineIndex.compareTo(b.lineIndex));
    final entries = <PersonaJson>[
      for (final line in sortedLines)
        if (line.rawEntry != null) line.rawEntry!,
    ];
    final lineReasons = <String, String>{
      for (final line in sortedLines)
        if (line.rawEntry != null && line.reasonCode.isNotEmpty)
          line.lineIndex.toString(): line.disposition == BankEntryDisposition.rejected &&
                  !line.reasonCode.startsWith('REJECTED:')
              ? 'REJECTED:${line.reasonCode}'
              : line.reasonCode,
    };
    final encoded = Uri.encodeComponent(intentKey);
    // Do NOT include `intentKey` in body: `attempts.rs` rejects duplicate path+body IDs with 422.
    final raw = await sendV2(
      'POST',
      '/api/v2/bank/statements/attempts/$encoded/accept',
      body: <String, Object?>{
        'connectionId': preview.connectionId,
        'accountId': preview.accountId,
        'period': <String, Object?>{'start': preview.periodStart, 'end': preview.periodEnd},
        'sourceSha256': preview.sourceSha256,
        'expectedPreviewVersion': preview.previewVersion,
        'isPartialSource': preview.isPartialSource ||
            preview.coverage == BankCoverageStatus.partial,
        'entries': entries,
        'selectedIndices': selectedIndices,
        'lineReasons': lineReasons,
        'unknownAccounts': preview.unknownAccounts,
        'requestedCoverage': preview.coverage.wire,
        'acceptedAtMs': DateTime.now().toUtc().millisecondsSinceEpoch,
        'acceptEnabled': true,
        'contractVersion': kBankImportContractVersion,
      },
      idempotencyKey: intentKey,
    );
    final json = _unwrapObject(raw);
    if (json == null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:bank:invalid-receipt',
        code: 'aifina.bank.invalid_response',
        status: 502,
        title: 'Invalid accept response',
        detail: 'accept returned an empty payload',
      );
    }
    return _parseReceipt(json);
  }

  @override
  Future<BankAcceptanceReceipt?> readReceipt({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final raw = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/$encoded/receipt?contractVersion=$kBankImportContractVersion',
    );
    final json = _unwrapObject(raw);
    if (json == null) return null;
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
    final raw = await sendV2(
      'GET',
      '/api/v2/bank/statements/attempts/$encoded/unprocessed?contractVersion=$kBankImportContractVersion',
    );
    final json = _unwrapObject(raw) ?? const <String, Object?>{};
    final rawItems = (json['items'] as List<Object?>?) ?? const <Object?>[];
    return [
      for (final item in rawItems.whereType<PersonaJson>())
        BankUnprocessedItem(
          lineIndex: (item['lineIndex'] as int?) ?? 0,
          disposition: BankEntryDisposition.parse(item['disposition']),
          reasonCode: (item['reasonCode'] ?? '').toString(),
          availableAction: (item['availableAction'] ?? 'Проверить позицию').toString(),
          purpose: (item['purpose'] ?? '').toString(),
          amount: item['amount'] is PersonaJson
              ? BankMoney.fromJson(item['amount'] as PersonaJson)
              : null,
        ),
    ];
  }

  PersonaJson? _unwrapObject(PersonaJson raw) {
    if (raw.containsKey('data')) {
      final inner = raw['data'];
      if (inner == null) return null;
      if (inner is PersonaJson) return inner;
    }
    return raw;
  }

  List<PersonaJson> _extractRawBatches(PersonaJson container) {
    final many = container['rawBatches'];
    if (many is List<Object?>) {
      return many.whereType<PersonaJson>().toList();
    }
    final single = container['rawBatch'];
    if (single is PersonaJson) {
      return <PersonaJson>[single];
    }
    return const <PersonaJson>[];
  }

  BankStatementPreview _parsePreview(
    PersonaJson json, {
    BankAccountOption? account,
    required String fallbackIntentKey,
    String fallbackConnectionId = '',
    String fallbackSourceSha256 = '',
    List<PersonaJson> rawBatchesJson = const <PersonaJson>[],
    List<Object?>? lineErrorsJson,
  }) {
    final accountsList = (json['accounts'] as List<Object?>?)?.whereType<PersonaJson>().toList() ?? const [];
    final unknownAccounts = <String>[
      for (final acc in accountsList)
        if (acc['unknownAccount'] == true && acc['account20'] != null)
          acc['account20'].toString(),
    ];
    final knownAccounts = accountsList.where((a) => a['unknownAccount'] != true).toList();
    PersonaJson first = knownAccounts.isNotEmpty
        ? knownAccounts.first
        : (accountsList.isNotEmpty ? accountsList.first : const <String, Object?>{});
    if (account != null && account.account20.isNotEmpty) {
      for (final candidate in knownAccounts) {
        if (candidate['account20']?.toString() == account.account20) {
          first = candidate;
          break;
        }
      }
    }

    final account20 = (first['account20'] ?? account?.account20 ?? '').toString();
    final totals = <String, BankCurrencyTotals>{};
    if (first['totalsByCurrency'] is PersonaJson) {
      final map = first['totalsByCurrency'] as PersonaJson;
      for (final entry in map.entries) {
        if (entry.value is PersonaJson) {
          totals[entry.key] = BankCurrencyTotals.fromJson(
            entry.value as PersonaJson,
            fallbackCurrency: entry.key,
          );
        }
      }
    }

    final currency = (first['currency'] ??
            (totals.isNotEmpty ? totals.keys.first : null) ??
            account?.currency ??
            'RUB')
        .toString();
    final period = (json['period'] is PersonaJson)
        ? json['period'] as PersonaJson
        : const <String, Object?>{};
    final periodStart = (period['start'] ?? '').toString();
    final periodEnd = (period['end'] ?? '').toString();

    final rawEntries = <PersonaJson>[];
    for (final batch in rawBatchesJson) {
      if (account20.isEmpty || batch['account20']?.toString() == account20) {
        final batchEntries = batch['entries'];
        if (batchEntries is List<Object?>) {
          rawEntries.addAll(batchEntries.whereType<PersonaJson>());
        }
      }
    }

    final lineErrors = <BankLineError>[
      if (lineErrorsJson != null)
        for (final err in lineErrorsJson.whereType<PersonaJson>())
          BankLineError.fromJson(err),
    ];

    final rawItems = (first['items'] as List<Object?>?) ?? const <Object?>[];
    final lines = <BankAttemptLine>[
      for (final item in rawItems.whereType<PersonaJson>())
        _parseLine(
          item,
          rawEntries: rawEntries,
          currency: currency,
          fallbackDate: periodStart,
        ),
    ];

    final connectionId = (json['connectionId'] ?? fallbackConnectionId).toString();
    final sourceSha256 =
        (json['sourceSha256'] ?? first['sourceSha256'] ?? fallbackSourceSha256).toString();

    return BankStatementPreview(
      contractVersion: (json['contractVersion'] ?? kBankImportContractVersion).toString(),
      attemptId: (json['attemptId'] ?? '').toString(),
      intentKey: (json['intentKey'] ?? fallbackIntentKey).toString(),
      previewVersion: (json['previewVersion'] as int?) ?? 1,
      sourceSha256: sourceSha256,
      connectionId: connectionId,
      accountId: (first['accountId'] ?? account?.accountId ?? '').toString(),
      account20: account20,
      currency: currency,
      periodStart: periodStart,
      periodEnd: periodEnd,
      coverage: BankCoverageStatus.parse(first['coverage']),
      sourceKind: (json['sourceKind'] ?? 'FILE').toString(),
      unknownAccounts: unknownAccounts,
      lineErrors: lineErrors,
      lines: lines,
      totalsByCurrency: totals,
    );
  }

  BankAttemptLine _parseLine(
    PersonaJson item, {
    required List<PersonaJson> rawEntries,
    required String currency,
    required String fallbackDate,
  }) {
    final idx = (item['lineIndex'] as int?) ?? 0;
    final rawEntry = (idx >= 0 && idx < rawEntries.length) ? rawEntries[idx] : null;
    final amountJson = item['amount'] is PersonaJson
        ? item['amount'] as PersonaJson
        : (rawEntry?['amount'] is PersonaJson ? rawEntry!['amount'] as PersonaJson : null);
    final isCredit = item.containsKey('isCredit')
        ? item['isCredit'] == true
        : (rawEntry?['isCredit'] == true);
    final bookingDate = (item['bookingDate'] ?? rawEntry?['bookingDate'] ?? fallbackDate).toString();
    final purpose = (item['purpose'] ?? rawEntry?['purpose'] ?? '').toString();
    return BankAttemptLine(
      lineIndex: idx,
      disposition: BankEntryDisposition.parse(item['disposition']),
      selected: item['selected'] == true,
      amount: amountJson != null
          ? BankMoney.fromJson(amountJson)
          : BankMoney(minor: '0', currency: currency),
      isCredit: isCredit,
      bookingDate: bookingDate,
      purpose: purpose,
      reasonCode: (item['reasonCode'] ?? '').toString(),
      statementTxId: (item['statementTxId'] ?? '').toString(),
      rawEntry: rawEntry,
    );
  }

  BankAcceptanceReceipt _parseReceipt(PersonaJson json) {
    final report = json['report'] is PersonaJson
        ? json['report'] as PersonaJson
        : const <String, Object?>{};
    final added = ((json['addedIds'] as List<Object?>?) ?? const [])
        .map((e) => e.toString())
        .toList();
    final dup = ((json['duplicateIds'] as List<Object?>?) ?? const [])
        .map((e) => e.toString())
        .toList();
    final totals = <String, BankCurrencyTotals>{};
    if (json['totalsByCurrency'] is PersonaJson) {
      final map = json['totalsByCurrency'] as PersonaJson;
      for (final e in map.entries) {
        if (e.value is PersonaJson) {
          totals[e.key] = BankCurrencyTotals.fromJson(
            e.value as PersonaJson,
            fallbackCurrency: e.key,
          );
        }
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
      pendingCount: (report['pendingReviewCount'] as int?) ?? 0,
      rejectedCount: (report['rejectedCount'] as int?) ?? 0,
      replayed: json['replayed'] == true,
      totalsByCurrency: totals,
      unknownAccounts: ((json['unknownAccounts'] as List<Object?>?) ?? const [])
          .map((e) => e.toString())
          .toList(),
    );
  }
}
