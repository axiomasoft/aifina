/// Default HTTP adapter wired to exact `I36a` backend routes (`/api/v1/org/archive/exports/*`).
///
/// Mirrors `crates/aifina-api/src/routes/org_archive.rs` field-for-field, sends
/// `Idempotency-Key` headers matching Barrier 6 (`16..=128` printable ASCII),
/// and preserves `lastConfirmedOp` from RFC 9457 problem payloads (scrubbed on `org_mismatch`).
library;

import '../transport/aifina_transport.dart';
import 'org_archive_controller.dart';

String _reqStr(Map<Object?, Object?> map, String key) {
  final v = map[key];
  return v is String ? v : '';
}

int _reqInt(Map<Object?, Object?> map, String key) {
  final v = map[key];
  return v is int ? v : 0;
}

int? _optInt(Map<Object?, Object?> map, String key) {
  final v = map[key];
  return v is int ? v : null;
}

String? _optStr(Map<Object?, Object?> map, String key) {
  final v = map[key];
  return v is String && v.isNotEmpty ? v : null;
}

ArchiveExportSummary _parseSummary(Map<Object?, Object?> map) {
  final lastOp = ArchiveLastConfirmedOp.fromJson(map['lastConfirmedOp']) ??
      const ArchiveLastConfirmedOp(opId: '', position: 0);
  return ArchiveExportSummary(
    exportId: _reqStr(map, 'exportId'),
    orgId: _reqStr(map, 'orgId'),
    requiredCapability: _reqStr(map, 'requiredCapability'),
    bundleVersion: _reqStr(map, 'bundleVersion'),
    snapshotPosition: _reqInt(map, 'snapshotPosition'),
    manifestBlake3Hex: _reqStr(map, 'manifestBlake3Hex'),
    grantVersion: _reqInt(map, 'grantVersion'),
    grantedToActorId: _reqStr(map, 'grantedToActorId'),
    grantedToRoleId: _reqStr(map, 'grantedToRoleId'),
    partCount: _reqInt(map, 'partCount'),
    expiresAtUtc: _reqInt(map, 'expiresAtUtc'),
    postTerminationAuthRef: _optStr(map, 'postTerminationAuthRef'),
    lastConfirmedOp: lastOp,
    closed: map['closed'] == true,
    grantActive: map['grantActive'] == true,
    serviceTerminated: map['serviceTerminated'] == true,
    salesActivated: map['salesActivated'] == true,
    writeAccessEnabled: map['writeAccessEnabled'] == true,
    archiveSizeBytes: _optInt(map, 'archiveSizeBytes'),
    createdAtUtc: _optInt(map, 'createdAtUtc'),
    completeness: _optStr(map, 'completeness'),
    retrievalMode: _optStr(map, 'retrievalMode'),
    documentCount: _optInt(map, 'documentCount'),
    artifactCount: _optInt(map, 'artifactCount'),
    pendingQueueCount: _optInt(map, 'pendingQueueCount'),
    controlTotalMinor: _optStr(map, 'controlTotalMinor'),
    currency: _optStr(map, 'currency'),
  );
}

ArchiveExportHistory _parseHistory(Map<Object?, Object?> map) {
  final rawEvents = map['events'];
  final events = <ArchiveAuditEntry>[];
  if (rawEvents is List<Object?>) {
    for (final item in rawEvents) {
      if (item is! Map<Object?, Object?>) continue;
      final lastOp = ArchiveLastConfirmedOp.fromJson(item['lastConfirmedOp']) ??
          const ArchiveLastConfirmedOp(opId: '', position: 0);
      events.add(
        ArchiveAuditEntry(
          exportId: _reqStr(item, 'exportId'),
          orgId: _reqStr(item, 'orgId'),
          actorId: _reqStr(item, 'actorId'),
          roleId: _reqStr(item, 'roleId'),
          action: _reqStr(item, 'action'),
          partIndex: _optInt(item, 'partIndex'),
          outcome: _reqStr(item, 'outcome'),
          reasonCode: _reqStr(item, 'reasonCode'),
          grantVersion: _reqInt(item, 'grantVersion'),
          atUtc: _reqInt(item, 'atUtc'),
          bundleVersion: _reqStr(item, 'bundleVersion'),
          lastConfirmedOp: lastOp,
        ),
      );
    }
  }
  return ArchiveExportHistory(
    exportId: _reqStr(map, 'exportId'),
    orgId: _reqStr(map, 'orgId'),
    bundleVersion: _reqStr(map, 'bundleVersion'),
    closed: map['closed'] == true,
    events: events,
    salesActivated: map['salesActivated'] == true,
  );
}

OrgArchiveProblemException _parseRawProblem(int statusCode, Map<String, Object?> body) {
  final code = _optStr(body, 'code') ?? 'http.$statusCode';
  final detail = _optStr(body, 'detail') ?? 'Запрос к архиву отклонён.';
  final traceId = _optStr(body, 'traceId') ?? _optStr(body, 'trace_id') ?? '';
  final isOrgMismatch = code == 'aifina.archive.org_mismatch';
  return OrgArchiveProblemException(
    status: statusCode,
    code: code,
    detail: detail,
    traceId: traceId,
    bundleVersion: isOrgMismatch ? '' : (_optStr(body, 'bundleVersion') ?? ''),
    lastConfirmedOp: isOrgMismatch ? null : ArchiveLastConfirmedOp.fromJson(body['lastConfirmedOp']),
    salesActivated: body['salesActivated'] == true,
  );
}

OrgArchiveProblemException _wrapProblem(ProblemDetails p) {
  final code = p.code.isNotEmpty ? p.code : 'http.${p.status}';
  return OrgArchiveProblemException(
    status: p.status,
    code: code,
    detail: p.detail.isNotEmpty ? p.detail : 'Запрос к архиву отклонён.',
    traceId: p.traceId,
  );
}

final class HttpOrgArchiveDataSource implements OrgArchiveDataSource {
  HttpOrgArchiveDataSource(this._api);

  final HttpPersonaTransport _api;

  Future<Map<String, Object?>> _checkedJson(
    String path, {
    PersonaJson? body,
    String? key,
  }) async {
    final res = await _api.requestRawJson(path, body: body, key: key);
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw _parseRawProblem(res.statusCode, res.body);
    }
    return res.body;
  }

  @override
  Future<ArchiveExportSummary> createExport({
    required String orgId,
    required String idempotencyKey,
    required int snapshotPosition,
    int? ttlSecs,
    String? postTerminationAuthRef,
  }) async {
    final safeKey = idempotencyKey.length >= 16
        ? (idempotencyKey.length > 128 ? idempotencyKey.substring(0, 128) : idempotencyKey)
        : makeArchiveIdempotencyKey('org-archive-$idempotencyKey');
    final body = <String, Object?>{
      'idempotencyKey': safeKey,
      'snapshotPosition': snapshotPosition,
      if (ttlSecs != null) 'ttlSecs': ttlSecs,
      if (postTerminationAuthRef != null && postTerminationAuthRef.trim().isNotEmpty)
        'postTerminationAuthRef': postTerminationAuthRef.trim(),
    };
    return _parseSummary(await _checkedJson('org/archive/exports', body: body, key: safeKey));
  }

  @override
  Future<ArchiveExportSummary> getStatus({
    required String orgId,
    required String exportId,
  }) async => _parseSummary(
    await _checkedJson('org/archive/exports/${Uri.encodeComponent(exportId)}'),
  );

  @override
  Future<ArchivePartDownload> downloadPart({
    required String orgId,
    required String exportId,
    required int partIndex,
  }) async {
    try {
      final res = await _api.requestArchiveBinary(
        'org/archive/exports/${Uri.encodeComponent(exportId)}/parts/$partIndex',
      );
      return ArchivePartDownload(
        bytes: res.bytes,
        bundleVersion: res.headers['x-aifina-archive-version'] ?? '',
        grantVersion: res.headers['x-aifina-archive-grant-version'] ?? '',
        salesActivated: res.headers['x-aifina-archive-sales-activated'] == 'true',
      );
    } on ProblemDetails catch (p) {
      throw _wrapProblem(p);
    }
  }

  @override
  Future<ArchiveExportSummary> reauthorize({
    required String orgId,
    required String exportId,
    required String grantedToActorId,
    required String grantedToRoleId,
    String? postTerminationAuthRef,
  }) async => _parseSummary(
    await _checkedJson(
      'org/archive/exports/${Uri.encodeComponent(exportId)}/reauthorize',
      body: <String, Object?>{
        'grantedToActorId': grantedToActorId,
        'grantedToRoleId': grantedToRoleId,
        if (postTerminationAuthRef != null && postTerminationAuthRef.trim().isNotEmpty)
          'postTerminationAuthRef': postTerminationAuthRef.trim(),
      },
      key: makeArchiveIdempotencyKey('org-archive-reauth'),
    ),
  );

  @override
  Future<ArchiveExportSummary> closeExport({
    required String orgId,
    required String exportId,
  }) async => _parseSummary(
    await _checkedJson(
      'org/archive/exports/${Uri.encodeComponent(exportId)}/close',
      body: const <String, Object?>{},
      key: makeArchiveIdempotencyKey('org-archive-close'),
    ),
  );

  @override
  Future<ArchiveExportHistory> getHistory({
    required String orgId,
    required String exportId,
  }) async => _parseHistory(
    await _checkedJson('org/archive/exports/${Uri.encodeComponent(exportId)}/history'),
  );
}
