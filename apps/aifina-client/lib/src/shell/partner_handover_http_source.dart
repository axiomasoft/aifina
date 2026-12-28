/// Default HTTP adapter wired to exact `I38`/`I39`/`I43a` backend routes:
/// - `GET /api/v1/partner/clients/{clientOrgId}/handover/status[?idempotencyKey=...&handoverId=...]`
/// - `POST /api/v1/partner/clients/{clientOrgId}/handover`
///
/// Mirrors `crates/aifina-api/src/routes/partner/{handover.rs,handover_status.rs}` field-for-field,
/// sends Barrier-6 `Idempotency-Key`, and deliberately omits any client-side `isVerifiedEio`.
library;

import '../transport/aifina_transport.dart';
import 'partner_handover_models.dart';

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

bool? _optBool(Map<Object?, Object?> map, String key) {
  final v = map[key];
  return v is bool ? v : null;
}

ActiveEngagementView? _parseActiveEngagement(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  final firmId = _reqStr(raw, 'partnerFirmId');
  final grantId = _reqStr(raw, 'grantId');
  if (firmId.isEmpty && grantId.isEmpty) return null;
  return ActiveEngagementView(
    partnerFirmId: firmId,
    grantId: grantId,
    engagementEpoch: _reqInt(raw, 'engagementEpoch'),
    partnerTitle: _optStr(raw, 'partnerTitle'),
    scopeSummary: _optStr(raw, 'scopeSummary'),
    payerLabel: _optStr(raw, 'payerLabel'),
  );
}

HandoverCommandReceiptView? _parseReceipt(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  final receiptId = _reqStr(raw, 'receiptId');
  if (receiptId.isEmpty) return null;
  return HandoverCommandReceiptView(
    receiptId: receiptId,
    idempotencyKey: _reqStr(raw, 'idempotencyKey'),
    commandType: _reqStr(raw, 'commandType'),
    status: _reqStr(raw, 'status'),
    statusCode: _optInt(raw, 'statusCode'),
  );
}

HandoverProgressView? _parseProgress(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  final handoverId = _reqStr(raw, 'handoverId');
  if (handoverId.isEmpty) return null;
  return HandoverProgressView(
    handoverId: handoverId,
    idempotencyKey: _reqStr(raw, 'idempotencyKey'),
    intent: _reqStr(raw, 'intent'),
    partnerFirmId: _reqStr(raw, 'partnerFirmId'),
    revokedGrantId: _reqStr(raw, 'revokedGrantId'),
    oldEngagementEpoch: _reqInt(raw, 'oldEngagementEpoch'),
    newEngagementEpoch: _reqInt(raw, 'newEngagementEpoch'),
    status: _reqStr(raw, 'status'),
    legacyStatusNote: _optStr(raw, 'legacyStatusNote'),
    isHistoricalOnly: raw['isHistoricalOnly'] == true,
    podRevoked: raw['podRevoked'] == true,
    kekRewrappedFlag: raw['kekRewrappedFlag'] == true,
    directAxlicId: _optStr(raw, 'directAxlicId'),
  );
}

List<HandoverStepView> _parseSteps(Object? raw) {
  if (raw is! List<Object?>) return const <HandoverStepView>[];
  final out = <HandoverStepView>[];
  for (final item in raw) {
    if (item is! Map<Object?, Object?>) continue;
    out.add(
      HandoverStepView(
        stepName: _reqStr(item, 'stepName'),
        dbStatus: _reqStr(item, 'dbStatus'),
        effectiveStatus: _reqStr(item, 'effectiveStatus'),
        receiptConfirmed: item['receiptConfirmed'] == true,
        externalReceiptRequired: item['externalReceiptRequired'] == true,
        attemptCount: _reqInt(item, 'attemptCount'),
        detail: _optStr(item, 'detail'),
      ),
    );
  }
  return out;
}

List<UnavailableStepView> _parseUnavailable(Object? raw) {
  if (raw is! List<Object?>) return const <UnavailableStepView>[];
  final out = <UnavailableStepView>[];
  for (final item in raw) {
    if (item is! Map<Object?, Object?>) continue;
    out.add(
      UnavailableStepView(
        step: _reqStr(item, 'step'),
        reasonCode: _reqStr(item, 'reasonCode'),
        detail: _reqStr(item, 'detail'),
      ),
    );
  }
  return out;
}

HandoverLicenseBasisView? _parseLicenseBasis(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  return HandoverLicenseBasisView(
    graceBasisStatus: _reqStr(raw, 'graceBasisStatus'),
    basisStartedAtSecs: _optInt(raw, 'basisStartedAtSecs'),
    graceUntilSecs: _optInt(raw, 'graceUntilSecs'),
    grantGraceSecs: _optInt(raw, 'grantGraceSecs'),
    paidThroughSecs: _optInt(raw, 'paidThroughSecs'),
    grantGraceMismatch: raw['grantGraceMismatch'] == true,
    directAxlicId: _optStr(raw, 'directAxlicId'),
    termVerified: raw['termVerified'] == true,
  );
}

MchdRevocationView? _parseMchd(Object? raw) {
  if (raw is! Map<Object?, Object?>) return null;
  final taskId = _reqStr(raw, 'taskId');
  if (taskId.isEmpty) return null;
  return MchdRevocationView(
    taskId: taskId,
    status: _reqStr(raw, 'status'),
    externalConfirmed: raw['externalConfirmed'] == true,
  );
}

HandoverStatusResponse _parseStatusResponse(Map<Object?, Object?> map) =>
    HandoverStatusResponse(
      schema: _reqStr(map, 'schema'),
      orgId: _reqStr(map, 'orgId'),
      state: _reqStr(map, 'state'),
      activeEngagement: _parseActiveEngagement(map['activeEngagement']),
      handover: _parseProgress(map['handover']),
      commandReceipt: _parseReceipt(map['commandReceipt']),
      steps: _parseSteps(map['steps']),
      unavailableSteps: _parseUnavailable(map['unavailableSteps']),
      licenseBasis: _parseLicenseBasis(map['licenseBasis']),
      mchdRevocation: _parseMchd(map['mchdRevocation']),
      externalPending: map['externalPending'] == true,
      lastConfirmedStep: _optStr(map, 'lastConfirmedStep'),
      lastConfirmedOperation: _optStr(map, 'lastConfirmedOperation'),
      nextSafeAction: _reqStr(map, 'nextSafeAction'),
      supportChannel: _optStr(map, 'supportChannel'),
      serviceNotice: _optStr(map, 'serviceNotice') ?? 'support_unavailable_no_sla',
      archiveAccessSeparate: map['archiveAccessSeparate'] == true,
      archivePath: _optStr(map, 'archivePath') ?? kPartnerHandoverArchivePath,
      checkedAtSecs: _reqInt(map, 'checkedAtSecs'),
    );

HandoverExecuteResult _parseExecuteResult(Map<Object?, Object?> map) =>
    HandoverExecuteResult(
      handoverId: _reqStr(map, 'handoverId'),
      orgId: _reqStr(map, 'orgId'),
      partnerFirmId: _reqStr(map, 'partnerFirmId'),
      newEngagementEpoch: _reqInt(map, 'newEngagementEpoch'),
      mchdRevokeTaskId: _reqStr(map, 'mchdRevokeTaskId'),
      mchdTaskStatus: _reqStr(map, 'mchdTaskStatus'),
      directAxlicId: _reqStr(map, 'directAxlicId'),
      directAxlicMode: _reqStr(map, 'directAxlicMode'),
      graceUntilSecs: _reqInt(map, 'graceUntilSecs'),
      podRevoked: map['podRevoked'] == true,
      kekRewrapped: map['kekRewrapped'] == true,
      status: _reqStr(map, 'status'),
    );

HandoverProblemException _parseProblem(int statusCode, Map<String, Object?> body) =>
    HandoverProblemException(
      status: statusCode,
      code: _optStr(body, 'code') ?? 'http.$statusCode',
      detail: _optStr(body, 'detail') ?? 'Запрос передачи обслуживания отклонён.',
      traceId: _optStr(body, 'traceId') ?? _optStr(body, 'trace_id') ?? '',
      phase: _optStr(body, 'phase'),
      commandDispatched: _optBool(body, 'commandDispatched'),
      unavailableStep: _optStr(body, 'unavailableStep'),
      lastConfirmedStep: _optStr(body, 'lastConfirmedStep'),
      supportChannel: _optStr(body, 'supportChannel'),
      serviceNotice: _optStr(body, 'serviceNotice'),
      nextSafeAction: _optStr(body, 'nextSafeAction'),
      idempotencyKey: _optStr(body, 'idempotencyKey'),
    );

final class HttpPartnerHandoverDataSource implements PartnerHandoverDataSource {
  HttpPartnerHandoverDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<HandoverStatusResponse> getStatus({
    required String orgId,
    String? idempotencyKey,
    String? handoverId,
  }) async {
    final params = <String, String>{};
    if (idempotencyKey != null && idempotencyKey.trim().isNotEmpty) {
      params['idempotencyKey'] = idempotencyKey.trim();
    }
    if (handoverId != null && handoverId.trim().isNotEmpty) {
      params['handoverId'] = handoverId.trim();
    }
    final qs = params.entries
        .map((e) => '${Uri.encodeQueryComponent(e.key)}=${Uri.encodeQueryComponent(e.value)}')
        .join('&');
    final path =
        'partner/clients/${Uri.encodeComponent(orgId)}/handover/status${qs.isEmpty ? '' : '?$qs'}';
    final res = await _api.requestRawJson(path);
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw _parseProblem(res.statusCode, res.body);
    }
    return _parseStatusResponse(res.body);
  }

  @override
  Future<HandoverExecuteResult> executeHandover({
    required String orgId,
    required HandoverConfirmInput input,
  }) async {
    final safeKey = input.idempotencyKey.length >= 16
        ? (input.idempotencyKey.length > 128
              ? input.idempotencyKey.substring(0, 128)
              : input.idempotencyKey)
        : makeHandoverIdempotencyKey('handover-${input.idempotencyKey}');
    final path = 'partner/clients/${Uri.encodeComponent(orgId)}/handover';
    // Deliberately omit any client-side `isVerifiedEio`: server verifies owner + EGRUL EIO.
    final res = await _api.requestRawJson(
      path,
      key: safeKey,
      body: <String, Object?>{
        'confirmedByOwner': true,
        'intent': input.intent,
        'expectedPartnerFirmId': input.expectedPartnerFirmId,
        'expectedGrantId': input.expectedGrantId,
        'expectedEngagementEpoch': input.expectedEngagementEpoch,
      },
    );
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw _parseProblem(res.statusCode, res.body);
    }
    return _parseExecuteResult(res.body);
  }
}
