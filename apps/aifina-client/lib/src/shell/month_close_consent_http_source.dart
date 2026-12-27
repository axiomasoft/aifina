/// Live HTTP adapter for [MonthCloseConsentDataSource] (`J12a`).
///
/// Strictly bound to real `crates/aifina-api` routes:
/// - `GET /api/v1/ledger/periods/{periodId}/preflight?bookCode=...`
/// - `GET /api/v1/ledger/month-close/runs?bookCode=...&postingPeriod=...&closeRunId=...`
/// - `POST /api/v1/ledger/month-close/run` (`Idempotency-Key`, `X-Aifina-Client-Version`)
/// - `GET /api/v1/actions/{attemptKey}/result?commandKey=ledger.month_close.run`
///
/// Fails closed on incomplete v1 preflight payloads (422) and foreign organizations (403).
library;

import '../transport/aifina_transport.dart';
import 'month_close_consent_controller.dart';

Map<String, Object?> _unwrap(Map<String, Object?> raw) {
  final data = raw['data'];
  return data is Map<Object?, Object?> ? Map<String, Object?>.from(data) : raw;
}

ProblemDetails _fail(String code, String detail, int status) => ProblemDetails(
  type: 'urn:aifina:problem:client:month_close_consent',
  code: code,
  status: status,
  title: code,
  detail: detail,
  retryable: false,
);

/// Live HTTP implementation of [MonthCloseConsentDataSource] over `aifina-api`.
final class HttpMonthCloseConsentDataSource implements MonthCloseConsentDataSource {
  const HttpMonthCloseConsentDataSource(this._api, {this.clientVersion = kMcClientVersion});

  final HttpPersonaTransport _api;
  final String clientVersion;

  Map<String, String> _verHeaders([String? override]) {
    final v = (override ?? clientVersion).trim();
    return v.isNotEmpty ? <String, String>{kMcClientVersionHeader: v} : const <String, String>{};
  }

  @override
  Future<McConsentDraft> loadConsentDraft({
    required String orgId,
    required String actorId,
    required String bookCode,
    required String postingPeriod,
  }) async {
    final preRaw = await _api.request(
      'ledger/periods/${Uri.encodeComponent(postingPeriod)}/preflight'
      '?bookCode=${Uri.encodeQueryComponent(bookCode)}',
      extraHeaders: _verHeaders(),
    );
    final pre = _unwrap(preRaw);
    final respOrg = pre['orgId'];
    if (orgId.isNotEmpty && respOrg is String && respOrg.isNotEmpty && respOrg != orgId) {
      throw _fail(
        'aifina.auth.permission_denied',
        'Preflight response belongs to a different organization.',
        403,
      );
    }
    final policyVersion = pre['policyVersion'];
    final digest = pre['readinessSnapshotDigest'];
    final fingerprint = pre['financialFingerprint'];
    final budget = McBudgetSlice.fromJson(pre['budget']);
    if (policyVersion is! String ||
        policyVersion.isEmpty ||
        digest is! String ||
        digest.isEmpty ||
        fingerprint is! String ||
        fingerprint.isEmpty ||
        budget == null) {
      throw _fail(
        'aifina.ledger.incomplete_preflight_v2',
        'Ответ предпроверки не содержит полных метаданных v2 (policyVersion, budget, readinessSnapshotDigest, financialFingerprint).',
        422,
      );
    }

    final runs = await loadRunHistory(
      orgId: orgId,
      bookCode: bookCode,
      postingPeriod: postingPeriod,
    );
    final activeRun = runs.where((r) => r.status == 'COMPLETED' || r.status == 'ACTIVE').lastOrNull;
    final exceptions = <McConsentExceptionItem>[];
    final rawFindings = pre['findings'];
    if (rawFindings is List) {
      for (final f in rawFindings) {
        if (f is! Map) continue;
        final code = (f['ruleCode'] ?? f['rule_code'] ?? '').toString();
        final id = (f['exceptionId'] ?? f['id'] ?? code).toString();
        final sev = (f['severity'] ?? 'BLOCKING').toString().toUpperCase();
        final msg = (f['message'] ?? '').toString();
        exceptions.add(
          McConsentExceptionItem(
            exceptionId: id,
            ruleCode: code,
            blocking: sev != 'WARNING',
            message: msg,
          ),
        );
      }
    }
    return McConsentDraft(
      schemaVersion: kMcConsentSchemaV2,
      orgId: orgId,
      actorId: actorId,
      bookCode: bookCode,
      postingPeriod: postingPeriod,
      functionalCurrency: budget.planAmount.currency,
      isYearReformation: pre['isYearReformation'] == true,
      policyVersion: policyVersion,
      predecessorRunId: activeRun?.id,
      budget: budget,
      readinessSnapshotDigest: digest,
      financialFingerprint: fingerprint,
      exceptions: exceptions,
    );
  }

  @override
  Future<List<McRunHistoryEntry>> loadRunHistory({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    String? closeRunId,
  }) async {
    final query = <String>[
      'bookCode=${Uri.encodeQueryComponent(bookCode)}',
      'postingPeriod=${Uri.encodeQueryComponent(postingPeriod)}',
      if (closeRunId != null && closeRunId.isNotEmpty)
        'closeRunId=${Uri.encodeQueryComponent(closeRunId)}',
    ].join('&');
    final raw = await _api.request(
      'ledger/month-close/runs?$query',
      extraHeaders: _verHeaders(),
    );
    final data = _unwrap(raw);
    final rawRuns = data['runs'];
    if (rawRuns is! List) return const <McRunHistoryEntry>[];
    return <McRunHistoryEntry>[
      for (final item in rawRuns)
        if (item is Map) McRunHistoryEntry.fromJson(Map<String, Object?>.from(item)),
    ];
  }

  @override
  Future<McConsentAttempt> submitCloseConsent({
    required String orgId,
    required String intentKey,
    required String clientVersion,
    required Map<String, Object?> body,
  }) async {
    final raw = await _api.request(
      'ledger/month-close/run',
      body: body,
      key: intentKey,
      extraHeaders: _verHeaders(clientVersion),
    );
    final data = _unwrap(raw);
    final meta = raw['meta'] is Map ? Map<String, Object?>.from(raw['meta'] as Map) : const <String, Object?>{};
    final receiptId = (data['receiptId'] ?? meta['cmdReceiptId'] ?? '').toString();
    final runId = (data['closeRunId'] ?? data['aggregateId'] ?? '').toString();
    final superseded = (data['supersededRunId'] ?? '').toString();
    final replayed = data['replayedWithoutNewRun'] == true || meta['idempotencyReplayed'] == true;
    return McConsentAttempt(
      intentKey: intentKey,
      status: McAttemptStatus.committed,
      receiptId: receiptId,
      closeRunId: runId,
      supersededRunId: superseded,
      idempotencyReplayed: replayed,
      effects: replayed ? 0 : 1,
      originConfirmed: data['originConfirmed'] != false,
      refreshRequired: data['refreshRequired'] == true,
      note: replayed ? 'Повтор вернул прежний результат без новых проводок.' : 'Закрытие подтверждено.',
    );
  }

  @override
  Future<McConsentAttempt> lookupAttemptReceipt({
    required String orgId,
    required String intentKey,
    required String clientVersion,
  }) async {
    final raw = await _api.readActionResult(
      intentKey,
      commandKey: 'ledger.month_close.run',
      clientVersion: clientVersion,
    );
    final data = _unwrap(raw);
    final respOrg = data['orgId'];
    if (orgId.isNotEmpty && respOrg is String && respOrg.isNotEmpty && respOrg != orgId) {
      throw _fail(
        'aifina.auth.permission_denied',
        'Action result belongs to a different organization.',
        403,
      );
    }
    final result = (data['result'] ?? 'unknown_outcome').toString().toLowerCase();
    final status = switch (result) {
      'accepted' => McAttemptStatus.committed,
      'rejected_no_effect' => McAttemptStatus.rejected,
      _ => McAttemptStatus.unknownOutcome,
    };
    return McConsentAttempt(
      intentKey: intentKey,
      status: status,
      receiptId: (data['receiptId'] ?? '').toString(),
      closeRunId: (data['objectId'] ?? '').toString(),
      idempotencyReplayed: data['idempotencyReplayed'] == true,
      effects: data['effects'] is int ? data['effects'] as int : 0,
      note: (data['notes'] ?? '').toString(),
    );
  }
}
