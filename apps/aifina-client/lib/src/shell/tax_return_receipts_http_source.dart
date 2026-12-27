/// Live HTTP implementation of [TaxReturnReceiptsDataSource] (`J30a`).
///
/// Bound strictly to real `crates/aifina-api` routes:
/// - `GET /api/v1/tax/returns/history?attemptKey=...&submissionId=...&returnId=...`
/// - `GET /api/v1/metadata/views/ru.tks.outbox.page?filters=...`
///
/// Strictly read-only: zero outbound dispatch triggers, zero signing calls.
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'tax_return_filing_models.dart';
import 'tax_return_receipts_controller.dart';

Object? _unwrap(Map<String, Object?> raw) =>
    raw.containsKey('data') ? raw['data'] : raw;

String _str(Map<Object?, Object?> map, String key) {
  final value = map[key];
  return value is String ? value.trim() : '';
}

ProblemDetails _invalid(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_receipts',
  code: 'aifina.client.invalid_response',
  status: 502,
  title: 'Invalid server response',
  detail: detail,
);

ProblemDetails _orgMismatch() => const ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.authz.access_denied',
  status: 403,
  title: 'Forbidden',
  detail: kTaxFilingMsgOrgMismatch,
);

final class HttpTaxReturnReceiptsDataSource implements TaxReturnReceiptsDataSource {
  HttpTaxReturnReceiptsDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<TaxReceiptHistoryResult> lookupHistory({
    required String orgId,
    String attemptKey = '',
    String submissionId = '',
    String returnId = '',
  }) async {
    final params = <String, String>{
      if (attemptKey.trim().isNotEmpty) 'attemptKey': attemptKey.trim(),
      if (submissionId.trim().isNotEmpty) 'submissionId': submissionId.trim(),
      if (returnId.trim().isNotEmpty) 'returnId': returnId.trim(),
    };
    final query = params.entries
        .map((e) => '${Uri.encodeQueryComponent(e.key)}=${Uri.encodeQueryComponent(e.value)}')
        .join('&');
    final raw = await _api.request('$kTaxReceiptsHistoryPath?$query');
    final unwrapped = _unwrap(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalid('ru.tks.history response did not contain a JSON object.');
    }
    final data = Map<String, Object?>.from(unwrapped);
    final respOrg = _str(data, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch();
    }
    final rawItems = data['items'];
    if (rawItems is! List) {
      throw _invalid('ru.tks.history response did not contain items array.');
    }
    final items = <TaxReceiptHistoryItem>[];
    for (final entry in rawItems) {
      if (entry is! Map<Object?, Object?>) continue;
      final rowOrg = _str(entry, 'orgId');
      if (orgId.isNotEmpty && rowOrg.isNotEmpty && rowOrg != orgId) {
        throw _orgMismatch();
      }
      items.add(TaxReceiptHistoryItem.fromWire(entry));
    }
    final checked = data['checkedAtMs'];
    return TaxReceiptHistoryResult(
      items: items,
      checkedAtMs: checked is int ? checked : null,
      outboundTriggered: data['outboundTriggered'] == true,
      signingRequired: data['signingRequired'] == true,
    );
  }

  @override
  Future<TaxOutboxPageResult> loadOutboxPage({
    required String orgId,
    String afterId = '',
    int limit = 100,
  }) async {
    final filters = <String, Object?>{
      'limit': limit,
      if (afterId.trim().isNotEmpty) 'afterId': afterId.trim(),
    };
    final raw = await _api.request(
      'metadata/views/$kTaxReceiptsOutboxPageView'
      '?filters=${Uri.encodeQueryComponent(jsonEncode(filters))}',
    );
    final unwrapped = _unwrap(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalid('ru.tks.outbox.page response did not contain a JSON object.');
    }
    final data = Map<String, Object?>.from(unwrapped);
    final respOrg = _str(data, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch();
    }
    final rawItems = data['items'];
    if (rawItems is! List) {
      throw _invalid('ru.tks.outbox.page response did not contain items array.');
    }
    final items = <TaxOutboxRow>[];
    for (final entry in rawItems) {
      if (entry is! Map<Object?, Object?>) continue;
      final rowOrg = _str(entry, 'orgId');
      if (orgId.isNotEmpty && rowOrg.isNotEmpty && rowOrg != orgId) {
        throw _orgMismatch();
      }
      items.add(TaxOutboxRow.fromWire(entry));
    }
    final rawCursor = data['nextCursor'];
    final reqLimit = data['requestedLimit'];
    return TaxOutboxPageResult(
      items: items,
      nextCursor: rawCursor is String ? rawCursor : null,
      hasMore: data['hasMore'] == true,
      complete: data['complete'] != false,
      requestedLimit: reqLimit is int ? reqLimit : limit,
    );
  }
}
