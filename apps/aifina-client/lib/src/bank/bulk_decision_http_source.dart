/// Live HTTP adapter for B56a bulk statement decision review, acceptance,
/// and posting queue handoff backed by `crates/aifina-api/src/routes/bank_statements.rs`:
/// - `POST /api/v1/bank/statements/selection-reviews`
/// - `POST /api/v1/bank/statements/selection-reviews/{reviewId}/compare`
/// - `POST /api/v1/bank/statements/selection-accepts`
/// - `GET  /api/v1/bank/statements/selection-accepts/{intentKey}`
/// - `POST /api/v1/bank/statements/posting-queues`
/// - `GET  /api/v1/bank/statements/posting-queues/{intentKey}`
///
/// Zero `double`/`num` for money, zero fake/simulated fallback responses.
library;

import '../transport/aifina_transport.dart';
import 'bank_history_http_source.dart' show BankJsonSender;
import 'bulk_decision_models.dart';

/// Port for bulk statement decision review, comparison, acceptance, and queue handoff.
abstract interface class BulkDecisionDataSource {
  Future<SelectionReviewSnapshot> createReview({
    required String orgId,
    required String connectionId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    required String criterion,
    required String intentKey,
    required List<BulkRowProposal> proposals,
    required int createdAtMs,
  });

  Future<ReviewComparisonReport> compareReview({
    required String orgId,
    required String reviewId,
    required List<BulkRowProposal> currentProposals,
  });

  Future<SelectionAcceptRecord> acceptSelection({
    required String orgId,
    required String reviewId,
    required String expectedSnapshotDigest,
    required String intentKey,
    List<String>? selectedTxIds,
    required List<BulkRowProposal> currentProposals,
    bool? batchEnabled,
    required int decidedAtMs,
  });

  Future<SelectionAcceptRecord> readAcceptStatus({
    required String orgId,
    required String intentKey,
  });

  Future<PostingQueueRecord> enqueuePostingQueue({
    required String orgId,
    required String intentKey,
    required List<String> acceptIntentKeys,
    List<String>? selectedTxIds,
    Map<String, String>? expectedDraftIds,
    bool? queueEnabled,
    required int queuedAtMs,
  });

  Future<PostingQueueRecord> readPostingQueueStatus({
    required String orgId,
    required String intentKey,
  });
}

BulkJson _unwrapMap(PersonaJson raw) {
  final data = raw['data'];
  if (data is Map<Object?, Object?>) {
    return data.map((k, v) => MapEntry(k.toString(), v));
  }
  return raw;
}

/// Live HTTP implementation of [BulkDecisionDataSource] matching `bank_statements.rs`.
final class HttpBulkDecisionDataSource implements BulkDecisionDataSource {
  HttpBulkDecisionDataSource({
    required this.send,
    String Function()? clientVersionProvider,
  }) : _clientVersionProvider = clientVersionProvider;

  factory HttpBulkDecisionDataSource.fromPersonaTransport(
    BankStatementsV2Api api, {
    String Function()? clientVersionProvider,
  }) =>
      HttpBulkDecisionDataSource(
        send: api.bankV2Request,
        clientVersionProvider: clientVersionProvider,
      );

  final BankJsonSender send;
  final String Function()? _clientVersionProvider;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  @override
  Future<SelectionReviewSnapshot> createReview({
    required String orgId,
    required String connectionId,
    required String accountId,
    required String periodStart,
    required String periodEnd,
    required String criterion,
    required String intentKey,
    required List<BulkRowProposal> proposals,
    required int createdAtMs,
  }) async {
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/selection-reviews',
      body: <String, Object?>{
        'connectionId': connectionId,
        'accountId': accountId,
        'period': <String, Object?>{'start': periodStart, 'end': periodEnd},
        'criterion': criterion,
        'intentKey': intentKey,
        'proposals': proposals.map((p) => p.toJson()).toList(growable: false),
        'createdAtMs': createdAtMs,
      },
      idempotencyKey: intentKey,
      clientVersion: _clientVersion,
    );
    return SelectionReviewSnapshot.fromJson(_unwrapMap(raw));
  }

  @override
  Future<ReviewComparisonReport> compareReview({
    required String orgId,
    required String reviewId,
    required List<BulkRowProposal> currentProposals,
  }) async {
    final encoded = Uri.encodeComponent(reviewId);
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/selection-reviews/$encoded/compare',
      body: <String, Object?>{
        'currentProposals': currentProposals.map((p) => p.toJson()).toList(growable: false),
      },
      clientVersion: _clientVersion,
    );
    return ReviewComparisonReport.fromJson(_unwrapMap(raw));
  }

  @override
  Future<SelectionAcceptRecord> acceptSelection({
    required String orgId,
    required String reviewId,
    required String expectedSnapshotDigest,
    required String intentKey,
    List<String>? selectedTxIds,
    required List<BulkRowProposal> currentProposals,
    bool? batchEnabled,
    required int decidedAtMs,
  }) async {
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/selection-accepts',
      body: <String, Object?>{
        'reviewId': reviewId,
        'expectedSnapshotDigest': expectedSnapshotDigest,
        'intentKey': intentKey,
        if (selectedTxIds != null) 'selectedTxIds': selectedTxIds,
        'currentProposals': currentProposals.map((p) => p.toJson()).toList(growable: false),
        if (batchEnabled != null) 'batchEnabled': batchEnabled,
        'decidedAtMs': decidedAtMs,
      },
      idempotencyKey: intentKey,
      clientVersion: _clientVersion,
    );
    return SelectionAcceptRecord.fromJson(_unwrapMap(raw));
  }

  @override
  Future<SelectionAcceptRecord> readAcceptStatus({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final raw = await send(
      'GET',
      '/api/v1/bank/statements/selection-accepts/$encoded',
      clientVersion: _clientVersion,
    );
    return SelectionAcceptRecord.fromJson(_unwrapMap(raw));
  }

  @override
  Future<PostingQueueRecord> enqueuePostingQueue({
    required String orgId,
    required String intentKey,
    required List<String> acceptIntentKeys,
    List<String>? selectedTxIds,
    Map<String, String>? expectedDraftIds,
    bool? queueEnabled,
    required int queuedAtMs,
  }) async {
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/posting-queues',
      body: <String, Object?>{
        'intentKey': intentKey,
        'acceptIntentKeys': acceptIntentKeys,
        if (selectedTxIds != null) 'selectedTxIds': selectedTxIds,
        if (expectedDraftIds != null && expectedDraftIds.isNotEmpty)
          'expectedDraftIds': expectedDraftIds,
        if (queueEnabled != null) 'queueEnabled': queueEnabled,
        'queuedAtMs': queuedAtMs,
      },
      idempotencyKey: intentKey,
      clientVersion: _clientVersion,
    );
    return PostingQueueRecord.fromJson(_unwrapMap(raw));
  }

  @override
  Future<PostingQueueRecord> readPostingQueueStatus({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final raw = await send(
      'GET',
      '/api/v1/bank/statements/posting-queues/$encoded',
      clientVersion: _clientVersion,
    );
    return PostingQueueRecord.fromJson(_unwrapMap(raw));
  }
}
