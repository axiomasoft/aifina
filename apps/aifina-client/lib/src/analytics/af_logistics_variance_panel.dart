/// Exact rational, AI-free Z188 logistics expense variance view for Flutter (`L22a`).
///
/// Calls the live `POST /api/v1/analytics/logistics-variance` endpoint
/// (`crates/aifina-api/src/routes/analytics.rs`) via [HttpPersonaTransport].
/// Zero `double`/`num` arithmetic: uses `BigInt` minor units and exact rational
/// cross-multiplication `(baseExp * currRev == currExp * baseRev)`.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

typedef LogisticsJson = Map<String, Object?>;

BigInt _minorOf(MoneyDto dto) => BigInt.parse(dto.minorString);

/// One primary source row backing a logistics period total.
final class LogisticsSourceRow {
  const LogisticsSourceRow({
    required this.id,
    required this.counterparty,
    required this.day,
    required this.amount,
  });

  final String id;
  final String counterparty;
  final String day;
  final MoneyDto amount;

  LogisticsJson toJson() => <String, Object?>{
    'id': id,
    'counterparty': counterparty,
    'day': day,
    'amount': amount.toJson(),
  };

  factory LogisticsSourceRow.fromJson(LogisticsJson raw) => LogisticsSourceRow(
    id: raw['id']?.toString() ?? '',
    counterparty: raw['counterparty']?.toString() ?? '',
    day: raw['day']?.toString() ?? '',
    amount: MoneyDto.fromJson(raw['amount']! as LogisticsJson),
  );
}

/// One period snapshot with expense, optional revenue denominator, and source rows.
final class LogisticsPeriodSnapshot {
  const LogisticsPeriodSnapshot({
    required this.id,
    required this.label,
    required this.startDay,
    required this.endDay,
    required this.expense,
    this.revenue,
    this.rows = const <LogisticsSourceRow>[],
  });

  final String id;
  final String label;
  final String startDay;
  final String endDay;
  final MoneyDto expense;
  final MoneyDto? revenue;
  final List<LogisticsSourceRow> rows;

  LogisticsJson toJson() => <String, Object?>{
    'id': id,
    'label': label,
    'startDay': startDay,
    'endDay': endDay,
    'expense': expense.toJson(),
    if (revenue != null) 'revenue': revenue!.toJson(),
    'rows': rows.map((r) => r.toJson()).toList(growable: false),
  };

  factory LogisticsPeriodSnapshot.fromJson(LogisticsJson raw) => LogisticsPeriodSnapshot(
    id: raw['id']?.toString() ?? '',
    label: raw['label']?.toString() ?? '',
    startDay: raw['startDay']?.toString() ?? '',
    endDay: raw['endDay']?.toString() ?? '',
    expense: MoneyDto.fromJson(raw['expense']! as LogisticsJson),
    revenue: raw['revenue'] is LogisticsJson
        ? MoneyDto.fromJson(raw['revenue']! as LogisticsJson)
        : null,
    rows: raw['rows'] is List<Object?>
        ? (raw['rows']! as List<Object?>)
              .whereType<LogisticsJson>()
              .map(LogisticsSourceRow.fromJson)
              .toList(growable: false)
        : const <LogisticsSourceRow>[],
  );
}

/// Exact rational share evaluation with explicit `HALF_UP` rounding strictly for display.
final class LogisticsShareEvaluation {
  const LogisticsShareEvaluation({
    required this.known,
    required this.display,
    this.exactNum,
    this.exactDen,
    this.basisPoints,
    this.reason,
  });

  final bool known;
  final String? exactNum;
  final String? exactDen;
  final BigInt? basisPoints;
  final String roundingMode = 'HALF_UP';
  final String display;
  final String? reason;

  static LogisticsShareEvaluation evaluate(MoneyDto expense, MoneyDto? revenue) {
    if (revenue == null) {
      return const LogisticsShareEvaluation(
        known: false,
        display: 'неизвестна',
        reason: 'missing_revenue',
      );
    }
    if (revenue.currency != expense.currency) {
      return const LogisticsShareEvaluation(
        known: false,
        display: 'неизвестна',
        reason: 'currency_mismatch',
      );
    }
    final den = _minorOf(revenue);
    if (den <= BigInt.zero) {
      return const LogisticsShareEvaluation(
        known: false,
        display: 'неизвестна',
        reason: 'non_positive_revenue',
      );
    }
    final num = _minorOf(expense);
    final scaled = num * BigInt.from(10000);
    final absScaled = scaled.abs();
    final q = absScaled ~/ den;
    final r = absScaled % den;
    final roundedAbs = (r * BigInt.two >= den) ? q + BigInt.one : q;
    final bp = scaled.isNegative ? -roundedAbs : roundedAbs;
    final whole = bp ~/ BigInt.from(100);
    final frac = (bp.abs() % BigInt.from(100));
    final display = frac == BigInt.zero
        ? '$whole%'
        : '$whole,${frac.toString().padLeft(2, '0')}%';
    return LogisticsShareEvaluation(
      known: true,
      exactNum: num.toString(),
      exactDen: den.toString(),
      basisPoints: bp,
      display: display,
    );
  }
}

final class LogisticsComparisonResult {
  const LogisticsComparisonResult({
    required this.comparable,
    this.reasonCode,
    this.message = '',
    this.expenseDelta,
    this.baseShare,
    this.currentShare,
    this.exactShareEqual,
  });

  final bool comparable;
  final String? reasonCode;
  final String message;
  final MoneyDto? expenseDelta;
  final LogisticsShareEvaluation? baseShare;
  final LogisticsShareEvaluation? currentShare;
  final bool? exactShareEqual;
}

int _inclusiveDays(String start, String end) {
  final s = DateTime.tryParse(start);
  final e = DateTime.tryParse(end);
  if (s == null || e == null) return -1;
  return e.difference(s).inDays + 1;
}

/// Evaluate Z188 logistics variance locally using exact integer/rational arithmetic.
LogisticsComparisonResult evaluateLogisticsVariance({
  required String expectedOrgId,
  required String? actualOrgId,
  required LogisticsPeriodSnapshot basePeriod,
  required LogisticsPeriodSnapshot currentPeriod,
}) {
  if (actualOrgId != null && actualOrgId != expectedOrgId) {
    return const LogisticsComparisonResult(
      comparable: false,
      reasonCode: 'org_mismatch',
      message: 'Организация ответа не совпадает с активной компанией.',
    );
  }
  if (basePeriod.expense.currency != currentPeriod.expense.currency) {
    return const LogisticsComparisonResult(
      comparable: false,
      reasonCode: 'currency_mismatch',
      message: 'Валюты сравниваемых недель различаются.',
    );
  }
  final baseDays = _inclusiveDays(basePeriod.startDay, basePeriod.endDay);
  final currDays = _inclusiveDays(currentPeriod.startDay, currentPeriod.endDay);
  if (baseDays <= 0 || currDays <= 0) {
    return const LogisticsComparisonResult(
      comparable: false,
      reasonCode: 'inverted_period',
      message: 'Периоды указаны некорректно.',
    );
  }
  if (baseDays != currDays) {
    return const LogisticsComparisonResult(
      comparable: false,
      reasonCode: 'unequal_duration',
      message: 'Нельзя сравнивать периоды разной длительности.',
    );
  }
  final currency = basePeriod.expense.currency;
  final delta = _minorOf(currentPeriod.expense) - _minorOf(basePeriod.expense);
  final baseShare = LogisticsShareEvaluation.evaluate(basePeriod.expense, basePeriod.revenue);
  final currShare = LogisticsShareEvaluation.evaluate(currentPeriod.expense, currentPeriod.revenue);
  bool? exactEqual;
  if (baseShare.known && currShare.known) {
    final lhs = BigInt.parse(baseShare.exactNum!) * BigInt.parse(currShare.exactDen!);
    final rhs = BigInt.parse(currShare.exactNum!) * BigInt.parse(baseShare.exactDen!);
    exactEqual = lhs == rhs;
  }
  return LogisticsComparisonResult(
    comparable: true,
    expenseDelta: MoneyDto.fromJson(<String, Object?>{
      'minor': delta.toString(),
      'currency': currency,
    }),
    baseShare: baseShare,
    currentShare: currShare,
    exactShareEqual: exactEqual,
  );
}

final class LogisticsVarianceRequest {
  const LogisticsVarianceRequest({
    required this.id,
    required this.orgId,
    required this.basisRef,
    required this.currency,
    required this.basePeriod,
    required this.currentPeriod,
  });

  final String id;
  final String orgId;
  final String basisRef;
  final String currency;
  final LogisticsPeriodSnapshot basePeriod;
  final LogisticsPeriodSnapshot currentPeriod;

  LogisticsJson toJson() => <String, Object?>{
    'id': id,
    'orgId': orgId,
    'basisRef': basisRef,
    'currency': currency,
    'basePeriod': basePeriod.toJson(),
    'currentPeriod': currentPeriod.toJson(),
  };
}

/// Live HTTP source targeting `POST /api/v1/analytics/logistics-variance`.
class HttpLogisticsVarianceDataSource {
  const HttpLogisticsVarianceDataSource(this._api);

  final HttpPersonaTransport _api;

  Future<LogisticsComparisonResult> evaluatePeriods({
    required String id,
    required String orgId,
    required String basisRef,
    required String currency,
    required String baseStart,
    required String baseEnd,
    required String currentStart,
    required String currentEnd,
    String categoryKey = 'logistics',
  }) async {
    final raw = await _api.request(
      'analytics/logistics-variance',
      key: 'logistics-$id-$baseStart-$currentEnd',
      body: <String, Object?>{
        'id': id,
        'basisRef': basisRef,
        'currency': currency,
        'categoryKey': categoryKey,
        'baseStart': baseStart,
        'baseEnd': baseEnd,
        'currentStart': currentStart,
        'currentEnd': currentEnd,
      },
    );
    return _parseResponse(orgId, raw);
  }

  Future<LogisticsComparisonResult> evaluate(LogisticsVarianceRequest req) async {
    final raw = await _api.request(
      'analytics/logistics-variance',
      key: 'logistics-${req.id}-${req.basePeriod.startDay}-${req.currentPeriod.endDay}',
      body: req.toJson(),
    );
    return _parseResponse(req.orgId, raw);
  }

  LogisticsComparisonResult _parseResponse(String expectedOrgId, LogisticsJson raw) {
    final respOrg = raw['orgId'] as String?;
    if (respOrg != null && respOrg != expectedOrgId) {
      return const LogisticsComparisonResult(
        comparable: false,
        reasonCode: 'org_mismatch',
        message: 'Организация ответа не совпадает с активной компанией.',
      );
    }
    final comp = raw['comparison'];
    final isComparable = comp is LogisticsJson &&
        (comp['comparable'] == true || comp['comparable'] == 'true');
    if (!isComparable) {
      return LogisticsComparisonResult(
        comparable: false,
        reasonCode: (comp is LogisticsJson
                ? (comp['reason_code'] ?? comp['reasonCode']) as String?
                : null) ??
            'incomparable',
        message: (comp is LogisticsJson ? comp['message'] as String? : null) ??
            'Периоды несопоставимы.',
      );
    }
    final baseShareRaw = (comp['base_share'] ?? comp['baseShare']) as LogisticsJson?;
    final currShareRaw = (comp['current_share'] ?? comp['currentShare']) as LogisticsJson?;
    final expenseDeltaRaw = comp['expense_delta'] ?? comp['expenseDelta'];
    return LogisticsComparisonResult(
      comparable: true,
      expenseDelta: expenseDeltaRaw is LogisticsJson
          ? MoneyDto.fromJson(expenseDeltaRaw)
          : null,
      baseShare: baseShareRaw == null
          ? null
          : LogisticsShareEvaluation(
              known: baseShareRaw['known'] == true,
              exactNum: (baseShareRaw['exactNum'] ?? baseShareRaw['exact_num']) as String?,
              exactDen: (baseShareRaw['exactDen'] ?? baseShareRaw['exact_den']) as String?,
              display: baseShareRaw['display']?.toString() ?? 'неизвестна',
              reason: baseShareRaw['reason'] as String?,
            ),
      currentShare: currShareRaw == null
          ? null
          : LogisticsShareEvaluation(
              known: currShareRaw['known'] == true,
              exactNum: (currShareRaw['exactNum'] ?? currShareRaw['exact_num']) as String?,
              exactDen: (currShareRaw['exactDen'] ?? currShareRaw['exact_den']) as String?,
              display: currShareRaw['display']?.toString() ?? 'неизвестна',
              reason: currShareRaw['reason'] as String?,
            ),
      exactShareEqual: (comp['exact_share_equal'] ?? comp['exactShareEqual']) as bool?,
    );
  }
}

enum LogisticsPanelKind { idle, loading, empty, denied, error, ready }

final class LogisticsPanelState {
  const LogisticsPanelState({
    required this.kind,
    this.comparison,
    this.basePeriod,
    this.currentPeriod,
    this.message = '',
    this.supportRef = '',
  });

  final LogisticsPanelKind kind;
  final LogisticsComparisonResult? comparison;
  final LogisticsPeriodSnapshot? basePeriod;
  final LogisticsPeriodSnapshot? currentPeriod;
  final String message;
  final String supportRef;
}

/// Thin AI-free Z188 logistics variance breakdown panel.
class AfLogisticsVariancePanel extends StatelessWidget {
  const AfLogisticsVariancePanel({
    super.key,
    required this.state,
    this.onChangePeriod,
    this.onRetry,
    this.onBack,
  });

  final LogisticsPanelState state;
  final VoidCallback? onChangePeriod;
  final VoidCallback? onRetry;
  final VoidCallback? onBack;

  @override
  Widget build(BuildContext context) {
    switch (state.kind) {
      case LogisticsPanelKind.idle:
        return const SizedBox.shrink();
      case LogisticsPanelKind.loading:
        return const AfCard(
          key: ValueKey('logistics_variance_loading'),
          child: Text('Загружаем вклад логистики за сопоставимые недели…', softWrap: true),
        );
      case LogisticsPanelKind.empty:
        return AfCard(
          key: const ValueKey('logistics_variance_empty'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Данные логистики за выбранный период отсутствуют.',
                softWrap: true,
              ),
              AfButton(
                key: const ValueKey('logistics_empty_change_period'),
                onPressed: onChangePeriod,
                child: const Text('Выбрать другой период', softWrap: true),
              ),
            ],
          ),
        );
      case LogisticsPanelKind.denied:
        // Never leak foreign direction names, tooltips, or totals when scoped/denied.
        return AfCard(
          key: const ValueKey('logistics_variance_denied'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Детализация по соседнему направлению недоступна для текущей роли.',
                softWrap: true,
              ),
              if (state.supportRef.isNotEmpty)
                Text('Код обращения · ${state.supportRef}', softWrap: true),
              if (onBack != null)
                AfButton(
                  key: const ValueKey('logistics_variance_back'),
                  onPressed: onBack,
                  child: const Text('Вернуться к сопоставимым неделям', softWrap: true),
                ),
            ],
          ),
        );
      case LogisticsPanelKind.error:
        return AfCard(
          key: const ValueKey('logistics_variance_error'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Не удалось загрузить сравнение логистики.',
                softWrap: true,
              ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (onRetry != null)
                    AfButton(
                      key: const ValueKey('logistics_variance_retry'),
                      onPressed: onRetry,
                      child: const Text('Повторить', softWrap: true),
                    ),
                  if (onChangePeriod != null)
                    AfButton(
                      key: const ValueKey('logistics_empty_change_period'),
                      onPressed: onChangePeriod,
                      child: const Text('Выбрать другой период', softWrap: true),
                    ),
                  if (onBack != null)
                    AfButton(
                      key: const ValueKey('logistics_variance_back'),
                      onPressed: onBack,
                      child: const Text('Вернуться к сопоставимым неделям', softWrap: true),
                    ),
                ],
              ),
            ],
          ),
        );
      case LogisticsPanelKind.ready:
        final comp = state.comparison;
        if (comp == null) return const SizedBox.shrink();
        if (!comp.comparable) {
          return AfCard(
            key: const ValueKey('logistics_variance_incomparable'),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              spacing: 6,
              children: [
                Text(comp.message, softWrap: true),
                if (onChangePeriod != null)
                  AfButton(
                    key: const ValueKey('logistics_empty_change_period'),
                    onPressed: onChangePeriod,
                    child: const Text('Выбрать другой период', softWrap: true),
                  ),
              ],
            ),
          );
        }
        return AfCard(
          key: const ValueKey('logistics_variance_ready'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              const Text(
                'Вклад логистики (без модели ИИ)',
                key: ValueKey('logistics_variance_title'),
                softWrap: true,
              ),
              if (comp.expenseDelta != null)
                Text(
                  'Изменение расходов: ${comp.expenseDelta!.formatDisplay()}',
                  key: const ValueKey('logistics_variance_delta'),
                  softWrap: true,
                ),
              Text(
                'Доля базы: ${comp.baseShare?.display ?? 'неизвестна'} · '
                'Доля текущей недели: ${comp.currentShare?.display ?? 'неизвестна'}',
                key: const ValueKey('logistics_variance_shares'),
                softWrap: true,
              ),
              const Text(
                'Совпадение динамики не доказывает причину.',
                key: ValueKey('logistics_no_causation_note'),
                softWrap: true,
              ),
              if (onChangePeriod != null)
                AfButton(
                  key: const ValueKey('logistics_empty_change_period'),
                  onPressed: onChangePeriod,
                  child: const Text('Выбрать другой период', softWrap: true),
                ),
              if (onBack != null)
                AfButton(
                  key: const ValueKey('logistics_variance_back'),
                  onPressed: onBack,
                  child: const Text('Вернуться к сопоставимым неделям', softWrap: true),
                ),
            ],
          ),
        );
    }
  }
}
