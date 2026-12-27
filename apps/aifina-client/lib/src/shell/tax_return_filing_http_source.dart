/// Live HTTP implementation of [TaxReturnFilingDataSource] (`J29a`) and
/// [TaxReturnSubmitDataSource] (`J29c`).
///
/// Bound strictly to real `crates/aifina-api` routes:
/// - `GET /api/v1/metadata/views/ru.tks.prepare?filters=...`
/// - `POST /api/v1/tax/returns/{returnId}/submit`
/// - `GET /api/v1/actions/{attemptKey}/result`
///
/// Filters/bodies match `#[serde(rename_all = "camelCase", deny_unknown_fields)]` in
/// `crates/aifina-store-sqlite/src/engines/tks/submission_orchestrator.rs`.
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'tax_return_filing_models.dart';

Object? _unwrapEnvelopeData(Map<String, Object?> raw) =>
    raw.containsKey('data') ? raw['data'] : raw;

String _str(Map<Object?, Object?> map, String key) {
  final value = map[key];
  return value is String ? value.trim() : '';
}

ProblemDetails _orgMismatch(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.authz.access_denied',
  status: 403,
  title: 'Forbidden',
  detail: detail,
);

ProblemDetails _invalidPayload(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_prepare',
  code: 'aifina.client.invalid_response',
  status: 502,
  title: 'Invalid server response',
  detail: detail,
);

final class HttpTaxReturnFilingDataSource
    implements TaxReturnFilingDataSource, TaxReturnSubmitDataSource {
  HttpTaxReturnFilingDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<TaxReturnPrepareContext> prepareForSigning({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    String authorityCode = '',
  }) async {
    final filters = <String, Object?>{
      'returnId': returnId,
      if (expectedContentSha256.isNotEmpty)
        'expectedContentSha256': expectedContentSha256,
      if (authorityCode.isNotEmpty) 'authorityCode': authorityCode,
    };
    final raw = await _api.request(
      'metadata/views/$kTaxReturnPrepareViewKey'
      '?filters=${Uri.encodeQueryComponent(jsonEncode(filters))}',
    );
    final unwrapped = _unwrapEnvelopeData(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalidPayload('ru.tks.prepare response did not contain a JSON object.');
    }
    final payload = Map<String, Object?>.from(unwrapped);
    final respOrg = _str(payload, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch(kTaxFilingMsgOrgMismatch);
    }
    final ctx = TaxReturnPrepareContext.fromWire(payload);
    if (ctx.aggregateId != returnId ||
        (expectedContentSha256.isNotEmpty &&
            ctx.contentSha256 != expectedContentSha256)) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:tax:return_binding_mismatch',
        code: 'aifina.tax.return_binding_mismatch',
        status: 409,
        title: 'Return binding mismatch',
        detail: kTaxFilingMsgBindingMismatch,
      );
    }
    return ctx;
  }

  @override
  Future<TaxReturnSubmitResult> submitSignedReturn({
    required String orgId,
    required String returnId,
    required String submissionId,
    required String attemptKey,
    required String authorityCode,
    required String signatureB64,
    required String humanProofToken,
    TaxReturnMchdAttachment? mchd,
  }) async {
    if (!isValidTaxId(returnId) || !isValidTaxId(submissionId)) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:validation:invalid_tax_id',
        code: 'aifina.validation.invalid_payload',
        status: 422,
        title: 'Invalid TaxId',
        detail: kTaxFilingMsgBadTaxId,
      );
    }
    if (humanProofToken.trim().isEmpty) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:missing_proof',
        code: 'aifina.auth.ai_execution_forbidden',
        status: 403,
        title: 'Human approval required',
        detail: kTaxFilingMsgMissingHumanProof,
      );
    }
    final payload = <String, Object?>{
      'returnId': returnId,
      'submissionId': submissionId,
      'authorityCode': authorityCode,
      'signatureB64': signatureB64,
      if (mchd != null) 'mchd': mchd.toJson(),
    };
    final raw = await _api.request(
      'tax/returns/${Uri.encodeComponent(returnId)}/submit',
      body: payload,
      key: attemptKey,
      extraHeaders: <String, String>{
        'X-Human-Actor-Proof': humanProofToken.trim(),
        'X-Aifina-Client-Version': '1.0',
        if (orgId.isNotEmpty) 'X-Aifina-Org-Id': orgId,
      },
    );
    final unwrapped = _unwrapEnvelopeData(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalidPayload('submit response did not contain a JSON object.');
    }
    final data = Map<String, Object?>.from(unwrapped);
    final respOrg = _str(data, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch(kTaxFilingMsgOrgMismatch);
    }
    final retId = _str(data, 'returnId').isNotEmpty ? _str(data, 'returnId') : returnId;
    if (retId != returnId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:tax:return_binding_mismatch',
        code: 'aifina.tax.return_binding_mismatch',
        status: 409,
        title: 'Return binding mismatch',
        detail: kTaxFilingMsgBindingMismatch,
      );
    }
    final meta = raw['meta'] is Map<Object?, Object?>
        ? Map<String, Object?>.from(raw['meta']! as Map<Object?, Object?>)
        : const <String, Object?>{};
    final aggId = _str(data, 'aggregateId').isNotEmpty ? _str(data, 'aggregateId') : submissionId;
    final statusRaw = _str(data, 'status').isNotEmpty ? _str(data, 'status') : 'QUEUED';
    final cmdReceiptId = _str(meta, 'cmdReceiptId').isNotEmpty
        ? _str(meta, 'cmdReceiptId')
        : _str(meta, 'cmd_receipt_id');
    return TaxReturnSubmitResult(
      aggregateId: aggId,
      attemptKey: _str(data, 'attemptKey').isNotEmpty ? _str(data, 'attemptKey') : attemptKey,
      returnId: retId,
      artifactSha256: _str(data, 'artifactSha256'),
      status: statusRaw,
      // Queue admission (201) never confirms external operator delivery.
      deliveryConfirmed: false,
      operatorVerified: false,
      cmdReceiptId: cmdReceiptId,
      idempotencyReplayed: meta['idempotencyReplayed'] == true || meta['idempotency_replayed'] == true,
    );
  }

  @override
  Future<TaxReturnReceiptLookup> lookupReceiptByKey({
    required String orgId,
    required String attemptKey,
  }) async {
    try {
      final raw = await _api.request(
        'actions/${Uri.encodeComponent(attemptKey)}/result',
        extraHeaders: <String, String>{
          'X-Aifina-Client-Version': '1.0',
          if (orgId.isNotEmpty) 'X-Aifina-Org-Id': orgId,
        },
      );
      final unwrapped = _unwrapEnvelopeData(raw);
      if (unwrapped is! Map<Object?, Object?>) {
        throw _invalidPayload('action result response did not contain a JSON object.');
      }
      final data = Map<String, Object?>.from(unwrapped);
      final respOrg = _str(data, 'orgId');
      if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
        throw _orgMismatch(kTaxFilingMsgOrgMismatch);
      }
      final rawEffects = data['effects'];
      return TaxReturnReceiptLookup(
        result: TaxReceiptLookupResult.parse(_str(data, 'result')),
        attemptKey: _str(data, 'attemptKey').isNotEmpty ? _str(data, 'attemptKey') : attemptKey,
        submissionId: _str(data, 'submissionId').isNotEmpty
            ? _str(data, 'submissionId')
            : _str(data, 'objectId'),
        returnId: _str(data, 'returnId'),
        deliveryConfirmed: data['deliveryConfirmed'] == true,
        operatorVerified: data['operatorVerified'] == true,
        retryAllowed: data['retryAllowed'] == true,
        cancelAllowed: data['cancelAllowed'] == true,
        receiptId: _str(data, 'receiptId'),
        effects: rawEffects is int ? rawEffects : 0,
        code: _str(data, 'code'),
      );
    } on ProblemDetails catch (error) {
      if (error.status == 404) {
        return TaxReturnReceiptLookup(
          result: TaxReceiptLookupResult.notFound,
          attemptKey: attemptKey,
          submissionId: '',
          returnId: '',
          deliveryConfirmed: false,
          operatorVerified: false,
          retryAllowed: false,
          cancelAllowed: false,
          receiptId: '',
          effects: 0,
          code: 'aifina.action.not_found',
        );
      }
      rethrow;
    }
  }
}
