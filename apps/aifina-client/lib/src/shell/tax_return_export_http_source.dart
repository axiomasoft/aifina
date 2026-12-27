/// Live HTTP implementation of [TaxReturnExportDataSource] (`J28a`).
///
/// Bound strictly to real `crates/aifina-api` routes:
/// - `GET /api/v1/metadata/views/ru.tks.outbox?filters=%7B%7D`
/// - `GET /api/v1/metadata/views/ru.tks.export?filters=...`
/// - `GET /api/v1/docs/archive/{docId}/manifest`
///
/// Strictly read-only (zero `ru.tks.submit` / signing / push calls) and zero
/// `double`/`num` for money. Filters sent to `ru.tks.export` match the backend
/// `#[serde(rename_all = "camelCase", deny_unknown_fields)]` target contract.
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'tax_return_export_controller.dart';

ProblemDetails _orgMismatch(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.authz.access_denied',
  status: 403,
  title: 'Forbidden',
  detail: detail,
  retryable: false,
);

ProblemDetails _invalidPayload(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_export',
  code: 'aifina.client.invalid_response',
  status: 502,
  title: 'Invalid server response',
  detail: detail,
  retryable: false,
);

Object? _unwrapEnvelopeData(Map<String, Object?> raw) {
  if (raw.containsKey('data')) return raw['data'];
  return raw;
}

String _strField(Map<Object?, Object?> row, String key) {
  final value = row[key];
  return value is String ? value.trim() : '';
}

TaxReturnStatus _statusFromOutboxState(String rawState) => switch (rawState.toUpperCase()) {
  'FILED_LOCKED' || 'ACCEPTED' || 'SENT' || 'RECEIPTED' || 'SUBMITTED' =>
    TaxReturnStatus.filedLocked,
  'REJECTED' => TaxReturnStatus.rejected,
  'READY_FOR_SIGN' => TaxReturnStatus.readyForSign,
  _ => TaxReturnStatus.draft,
};

final RegExp _kSha256HexRe = RegExp(r'^[0-9a-f]{64}$');
final RegExp _kMinorStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');

/// Strictly read-only HTTP data source over `aifina-api` for tax return export (`J28a`).
final class HttpTaxReturnExportDataSource implements TaxReturnExportDataSource {
  HttpTaxReturnExportDataSource(
    this._api, {
    this.archiveDocumentId,
    this.currency = 'RUB',
  });

  final HttpPersonaTransport _api;
  final String? archiveDocumentId;
  final String currency;

  final Map<String, ({String orgId, String returnId, String expectedContentSha256})>
      _attemptTargets =
      <String, ({String orgId, String returnId, String expectedContentSha256})>{};

  void clearAttempts() => _attemptTargets.clear();

  @override
  Future<List<TaxReturnSnapshotItem>> listSnapshots({
    required String orgId,
    required String permissionsVersion,
  }) async {
    final raw = await _api.request(
      'metadata/views/ru.tks.outbox?filters=${Uri.encodeQueryComponent('{}')}',
    );
    final data = _unwrapEnvelopeData(raw);
    if (data is Map<Object?, Object?>) {
      final respOrg = _strField(data, 'orgId');
      if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
        throw _orgMismatch('Tax return outbox belongs to a different organization.');
      }
    }
    if (data is! List<Object?>) {
      throw _invalidPayload('ru.tks.outbox response did not contain a list of records.');
    }
    final items = <TaxReturnSnapshotItem>[];
    for (final entry in data) {
      if (entry is! Map<Object?, Object?>) continue;
      final rowOrg = _strField(entry, 'orgId');
      if (orgId.isNotEmpty && rowOrg.isNotEmpty && rowOrg != orgId) {
        throw _orgMismatch('Tax return outbox contains a record from a different organization.');
      }
      final snapshotId = _strField(entry, 'snapshot_id').isNotEmpty
          ? _strField(entry, 'snapshot_id')
          : _strField(entry, 'snapshotId');
      if (snapshotId.isEmpty) continue;
      final digest = _strField(entry, 'artifact_sha256').isNotEmpty
          ? _strField(entry, 'artifact_sha256')
          : _strField(entry, 'artifactSha256');
      final state = _strField(entry, 'state');
      final docflowId = _strField(entry, 'operator_docflow_id').isNotEmpty
          ? _strField(entry, 'operator_docflow_id')
          : _strField(entry, 'operatorDocflowId');
      final operatorName = _strField(entry, 'operator_name').isNotEmpty
          ? _strField(entry, 'operator_name')
          : _strField(entry, 'operatorName');
      final receiptId = docflowId.isNotEmpty ? docflowId : _strField(entry, 'id');
      final rawBase = _strField(entry, 'baseMinor');
      final rawTax = _strField(entry, 'taxMinor');
      items.add(
        TaxReturnSnapshotItem(
          returnId: snapshotId,
          label: snapshotId,
          orgId: rowOrg.isNotEmpty ? rowOrg : orgId,
          formKnd: _strField(entry, 'formKnd'),
          formVersion: _strField(entry, 'formVersion'),
          reportingPeriod: _strField(entry, 'reportingPeriod'),
          monthSlice: state,
          ruleRevision: operatorName,
          status: _statusFromOutboxState(state),
          contentSha256: _kSha256HexRe.hasMatch(digest) ? digest : '',
          baseAmount: TaxReturnMoney(
            minor: _kMinorStrRe.hasMatch(rawBase) ? rawBase : '',
            currency: currency,
          ),
          taxAmount: TaxReturnMoney(
            minor: _kMinorStrRe.hasMatch(rawTax) ? rawTax : '',
            currency: currency,
          ),
          receiptId: receiptId,
          registers: const <TaxReturnRegisterLink>[],
        ),
      );
    }
    return items;
  }

  @override
  Future<Map<String, Object?>> exportReturn({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
    required String attemptKey,
    required String permissionsVersion,
  }) async {
    _attemptTargets[attemptKey] = (
      orgId: orgId,
      returnId: returnId,
      expectedContentSha256: expectedContentSha256,
    );
    return _fetchExport(
      orgId: orgId,
      returnId: returnId,
      expectedContentSha256: expectedContentSha256,
    );
  }

  @override
  Future<Map<String, Object?>?> reconcileExport({
    required String orgId,
    required String attemptKey,
    required String permissionsVersion,
  }) async {
    final target = _attemptTargets[attemptKey];
    if (target == null || (orgId.isNotEmpty && target.orgId.isNotEmpty && target.orgId != orgId)) {
      return null;
    }
    return _fetchExport(
      orgId: orgId,
      returnId: target.returnId,
      expectedContentSha256: target.expectedContentSha256,
    );
  }

  Future<Map<String, Object?>> _fetchExport({
    required String orgId,
    required String returnId,
    required String expectedContentSha256,
  }) async {
    final filters = <String, Object?>{
      'returnId': returnId,
      if (expectedContentSha256.isNotEmpty) 'expectedContentSha256': expectedContentSha256,
    };
    final raw = await _api.request(
      'metadata/views/$kTaxReturnExportViewKey'
      '?filters=${Uri.encodeQueryComponent(jsonEncode(filters))}',
    );
    final unwrapped = _unwrapEnvelopeData(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalidPayload('ru.tks.export response did not contain a JSON object.');
    }
    final payload = Map<String, Object?>.from(unwrapped);
    final respOrg = _strField(payload, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch('ru.tks.export response belongs to a different organization.');
    }
    // Validate required fields and SHA shape immediately before handing back to the controller.
    final artifact = TaxReturnExportArtifact.fromWire(payload);
    if (artifact.aggregateId != returnId ||
        (expectedContentSha256.isNotEmpty &&
            artifact.contentSha256 != expectedContentSha256)) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:tax:return_binding_mismatch',
        code: 'aifina.tax.return_binding_mismatch',
        status: 409,
        title: 'Return binding mismatch',
        detail: kTaxReturnBindingMismatchMsg,
      );
    }
    return payload;
  }

  @override
  Future<TaxReturnArchiveSummary> inspectArchive({
    required String orgId,
    required String permissionsVersion,
  }) async {
    final docId = archiveDocumentId?.trim() ?? '';
    if (docId.isEmpty) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:authz:archive_denied',
        code: 'aifina.authz.access_denied',
        status: 403,
        title: 'Forbidden',
        detail: kTaxReturnArchiveDeniedMsg,
      );
    }
    final raw = await _api.request(
      'docs/archive/${Uri.encodeComponent(docId)}/manifest',
    );
    final unwrapped = _unwrapEnvelopeData(raw);
    if (unwrapped is! Map<Object?, Object?>) {
      throw _invalidPayload('Archive manifest response did not contain a JSON object.');
    }
    final manifest = Map<String, Object?>.from(unwrapped);
    final respOrg = _strField(manifest, 'orgId');
    if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch('Archive manifest belongs to a different organization.');
    }
    final archiveId = _strField(manifest, 'manifestId').isNotEmpty
        ? _strField(manifest, 'manifestId')
        : (_strField(manifest, 'id').isNotEmpty ? _strField(manifest, 'id') : docId);
    final originals = manifest['originals'];
    final rawCount = manifest['originalCount'];
    final originalCount = rawCount is int
        ? rawCount
        : (originals is List ? originals.length : 0);
    final rawTotal = _strField(manifest, 'totalMinor');
    final totalMinor = _kMinorStrRe.hasMatch(rawTotal) ? rawTotal : '';
    final curr = _strField(manifest, 'currency').isNotEmpty
        ? _strField(manifest, 'currency')
        : currency;
    return TaxReturnArchiveSummary(
      archiveId: archiveId,
      originalCount: originalCount,
      totalMinor: totalMinor,
      currency: curr,
    );
  }
}
