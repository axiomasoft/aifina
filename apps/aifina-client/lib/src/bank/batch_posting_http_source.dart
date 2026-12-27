/// Live HTTP adapter for B57a confirmed batch posting outcome and recovery
/// backed by `crates/aifina-api/src/routes/bank_statements.rs`:
/// - `POST /api/v1/bank/statements/posting-batches` (`doc.primary.post`)
/// - `GET  /api/v1/bank/statements/posting-batches/{intentKey}` (`bank.statement.read`)
///
/// Zero `double`/`num` for money, zero fake/simulated fallback responses.
library;

import '../transport/aifina_transport.dart';
import 'bank_history_http_source.dart' show BankJsonSender;
import 'batch_posting_models.dart';

/// Port for reading durable batch posting history and executing separate confirmed posting.
abstract interface class BatchPostingDataSource {
  Future<PostingBatchRecord> readBatchStatus({
    required String orgId,
    required String intentKey,
  });

  Future<PostingBatchRecord> postConfirmedBatch({
    required String orgId,
    required String intentKey,
    required String queueIntentKey,
    String? priorBatchIntentKey,
    required List<ConfirmedQueueItem> confirmedItems,
    required String confirmedDigest,
    bool? postingEnabled,
    required int postedAtMs,
  });
}

BatchJson _unwrapMap(PersonaJson raw) {
  final data = raw['data'];
  if (data is Map<Object?, Object?>) {
    return data.map((k, v) => MapEntry(k.toString(), v));
  }
  return raw;
}

/// Live HTTP implementation of [BatchPostingDataSource] matching `bank_statements.rs`.
final class HttpBatchPostingDataSource implements BatchPostingDataSource {
  HttpBatchPostingDataSource({
    required this.send,
    String Function()? clientVersionProvider,
  }) : _clientVersionProvider = clientVersionProvider;

  factory HttpBatchPostingDataSource.fromPersonaTransport(
    BankStatementsV2Api api, {
    String Function()? clientVersionProvider,
  }) =>
      HttpBatchPostingDataSource(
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
  Future<PostingBatchRecord> readBatchStatus({
    required String orgId,
    required String intentKey,
  }) async {
    final encoded = Uri.encodeComponent(intentKey);
    final raw = await send(
      'GET',
      '/api/v1/bank/statements/posting-batches/$encoded',
      clientVersion: _clientVersion,
    );
    return PostingBatchRecord.fromJson(_unwrapMap(raw));
  }

  @override
  Future<PostingBatchRecord> postConfirmedBatch({
    required String orgId,
    required String intentKey,
    required String queueIntentKey,
    String? priorBatchIntentKey,
    required List<ConfirmedQueueItem> confirmedItems,
    required String confirmedDigest,
    bool? postingEnabled,
    required int postedAtMs,
  }) async {
    final raw = await send(
      'POST',
      '/api/v1/bank/statements/posting-batches',
      body: <String, Object?>{
        'intentKey': intentKey,
        'queueIntentKey': queueIntentKey,
        if (priorBatchIntentKey != null) 'priorBatchIntentKey': priorBatchIntentKey,
        'confirmedItems': confirmedItems.map((e) => e.toJson()).toList(growable: false),
        'confirmedDigest': confirmedDigest,
        if (postingEnabled != null) 'postingEnabled': postingEnabled,
        'postedAtMs': postedAtMs,
      },
      idempotencyKey: intentKey,
      clientVersion: _clientVersion,
    );
    return PostingBatchRecord.fromJson(_unwrapMap(raw));
  }
}
