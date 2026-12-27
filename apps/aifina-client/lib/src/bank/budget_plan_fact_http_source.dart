/// Live HTTP adapter for B47a budget plan-fact, revision history, versioned
/// publication, and B38/B46b attempt-key recovery against `aifina-api`:
/// - `GET  /api/v1/treasury/bdds-limits`
/// - `GET  /api/v1/treasury/bdds-limits/{limitId}/plan-fact`
/// - `GET  /api/v1/treasury/bdds-limits/{limitId}/history`
/// - `POST /api/v1/treasury/bdds-limits/publish`
/// - `GET  /api/v1/actions/{attemptKey}/result`
library;

import '../transport/aifina_transport.dart';
import 'budget_plan_fact_models.dart';

const String kBudgetPublishCommandKey = 'treasury.bdds_limit.publish';

/// Real HTTP data source backed directly by `aifina-api` treasury routes.
final class HttpBudgetPlanFactDataSource implements BudgetPlanFactDataSource {
  HttpBudgetPlanFactDataSource(
    this._api, {
    ActionResultApi? actionResults,
    String Function()? clientVersionProvider,
  })  : _actionResults = actionResults ?? (_api is ActionResultApi ? _api as ActionResultApi : null),
        _clientVersionProvider = clientVersionProvider;

  final BudgetPlanFactApi _api;
  final ActionResultApi? _actionResults;
  final String Function()? _clientVersionProvider;

  String? get _clientVersion {
    final v = _clientVersionProvider?.call().trim() ?? '';
    return v.isEmpty ? null : v;
  }

  BudgetPlanFactProblem _mapProblem(ProblemDetails err) => BudgetPlanFactProblem(
    status: err.status,
    code: err.code,
    message: err.detail,
    supportRef: err.traceId,
  );

  PersonaJson _unwrapMap(PersonaJson raw) {
    final inner = raw['data'];
    return inner is PersonaJson ? inner : raw;
  }

  @override
  Future<List<BudgetLimitSummary>> listLimits({required String orgId}) async {
    try {
      final raw = await _api.loadBddsLimits();
      final items = raw['data'];
      if (items is! List<Object?>) return const <BudgetLimitSummary>[];
      final out = <BudgetLimitSummary>[];
      for (final item in items) {
        if (item is! PersonaJson) continue;
        final id = (item['id'] as String?) ?? '';
        if (id.isEmpty) continue;
        final articleId = (item['articleId'] as String?) ?? '';
        final directionId = (item['directionId'] as String?) ?? '';
        final limitObj = item['limit'];
        final currency = limitObj is PersonaJson
            ? ((limitObj['currency'] as String?) ?? 'RUB')
            : 'RUB';
        final rawTitle = item['articleTitle'] as String?;
        out.add(
          BudgetLimitSummary(
            limitId: id,
            articleTitle: (rawTitle != null && rawTitle.trim().isNotEmpty)
                ? rawTitle.trim()
                : (articleId.isNotEmpty ? articleId : id),
            directionId: directionId,
            articleId: articleId,
            currency: currency,
            activePeriodMonth: item['periodMonth'] as String?,
            activeRevisionNo: item['activeRevisionNo'] is int
                ? item['activeRevisionNo'] as int
                : (item['activeRevisionNo'] is String
                    ? int.tryParse(item['activeRevisionNo'] as String)
                    : null),
          ),
        );
      }
      return out;
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<List<String>> listPublishedPeriods({
    required String orgId,
    required String limitId,
  }) async {
    try {
      final hist = await loadHistory(orgId: orgId, limitId: limitId);
      final periods = <String>{
        for (final rev in hist.revisions)
          if (rev.periodMonth.isNotEmpty) rev.periodMonth,
      }.toList()
        ..sort();
      return periods;
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<BudgetPlanFactSnapshot> loadPlanFact({
    required String orgId,
    required String limitId,
    required String periodMonth,
    int? revisionNo,
  }) async {
    try {
      final raw = await _api.loadBudgetPlanFact(
        limitId,
        schemaVersion: kSupportedBudgetSchemaVersion,
        periodMonth: periodMonth,
        revisionNo: revisionNo,
        clientVersion: _clientVersion,
      );
      return BudgetPlanFactSnapshot.fromJson(_unwrapMap(raw));
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<BudgetHistorySnapshot> loadHistory({
    required String orgId,
    required String limitId,
    String? periodMonth,
  }) async {
    try {
      final raw = await _api.loadBudgetHistory(
        limitId,
        schemaVersion: kSupportedBudgetSchemaVersion,
        periodMonth: periodMonth,
        clientVersion: _clientVersion,
      );
      return BudgetHistorySnapshot.fromJson(_unwrapMap(raw));
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<BudgetPlanRevision> publishRevision({
    required String orgId,
    required BudgetPublishRequest request,
  }) async {
    try {
      final raw = await _api.publishBudgetLimit(
        request.toJson(),
        idempotencyKey: request.attemptKey,
        clientVersion: _clientVersion,
      );
      final data = _unwrapMap(raw);
      return BudgetPlanRevision.fromJson(data);
    } on ProblemDetails catch (err) {
      throw _mapProblem(err);
    }
  }

  @override
  Future<BudgetPlanRevision?> lookupByAttemptKey({
    required String orgId,
    required String limitId,
    required String attemptKey,
  }) async {
    final trimmedKey = attemptKey.trim();
    if (trimmedKey.isEmpty) return null;

    final actionResults = _actionResults;
    if (actionResults != null) {
      try {
        final raw = await actionResults.readActionResult(
          trimmedKey,
          commandKey: kBudgetPublishCommandKey,
          clientVersion: _clientVersion,
        );
        final data = _unwrapMap(raw);
        final result = data['result'];
        if (result == 'unknown_outcome' || result == 'queued') {
          throw const BudgetPlanFactProblem(
            status: 503,
            code: 'aifina.action_result.pending',
            message: 'Публикация ещё выполняется на сервере. Повторите проверку по ключу.',
          );
        }
        // Reject cross-org mismatch explicitly even if backend ever echoed another orgId.
        final respOrg = (data['orgId'] as String?)?.trim() ?? '';
        if (orgId.isNotEmpty && respOrg.isNotEmpty && respOrg != orgId) {
          throw const BudgetPlanFactProblem(
            status: 403,
            code: 'aifina.auth.permission_denied',
            message: 'Ключ попытки относится к другой организации.',
          );
        }
      } on ProblemDetails catch (err) {
        // Only fall through to durable SQL history when the in-memory action registry misses (404).
        if (err.status != 404) {
          throw _mapProblem(err);
        }
      }
    }

    // Durable lookup against `trs_budget_revision` via `/history`.
    final hist = await loadHistory(orgId: orgId, limitId: limitId);
    for (final rev in hist.revisions) {
      if (rev.attemptKey == trimmedKey) return rev;
    }
    return null;
  }
}
