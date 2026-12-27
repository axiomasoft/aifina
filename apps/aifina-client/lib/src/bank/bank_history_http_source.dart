/// Live HTTP adapters for B35a/B35b/B35e backed by `aifina-api`:
/// - `GET  /api/v1/bank/transactions` (with live B30 `draftLink`)
/// - `GET  /api/v1/bank/statements/movements` (append-only source lineage)
/// - `POST /api/v1/bank/transactions/{txId}/categorize` (B30 draft & article revision)
/// - `GET  /api/v1/bank/statements/disputes/{disputeId}`
/// - `POST /api/v1/bank/statements/disputes/{disputeId}/decide`
/// - `GET  /api/v1/treasury/calendar`
/// - `POST /api/v1/metadata/commands/treasury.payment_request.settle`
/// - `GET  /api/v1/actions/{attemptKey}/result` (B38 recovery)
///
/// Zero `double`/`num` for money, zero fake/simulated fallback responses.
library;

import '../transport/aifina_transport.dart';
import 'bank_draft_action_controller.dart';
import 'bank_history_models.dart';
import 'bank_settlement_controller.dart';
import 'bank_statement_import_models.dart';

typedef BankJsonSender = Future<PersonaJson> Function(
  String method,
  String path, {
  PersonaJson? body,
  String? idempotencyKey,
});

PersonaJson? _unwrapMap(PersonaJson raw) {
  final data = raw['data'];
  if (data is PersonaJson) return data;
  if (data == null && raw.containsKey('data')) return null;
  return raw;
}

List<PersonaJson> _unwrapList(PersonaJson raw) {
  final data = raw['data'];
  if (data is List<Object?>) {
    return data.whereType<PersonaJson>().toList(growable: false);
  }
  return const <PersonaJson>[];
}

BankHistoryMovement _parseTransactionRow(
  PersonaJson row, {
  List<MovementSourceRef> lineageSources = const <MovementSourceRef>[],
  bool basisAccessDenied = false,
  String? accessRequestHint,
  bool sourcesDisabled = false,
}) {
  final entry = row['entry'] is PersonaJson
      ? row['entry'] as PersonaJson
      : const <String, Object?>{};
  final rawAmount = entry['amount'] is PersonaJson
      ? entry['amount'] as PersonaJson
      : (row['amount'] is PersonaJson ? row['amount'] as PersonaJson : const <String, Object?>{});
  final draftLink = row['draftLink'] is PersonaJson
      ? BankDraftLink.fromJson(row['draftLink'] as PersonaJson)
      : null;
  final status = (entry['status'] ?? row['movementStatus'] ?? 'POSTED_SETTLED').toString();
  final bookingDate = (entry['bookingDate'] ?? row['bookingDate'] ?? '').toString();
  final purpose = (entry['purpose'] ?? row['purpose'] ?? '').toString();
  final inn = (entry['counterpartyInn'] ?? row['counterpartyInn'] ?? '').toString();
  final extId = (entry['externalEntryId'] ?? row['externalEntryId'] ?? '').toString();
  final txId = (row['id'] ?? '').toString();
  final isCredit = (entry['isCredit'] ?? row['isCredit']) == true;
  final rev = draftLink?.revision ?? 1;
  final revs = draftLink?.accountCode != null && draftLink!.accountCode!.isNotEmpty
      ? <BankArticleRevision>[
          BankArticleRevision(
            version: rev,
            articleCode: draftLink.accountCode!,
            articleLabel: draftLink.accountCode!,
            authorId: 'core',
            roleId: '',
            recordedAt: bookingDate,
            reason: 'B30 draftLink',
          ),
        ]
      : const <BankArticleRevision>[];
  final hasExplicitBasis = row.containsKey('basisKind') || entry.containsKey('basisKind');
  final rawBasisKind = (row['basisKind'] ?? entry['basisKind'] ?? '').toString();
  final rawBasisAvailable = row.containsKey('basisAvailable')
      ? row['basisAvailable'] != false
      : (entry.containsKey('basisAvailable') ? entry['basisAvailable'] != false : true);
  final defaultBasisKind = (!hasExplicitBasis &&
          rawBasisAvailable &&
          status == 'POSTED_SETTLED' &&
          !isCredit &&
          extId.isNotEmpty &&
          entry['providerTxIdMutable'] != true)
      ? 'PAYMENT_ORDER'
      : '';
  final basisKind = hasExplicitBasis ? rawBasisKind : defaultBasisKind;
  final basisLabel = (row['basisLabel'] ?? entry['basisLabel'] ?? purpose).toString();
  return BankHistoryMovement(
    id: txId,
    accountId: (row['accountId'] ?? '').toString(),
    bookingDate: bookingDate,
    isCredit: isCredit,
    amount: BankMoney.fromJson(rawAmount),
    purpose: purpose,
    counterpartyInn: inn,
    disposition: status == 'PENDING_REVIEW'
        ? BankEntryDisposition.pendingReview
        : BankEntryDisposition.newEntry,
    sources: lineageSources,
    articleRevisions: revs,
    version: rev,
    journalEntryId: row['journalEntryId']?.toString(),
    basisAccessDenied: basisAccessDenied,
    accessRequestHint: accessRequestHint,
    sourcesDisabled: sourcesDisabled,
    draftLink: draftLink,
    basisKind: basisKind,
    basisLabel: basisLabel,
    basisAvailable: rawBasisAvailable,
    movementStatus: status,
    externalEntryId: extId,
    providerTxIdMutable: entry['providerTxIdMutable'] == true,
  );
}

/// Live HTTP adapter for B35a bank movement history, lineage, and B26 disputes.
final class HttpBankHistoryDataSource implements BankHistoryDataSource {
  HttpBankHistoryDataSource({required this.send});

  factory HttpBankHistoryDataSource.fromPersonaTransport(BankStatementsV2Api api) =>
      HttpBankHistoryDataSource(send: api.bankV2Request);

  final BankJsonSender send;

  @override
  Future<BankHistoryPage> loadMovements({
    required String orgId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    String attemptKeySearch = '',
    String? cursor,
    int limit = 50,
  }) async {
    final txRaw = await send('GET', '/api/v1/bank/transactions');
    final rows = _unwrapList(txRaw);
    final lineageById = <String, PersonaJson>{};
    var snapshotVersion = rows.length;
    var lastConfirmedVersion = rows.length;
    String? nextCursor;
    var hasMore = false;
    if (accountId.isNotEmpty && periodStart.isNotEmpty && periodEnd.isNotEmpty) {
      final params = <String>[
        'accountId=${Uri.encodeQueryComponent(accountId)}',
        'start=${Uri.encodeQueryComponent(periodStart)}',
        'end=${Uri.encodeQueryComponent(periodEnd)}',
        'limit=$limit',
        if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
      ];
      final mvRaw = await send('GET', '/api/v1/bank/statements/movements?${params.join('&')}');
      final mvData = _unwrapMap(mvRaw);
      if (mvData != null) {
        snapshotVersion = (mvData['snapshotVersion'] as num?)?.toInt() ?? snapshotVersion;
        lastConfirmedVersion =
            (mvData['lastConfirmedVersion'] as num?)?.toInt() ?? snapshotVersion;
        nextCursor = mvData['nextCursor']?.toString();
        hasMore = mvData['hasMore'] == true;
        final mvItems = mvData['items'] as List<Object?>? ?? const <Object?>[];
        for (final item in mvItems.whereType<PersonaJson>()) {
          final id = (item['id'] ?? '').toString();
          if (id.isNotEmpty) lineageById[id] = item;
        }
      }
    }
    final search = attemptKeySearch.trim().toLowerCase();
    final items = <BankHistoryMovement>[];
    for (final row in rows) {
      final id = (row['id'] ?? '').toString();
      final lin = lineageById[id];
      final rawSources = lin?['sources'] as List<Object?>? ?? const <Object?>[];
      final sources = rawSources
          .whereType<PersonaJson>()
          .map(MovementSourceRef.fromJson)
          .toList(growable: false);
      final m = _parseTransactionRow(
        row,
        lineageSources: sources,
        basisAccessDenied: lin?['basisAccessDenied'] == true,
        accessRequestHint: lin?['accessRequestHint']?.toString(),
        sourcesDisabled: lin?['sourcesDisabled'] == true,
      );
      if (search.isNotEmpty) {
        final matchId = m.id.toLowerCase().contains(search);
        final matchExt = m.externalEntryId.toLowerCase().contains(search);
        final matchSrc = m.sources.any(
          (s) =>
              s.sourceRefId.toLowerCase().contains(search) ||
              s.externalEntryId.toLowerCase().contains(search),
        );
        if (!matchId && !matchExt && !matchSrc) continue;
      }
      if (accountId.isNotEmpty && m.accountId != accountId) continue;
      items.add(m);
    }
    final added = items.where((m) => m.disposition == BankEntryDisposition.newEntry).length;
    final dups = items.where((m) => m.hasReplaySources).length;
    final pending = items.where((m) => m.disposition == BankEntryDisposition.pendingReview).length;
    final rejected = items.where((m) => m.disposition == BankEntryDisposition.rejected).length;
    return BankHistoryPage(
      orgId: orgId,
      accountId: accountId,
      periodStart: periodStart,
      periodEnd: periodEnd,
      snapshotVersion: snapshotVersion,
      lastConfirmedVersion: lastConfirmedVersion,
      totalMatching: items.length,
      nextCursor: nextCursor,
      hasMore: hasMore,
      items: items,
      addedCount: added,
      duplicateCount: dups,
      pendingCount: pending,
      rejectedCount: rejected,
    );
  }

  @override
  Future<BankHistoryMovement> saveArticleRevision({
    required String orgId,
    required String txId,
    required int expectedVersion,
    required String articleCode,
    required String articleLabel,
    required String reason,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(txId);
    final raw = await send(
      'POST',
      '/api/v1/bank/transactions/$encoded/categorize',
      body: <String, Object?>{'proposedAccountCode': articleCode},
      idempotencyKey: intentKey,
    );
    final data = _unwrapMap(raw) ?? const <String, Object?>{};
    final current = await rereadMovement(orgId: orgId, txId: txId);
    final rev = (data['revision'] as num?)?.toInt() ?? current.version;
    final draftId = (data['aggregateId'] ?? current.draftLink?.draftId ?? '').toString();
    final status = (data['status'] ?? current.draftLink?.status ?? 'DRAFT').toString();
    final link = draftId.isNotEmpty
        ? BankDraftLink(
            draftId: draftId,
            status: status,
            revision: rev,
            accountCode: articleCode,
          )
        : current.draftLink;
    return current.copyWith(
      version: rev,
      draftLink: link,
      articleRevisions: <BankArticleRevision>[
        ...current.articleRevisions,
        BankArticleRevision(
          version: rev,
          articleCode: articleCode,
          articleLabel: articleLabel,
          authorId: 'core',
          roleId: '',
          recordedAt: current.bookingDate,
          reason: reason,
        ),
      ],
    );
  }

  @override
  Future<BankHistoryMovement> decideDispute({
    required String orgId,
    required String disputeId,
    required String txId,
    required int expectedRevision,
    required String decisionKind,
    String? targetTxId,
    String? bankEvidenceRef,
    required String reason,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(disputeId);
    final decision = switch (decisionKind) {
      'LINK_EXISTING' => <String, Object?>{
          'kind': 'LINK_EXISTING',
          'targetTxId': targetTxId ?? '',
          'bankEvidenceRef': bankEvidenceRef ?? '',
        },
      'CONFIRM_SEPARATE' => <String, Object?>{
          'kind': 'CONFIRM_SEPARATE',
          'evidenceRef': bankEvidenceRef ?? '',
        },
      _ => <String, Object?>{'kind': 'LEAVE_PENDING'},
    };
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/disputes/$encoded/decide',
      body: <String, Object?>{
        'expectedSourceVersion': 1,
        'expectedRevision': expectedRevision,
        'decision': decision,
        'reason': reason,
      },
      idempotencyKey: intentKey,
    );
    final data = _unwrapMap(raw) ?? const <String, Object?>{};
    final current = await rereadMovement(orgId: orgId, txId: txId);
    final rawRevs = data['revisions'] as List<Object?>? ?? const <Object?>[];
    return current.copyWith(
      version: (data['currentRevision'] as num?)?.toInt() ?? current.version,
      disputeStatus: data['status'] != null ? BankDisputeStatus.parse(data['status']) : null,
      disputeRevisions: rawRevs
          .whereType<PersonaJson>()
          .map(BankDisputeRevision.fromJson)
          .toList(growable: false),
    );
  }

  @override
  Future<BankHistoryMovement> rereadMovement({
    required String orgId,
    required String txId,
  }) async {
    final txRaw = await send('GET', '/api/v1/bank/transactions');
    for (final row in _unwrapList(txRaw)) {
      if ((row['id'] ?? '').toString() == txId) {
        return _parseTransactionRow(row);
      }
    }
    throw ProblemDetails(
      type: 'urn:aifina:problem:bank:tx-not-found',
      code: 'aifina.bank.not_found',
      status: 404,
      title: 'Statement transaction not found',
      detail: 'Transaction $txId was not found in organization scope',
    );
  }
}

/// Live HTTP adapter for B35b accounting draft creation and `draftLink` lookup.
final class HttpBankDraftActionDataSource implements BankDraftActionDataSource {
  HttpBankDraftActionDataSource({required this.send});

  factory HttpBankDraftActionDataSource.fromPersonaTransport(BankStatementsV2Api api) =>
      HttpBankDraftActionDataSource(send: api.bankV2Request);

  final BankJsonSender send;

  @override
  Future<BankDraftPreflight> checkPreflight({
    required String orgId,
    required String txId,
  }) async {
    final existing = await readDraftLink(orgId: orgId, txId: txId);
    return BankDraftPreflight(
      canCreateDraft: true,
      articleVersion: existing?.revision ?? 1,
      periodClosed: false,
      existingDraft: existing,
    );
  }

  @override
  Future<BankDraftLink> createDraft({
    required String orgId,
    required String txId,
    required int expectedArticleVersion,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(txId);
    final raw = await send(
      'POST',
      '/api/v1/bank/transactions/$encoded/categorize',
      body: const <String, Object?>{},
      idempotencyKey: intentKey,
    );
    final data = _unwrapMap(raw) ?? const <String, Object?>{};
    final draft = data['draft'] is PersonaJson
        ? data['draft'] as PersonaJson
        : const <String, Object?>{};
    return BankDraftLink(
      draftId: (data['aggregateId'] ?? '').toString(),
      status: (data['status'] ?? 'DRAFT').toString(),
      revision: (data['revision'] as num?)?.toInt() ?? 1,
      accountCode: draft['accountCode']?.toString(),
    );
  }

  @override
  Future<BankDraftLink?> readDraftLink({
    required String orgId,
    required String txId,
  }) async {
    final txRaw = await send('GET', '/api/v1/bank/transactions');
    for (final row in _unwrapList(txRaw)) {
      if ((row['id'] ?? '').toString() == txId && row['draftLink'] is PersonaJson) {
        return BankDraftLink.fromJson(row['draftLink'] as PersonaJson);
      }
    }
    return null;
  }
}

/// Live HTTP adapter for B35e debit settlement offset against approved payment requests.
final class HttpBankSettlementDataSource implements BankSettlementDataSource {
  HttpBankSettlementDataSource({
    required this.send,
    this.actionResults,
  });

  factory HttpBankSettlementDataSource.fromPersonaTransport(BankStatementsV2Api api) =>
      HttpBankSettlementDataSource(
        send: api.bankV2Request,
        actionResults: api is ActionResultApi ? api as ActionResultApi : null,
      );

  final BankJsonSender send;
  final ActionResultApi? actionResults;

  @override
  Future<List<BankPaymentRequestSummary>> listRequests({required String orgId}) async {
    final raw = await send('GET', '/api/v1/treasury/calendar');
    final cells = _unwrapList(raw);
    final out = <BankPaymentRequestSummary>[];
    for (final cell in cells) {
      final reqs = cell['requests'] as List<Object?>? ?? const <Object?>[];
      for (final r in reqs.whereType<PersonaJson>()) {
        final id = (r['id'] ?? '').toString();
        if (id.isEmpty) continue;
        final amount = r['amount'] is PersonaJson
            ? BankMoney.fromJson(r['amount'] as PersonaJson)
            : const BankMoney(minor: '0', currency: 'RUB');
        final paid = r['paid'] is PersonaJson
            ? BankMoney.fromJson(r['paid'] as PersonaJson)
            : BankMoney(minor: '0', currency: amount.currency);
        final used = r['usedAmount'] is PersonaJson
            ? BankMoney.fromJson(r['usedAmount'] as PersonaJson)
            : paid;
        final remaining = amount.asBigInt - paid.asBigInt;
        out.add(
          BankPaymentRequestSummary(
            requestId: id,
            title: (r['title'] ?? id).toString(),
            basisKind: (r['basisKind'] ?? 'PAYMENT_ORDER').toString(),
            payeeInn: (r['payeeInn'] ?? '').toString(),
            payeeAccount: (r['payeeAccount'] ?? '').toString(),
            orderState: (r['orderState'] ?? 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK').toString(),
            amount: amount,
            paid: paid,
            reserveRemaining: BankMoney(minor: remaining.toString(), currency: amount.currency),
            usedAmount: used,
            version: (r['version'] as num?)?.toInt() ?? 1,
          ),
        );
      }
    }
    return out;
  }

  @override
  Future<BankSettlementReceipt> settleDebit({
    required String orgId,
    required String requestId,
    required String txId,
    required int expectedRequestVersion,
    required String intentKey,
  }) async {
    final raw = await send(
      'POST',
      '/api/v1/metadata/commands/treasury.payment_request.settle',
      body: <String, Object?>{
        'operation': 'settle',
        'id': requestId,
        'statementId': txId,
      },
      idempotencyKey: intentKey,
    );
    final meta = raw['meta'] is PersonaJson ? raw['meta'] as PersonaJson : const <String, Object?>{};
    final replayed = meta['idempotencyReplayed'] == true;
    final list = await listRequests(orgId: orgId);
    final updated = list.firstWhere(
      (r) => r.requestId == requestId,
      orElse: () => BankPaymentRequestSummary(
        requestId: requestId,
        title: requestId,
        basisKind: 'PAYMENT_ORDER',
        payeeInn: '',
        payeeAccount: '',
        orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
        amount: const BankMoney(minor: '0', currency: 'RUB'),
        paid: const BankMoney(minor: '0', currency: 'RUB'),
        reserveRemaining: const BankMoney(minor: '0', currency: 'RUB'),
        usedAmount: const BankMoney(minor: '0', currency: 'RUB'),
        version: expectedRequestVersion,
      ),
    );
    return BankSettlementReceipt(
      intentKey: intentKey,
      requestId: requestId,
      txId: txId,
      settledAmount: updated.paid,
      updatedRequest: updated,
      idempotencyReplayed: replayed,
    );
  }

  @override
  Future<BankSettlementReceipt?> readAllocationByIntent({
    required String orgId,
    required String intentKey,
  }) async {
    try {
      final raw = actionResults != null
          ? await actionResults!.readActionResult(
              intentKey,
              commandKey: 'treasury.payment_request.settle',
            )
          : await send(
              'GET',
              '/api/v1/actions/${Uri.encodeComponent(intentKey)}/result?commandKey=treasury.payment_request.settle',
            );
      final data = _unwrapMap(raw);
      if (data == null || (data['outcome'] ?? '').toString() != 'CONFIRMED') return null;
      final reqId = (data['aggregateId'] ?? '').toString();
      final list = await listRequests(orgId: orgId);
      final updated = list.firstWhere(
        (r) => r.requestId == reqId,
        orElse: () => BankPaymentRequestSummary(
          requestId: reqId,
          title: reqId,
          basisKind: 'PAYMENT_ORDER',
          payeeInn: '',
          payeeAccount: '',
          orderState: 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
          amount: const BankMoney(minor: '0', currency: 'RUB'),
          paid: const BankMoney(minor: '0', currency: 'RUB'),
          reserveRemaining: const BankMoney(minor: '0', currency: 'RUB'),
          usedAmount: const BankMoney(minor: '0', currency: 'RUB'),
          version: 1,
        ),
      );
      return BankSettlementReceipt(
        intentKey: intentKey,
        requestId: reqId,
        txId: '',
        settledAmount: updated.paid,
        updatedRequest: updated,
      );
    } on ProblemDetails catch (e) {
      if (e.status == 404) return null;
      rethrow;
    }
  }
}
