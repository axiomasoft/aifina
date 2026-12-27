/// Transport adapters for «Группа компаний → Показать состав» (B53a).
///
/// - [HttpHoldingConsolidationDataSource] calls `POST /api/v1/reports/holding/consolidated`
///   matching accepted B52a (`holding_consolidated.rs`).
/// - [NativeHoldingConsolidationDataSource] calls `queryMetadata('holding.consolidated', ...)`
///   over FRB v2 matching accepted B52b (`holding_snapshot.rs`).
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'holding_consolidation_models.dart';

abstract interface class HoldingConsolidationDataSource {
  Future<HoldingConsolidatedEnvelope> readConsolidated(
    HoldingScopeContext scope,
    HoldingQueryInput input,
  );
}

final class HttpHoldingConsolidationDataSource implements HoldingConsolidationDataSource {
  const HttpHoldingConsolidationDataSource(this._api);

  final HoldingConsolidatedApi _api;

  @override
  Future<HoldingConsolidatedEnvelope> readConsolidated(
    HoldingScopeContext scope,
    HoldingQueryInput input,
  ) async {
    final body = await _api.readHoldingConsolidated(
      input.toHttpBody(),
      clientVersion: input.clientVersion,
    );
    return parseHoldingEnvelope(body);
  }
}

typedef HoldingMetadataQuery = Future<PersonaJson> Function(
  String viewKey,
  String filtersJson,
);

final class NativeHoldingConsolidationDataSource implements HoldingConsolidationDataSource {
  NativeHoldingConsolidationDataSource(FrbNativeRustBridgeInvoker invoker)
    : _query = invoker.readMigration;

  const NativeHoldingConsolidationDataSource.withQuery(this._query);

  factory NativeHoldingConsolidationDataSource.fromNativeTransport(
    NativePersonaTransport transport,
  ) => NativeHoldingConsolidationDataSource.withQuery(transport.queryHoldingMetadata);

  final HoldingMetadataQuery _query;

  @override
  Future<HoldingConsolidatedEnvelope> readConsolidated(
    HoldingScopeContext scope,
    HoldingQueryInput input,
  ) async {
    final raw = await _query(
      kHoldingViewKey,
      jsonEncode(input.toBridgeFilter()),
    );
    return parseHoldingEnvelope(raw);
  }
}
