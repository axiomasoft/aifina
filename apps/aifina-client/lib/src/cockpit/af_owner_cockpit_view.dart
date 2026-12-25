import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

final RegExp _kIsoDayRe = RegExp(r'^(\d{4})-(\d{2})-(\d{2})$');
final RegExp _kSafeSnapshotRe = RegExp(r'^[A-Za-z0-9._:-]{1,96}$');

const List<String> _kRussianMonthsGenitive = <String>[
  '',
  'января',
  'февраля',
  'марта',
  'апреля',
  'мая',
  'июня',
  'июля',
  'августа',
  'сентября',
  'октября',
  'ноября',
  'декабря',
];

const Map<String, String> _kFlowReasonLabels = <String, String>{
  'opening_balance': 'Начальный остаток',
  'ens_reserve': 'Резерв ЕНС',
  'payroll': 'Зарплата',
  'ar_collection': 'Ожидаемое поступление',
  'acquiring': 'Эквайринг',
  'supplier_payment': 'Оплата поставщику',
  'rent': 'Аренда',
  'scheduled_outflow': 'Запланированный расход',
};

Iterable<PersonaJson> screenNodes(PersonaJson root) sync* {
  yield root;
  for (final child in (root['children'] as List<Object?>? ?? []).cast<PersonaJson>()) {
    yield* screenNodes(child);
  }
}

/// Formats `YYYY-MM-DD` in Russian genitive form (`28 декабря`), falling back to raw input.
String formatDayShortRu(String isoDay) {
  final match = _kIsoDayRe.firstMatch(isoDay.trim());
  if (match == null) return isoDay;
  final month = int.tryParse(match.group(2)!) ?? 0;
  final day = int.tryParse(match.group(3)!) ?? 0;
  if (month < 1 || month > 12 || day < 1 || day > 31) return isoDay;
  return '$day ${_kRussianMonthsGenitive[month]}';
}

String _safeString(Object? raw) => raw is String ? raw.trim() : '';

String _safeToken(Object? raw) {
  final s = _safeString(raw);
  return _kSafeSnapshotRe.hasMatch(s) ? s : '';
}

String _safeIsoDay(Object? raw) {
  final s = _safeString(raw);
  return _kIsoDayRe.hasMatch(s) ? s : '';
}

String _formatMoneyOptional(Object? raw) {
  if (raw is! PersonaJson) return '';
  try {
    return MoneyDto.fromJson(raw).formatDisplay();
  } on FormatException {
    return '';
  }
}

int _parseHorizon(Object? raw, {int fallback = 30}) {
  if (raw is int && (raw == 30 || raw == 90)) return raw;
  return fallback;
}

/// Immutable navigation target tying an overview signal to an exact day and snapshot version.
final class OwnerDayDrilldownTarget {
  const OwnerDayDrilldownTarget({
    required this.signalId,
    required this.day,
    this.snapshotId = '',
    this.asOfDay = '',
    this.currency = '',
    this.horizonDays = 30,
    this.kind = 'selected',
    this.balanceDisplay = '',
    this.permissionsVersion = '',
  });

  final String signalId;
  final String day;
  final String snapshotId;
  final String asOfDay;
  final String currency;
  final int horizonDays;
  final String kind;
  final String balanceDisplay;
  final String permissionsVersion;

  String get dayLabel => formatDayShortRu(day);

  String get buttonLabel => switch (kind) {
    'first_gap' => 'Показать первый дефицит на $dayLabel',
    'minimum' => 'Показать минимум на $dayLabel',
    _ => 'Показать платежи на $dayLabel',
  };

  ValueKey<String> get buttonKey => ValueKey('owner_signal_open_${kind}_$signalId');
}

/// One daily balance point from `GET /api/v1/treasury/forecast` (`dailySeries`).
final class OwnerDayPoint {
  const OwnerDayPoint({required this.day, required this.p50, this.p10, this.p90});

  final String day;
  final MoneyDto p50;
  final MoneyDto? p10;
  final MoneyDto? p90;
}

/// One dated contribution row from `GET /api/v1/treasury/forecast` (`drilldownTrace`).
final class OwnerDayFlowLine {
  const OwnerDayFlowLine({
    required this.day,
    required this.reason,
    required this.amount,
    this.sourceId = '',
  });

  final String day;
  final String reason;
  final MoneyDto amount;
  final String sourceId;

  String get reasonLabel => _kFlowReasonLabels[reason] ?? reason;
}

/// Immutable client projection of the live `GET /api/v1/treasury/forecast` response.
final class OwnerCashDaySnapshot {
  const OwnerCashDaySnapshot({
    required this.id,
    required this.asOfDay,
    required this.horizonDays,
    required this.currency,
    required this.freeCashB0,
    required this.ensUpcomingReserve,
    required this.minBalanceP50,
    required this.firstGapP50Day,
    required this.dailySeries,
    required this.drilldownTrace,
    required this.narrativeSummaryRu,
    this.orgId = '',
    this.permissionsVersion = '',
  });

  final String id;
  final String asOfDay;
  final int horizonDays;
  final String currency;
  final MoneyDto freeCashB0;
  final MoneyDto ensUpcomingReserve;
  final MoneyDto minBalanceP50;
  final String firstGapP50Day;
  final List<OwnerDayPoint> dailySeries;
  final List<OwnerDayFlowLine> drilldownTrace;
  final String narrativeSummaryRu;
  final String orgId;
  final String permissionsVersion;

  factory OwnerCashDaySnapshot.fromForecastJson(PersonaJson raw) {
    final data = raw['data'] is PersonaJson ? raw['data'] as PersonaJson : raw;
    final id = _safeToken(data['id']);
    final asOfDay = _safeIsoDay(data['asOfDay']);
    final horizonDays = _parseHorizon(data['horizonDays'], fallback: 0);
    final currency = _safeString(data['currency']);
    if (id.isEmpty || asOfDay.isEmpty || horizonDays == 0 || currency.length != 3) {
      throw const FormatException('aifina.treasury.invalid_snapshot_header');
    }
    MoneyDto requireMoney(Object? value, String field) {
      if (value is! PersonaJson) {
        throw FormatException('aifina.treasury.missing_money:$field');
      }
      final parsed = MoneyDto.fromJson(value);
      if (parsed.currency != currency) {
        throw FormatException('aifina.treasury.currency_mismatch:$field');
      }
      return parsed;
    }

    final freeCashB0 = requireMoney(data['freeCashB0'], 'freeCashB0');
    final ensUpcomingReserve = requireMoney(data['ensUpcomingReserve'], 'ensUpcomingReserve');
    final minBalance = data['minBalance'];
    if (minBalance is! PersonaJson) {
      throw const FormatException('aifina.treasury.missing_min_balance');
    }
    final minBalanceP50 = requireMoney(minBalance['p50'], 'minBalance.p50');

    final rawFirstGaps = data['firstGapDays'];
    final firstGapP50Day = rawFirstGaps is List<Object?> && rawFirstGaps.length >= 2
        ? _safeIsoDay(rawFirstGaps[1])
        : '';

    final series = <OwnerDayPoint>[];
    final rawSeries = data['dailySeries'];
    if (rawSeries is List<Object?>) {
      for (final item in rawSeries) {
        if (item is! PersonaJson) continue;
        final day = _safeIsoDay(item['day']);
        if (day.isEmpty) continue;
        final p50 = requireMoney(item['p50'], 'dailySeries.p50');
        final p10 = item['p10'] is PersonaJson ? requireMoney(item['p10'], 'dailySeries.p10') : null;
        final p90 = item['p90'] is PersonaJson ? requireMoney(item['p90'], 'dailySeries.p90') : null;
        series.add(OwnerDayPoint(day: day, p50: p50, p10: p10, p90: p90));
      }
    }

    final trace = <OwnerDayFlowLine>[];
    final rawTrace = data['drilldownTrace'];
    if (rawTrace is List<Object?>) {
      for (final item in rawTrace) {
        if (item is! PersonaJson) continue;
        final day = _safeIsoDay(item['day']);
        if (day.isEmpty) continue;
        final contrib = item['contribution'];
        final rawP50 = contrib is PersonaJson ? contrib['p50'] : null;
        final amount = requireMoney(rawP50, 'drilldownTrace.p50');
        trace.add(
          OwnerDayFlowLine(
            day: day,
            reason: _safeString(item['reason']),
            amount: amount,
            sourceId: _safeToken(item['sourceId']),
          ),
        );
      }
    }

    return OwnerCashDaySnapshot(
      id: id,
      asOfDay: asOfDay,
      horizonDays: horizonDays,
      currency: currency,
      freeCashB0: freeCashB0,
      ensUpcomingReserve: ensUpcomingReserve,
      minBalanceP50: minBalanceP50,
      firstGapP50Day: firstGapP50Day,
      dailySeries: List<OwnerDayPoint>.unmodifiable(series),
      drilldownTrace: List<OwnerDayFlowLine>.unmodifiable(trace),
      narrativeSummaryRu: _safeString(data['narrativeSummaryRu']),
      orgId: _safeToken(data['orgId']),
      permissionsVersion: _safeToken(data['permissionsVersion']),
    );
  }

  /// First date achieving `minBalanceP50` (per cash.md tie-breaking rule).
  String get minimumP50Day {
    for (final point in dailySeries) {
      if (point.p50.minorString == minBalanceP50.minorString) return point.day;
    }
    return '';
  }

  OwnerDayPoint? findDay(String day) {
    for (final point in dailySeries) {
      if (point.day == day) return point;
    }
    return null;
  }

  /// Exact single-day flows only; never attributes other days' outflows to the selected day.
  List<OwnerDayFlowLine> flowsForDay(String day) =>
      drilldownTrace.where((row) => row.day == day).toList(growable: false);

  /// Fail-closed check ensuring header, series, and rows belong to the requested snapshot context.
  String? validateMatches({
    required String expectedOrgId,
    required String expectedSnapshotId,
    required String expectedAsOfDay,
    required String expectedCurrency,
    required String expectedPermissionsVersion,
    required int expectedHorizonDays,
  }) {
    if (expectedOrgId.isNotEmpty && orgId.isNotEmpty && orgId != expectedOrgId) {
      return 'Снимок принадлежит другой организации. Раскрытие остановлено.';
    }
    if (expectedSnapshotId.isNotEmpty && id != expectedSnapshotId) {
      return 'Снимок $expectedSnapshotId больше недоступен (доступен $id). '
          'Раскрытие остановлено до полного обновления.';
    }
    if (expectedPermissionsVersion.isNotEmpty &&
        permissionsVersion.isNotEmpty &&
        permissionsVersion != expectedPermissionsVersion) {
      return 'Версия прав изменилась ($expectedPermissionsVersion → $permissionsVersion). '
          'Раскрытие остановлено до полного обновления.';
    }
    if (expectedAsOfDay.isNotEmpty && asOfDay != expectedAsOfDay) {
      return 'Дата расчёта снимка не совпадает ($expectedAsOfDay ≠ $asOfDay). '
          'Раскрытие остановлено до полного обновления.';
    }
    if (expectedCurrency.isNotEmpty && currency != expectedCurrency) {
      return 'Валюта снимка не совпадает ($expectedCurrency ≠ $currency). '
          'Раскрытие остановлено до полного обновления.';
    }
    if (expectedHorizonDays > 0 && horizonDays != expectedHorizonDays) {
      return 'Горизонт снимка не совпадает ($expectedHorizonDays ≠ $horizonDays). '
          'Раскрытие остановлено до полного обновления.';
    }
    return null;
  }
}

/// Extracts verifiable day+snapshot drilldown targets from `studio.owner_cockpit` bindings
/// (and embedded `forecast` when present). Never fabricates missing dates or snapshot IDs.
Map<String, List<OwnerDayDrilldownTarget>> extractOwnerDayTargets(
  PersonaJson screen, {
  String fallbackSnapshotId = '',
  String fallbackAsOfDay = '',
  String fallbackCurrency = '',
  int fallbackHorizonDays = 30,
  String fallbackPermissionsVersion = '',
}) {
  final opCtx = screen['operationContext'] as PersonaJson?;
  final rawForecast = screen['forecast'] as PersonaJson?;
  final screenSnapshot = _safeToken(screen['snapshotId']).isNotEmpty
      ? _safeToken(screen['snapshotId'])
      : _safeToken(opCtx?['snapshotId']).isNotEmpty
      ? _safeToken(opCtx?['snapshotId'])
      : _safeToken(rawForecast?['id']).isNotEmpty
      ? _safeToken(rawForecast?['id'])
      : _safeToken(fallbackSnapshotId);
  final screenAsOf = _safeIsoDay(screen['asOfDay']).isNotEmpty
      ? _safeIsoDay(screen['asOfDay'])
      : _safeIsoDay(opCtx?['asOfDay']).isNotEmpty
      ? _safeIsoDay(opCtx?['asOfDay'])
      : _safeIsoDay(rawForecast?['asOfDay']).isNotEmpty
      ? _safeIsoDay(rawForecast?['asOfDay'])
      : _safeIsoDay(fallbackAsOfDay);
  final screenCurrency = _safeString(screen['currency']).isNotEmpty
      ? _safeString(screen['currency'])
      : _safeString(rawForecast?['currency']).isNotEmpty
      ? _safeString(rawForecast?['currency'])
      : _safeString(fallbackCurrency);
  final screenHorizon = _parseHorizon(
    screen['horizonDays'] ?? rawForecast?['horizonDays'],
    fallback: fallbackHorizonDays,
  );
  final screenPerm = _safeToken(screen['permissionsVersion']).isNotEmpty
      ? _safeToken(screen['permissionsVersion'])
      : _safeToken(opCtx?['permissionsVersion']).isNotEmpty
      ? _safeToken(opCtx?['permissionsVersion'])
      : _safeToken(fallbackPermissionsVersion);

  final bindings = screen['bindings'] as PersonaJson? ?? const <String, Object?>{};
  final result = <String, List<OwnerDayDrilldownTarget>>{};

  for (final entry in bindings.entries) {
    final b = entry.value;
    if (b is! PersonaJson || b['kind'] != 'AxfSignalData') continue;
    final snap = _safeToken(b['snapshotId']).isNotEmpty ? _safeToken(b['snapshotId']) : screenSnapshot;
    final asOf = _safeIsoDay(b['asOfDay']).isNotEmpty ? _safeIsoDay(b['asOfDay']) : screenAsOf;
    final valMap = b['value'] as PersonaJson?;
    final curr = _safeString(b['currency']).isNotEmpty
        ? _safeString(b['currency'])
        : screenCurrency.isNotEmpty
        ? screenCurrency
        : _safeString(valMap?['currency']);
    final horizon = _parseHorizon(b['horizonDays'], fallback: screenHorizon);
    final perm = _safeToken(b['permissionsVersion']).isNotEmpty
        ? _safeToken(b['permissionsVersion'])
        : screenPerm;

    final targets = <OwnerDayDrilldownTarget>[];
    final firstGapMap = b['firstGap'] as PersonaJson?;
    final firstGapDay = _safeIsoDay(b['firstGapDay']).isNotEmpty
        ? _safeIsoDay(b['firstGapDay'])
        : _safeIsoDay(firstGapMap?['day']);
    if (firstGapDay.isNotEmpty) {
      targets.add(
        OwnerDayDrilldownTarget(
          signalId: entry.key,
          day: firstGapDay,
          snapshotId: snap,
          asOfDay: asOf,
          currency: curr,
          horizonDays: horizon,
          kind: 'first_gap',
          balanceDisplay: _formatMoneyOptional(b['firstGapBalance'] ?? firstGapMap?['balance']),
          permissionsVersion: perm,
        ),
      );
    }

    final minMap = b['minimum'] as PersonaJson?;
    final minDay = _safeIsoDay(b['minimumDay']).isNotEmpty
        ? _safeIsoDay(b['minimumDay'])
        : _safeIsoDay(minMap?['day']);
    if (minDay.isNotEmpty) {
      targets.add(
        OwnerDayDrilldownTarget(
          signalId: entry.key,
          day: minDay,
          snapshotId: snap,
          asOfDay: asOf,
          currency: curr,
          horizonDays: horizon,
          kind: 'minimum',
          balanceDisplay: _formatMoneyOptional(b['minimumBalance'] ?? minMap?['balance'] ?? b['value']),
          permissionsVersion: perm,
        ),
      );
    }

    if (targets.isEmpty) {
      final singleDay = _safeIsoDay(b['day']).isNotEmpty
          ? _safeIsoDay(b['day'])
          : _safeIsoDay(b['date']).isNotEmpty
          ? _safeIsoDay(b['date'])
          : _safeIsoDay(b['selectedDay']);
      if (singleDay.isNotEmpty) {
        targets.add(
          OwnerDayDrilldownTarget(
            signalId: entry.key,
            day: singleDay,
            snapshotId: snap,
            asOfDay: asOf,
            currency: curr,
            horizonDays: horizon,
            kind: 'selected',
            balanceDisplay: _formatMoneyOptional(b['value']),
            permissionsVersion: perm,
          ),
        );
      }
    }

    if (targets.isNotEmpty) {
      result[entry.key] = targets;
    }
  }

  // Fallback to live `GET /api/v1/treasury/forecast` payload when embedded under `screen['forecast']`.
  if (rawForecast != null && !(result['forecast_minimum']?.isNotEmpty ?? false)) {
    try {
      final parsed = OwnerCashDaySnapshot.fromForecastJson(rawForecast);
      final targets = <OwnerDayDrilldownTarget>[];
      if (parsed.firstGapP50Day.isNotEmpty) {
        final gapPoint = parsed.findDay(parsed.firstGapP50Day);
        targets.add(
          OwnerDayDrilldownTarget(
            signalId: 'forecast_minimum',
            day: parsed.firstGapP50Day,
            snapshotId: parsed.id,
            asOfDay: parsed.asOfDay,
            currency: parsed.currency,
            horizonDays: parsed.horizonDays,
            kind: 'first_gap',
            balanceDisplay: gapPoint?.p50.formatDisplay() ?? '',
            permissionsVersion: parsed.permissionsVersion,
          ),
        );
      }
      final minDay = parsed.minimumP50Day;
      if (minDay.isNotEmpty && minDay != parsed.firstGapP50Day) {
        targets.add(
          OwnerDayDrilldownTarget(
            signalId: 'forecast_minimum',
            day: minDay,
            snapshotId: parsed.id,
            asOfDay: parsed.asOfDay,
            currency: parsed.currency,
            horizonDays: parsed.horizonDays,
            kind: 'minimum',
            balanceDisplay: parsed.minBalanceP50.formatDisplay(),
            permissionsVersion: parsed.permissionsVersion,
          ),
        );
      }
      if (targets.isNotEmpty) {
        result['forecast_minimum'] = targets;
      }
    } on FormatException {
      // Ignore malformed embedded forecast; leave targets empty (fail closed).
    }
  }

  return result;
}

class AfOwnerCockpitView extends StatelessWidget {
  const AfOwnerCockpitView({
    super.key,
    required this.screen,
    this.snapshotId = '',
    this.asOfDay = '',
    this.currency = '',
    this.horizonDays = 30,
    this.permissionsVersion = '',
    this.onOpenDay,
    this.signalFocusNodes,
    this.highlightedSignalId = '',
  });

  final PersonaJson screen;
  final String snapshotId;
  final String asOfDay;
  final String currency;
  final int horizonDays;
  final String permissionsVersion;
  final ValueChanged<OwnerDayDrilldownTarget>? onOpenDay;
  final Map<String, FocusNode>? signalFocusNodes;
  final String highlightedSignalId;

  @override
  Widget build(BuildContext context) {
    final schema = (screen['document'] as PersonaJson)['schemaJson'] as PersonaJson;
    final bindings = screen['bindings'] as PersonaJson;
    final dayTargets = onOpenDay == null
        ? const <String, List<OwnerDayDrilldownTarget>>{}
        : extractOwnerDayTargets(
            screen,
            fallbackSnapshotId: snapshotId,
            fallbackAsOfDay: asOfDay,
            fallbackCurrency: currency,
            fallbackHorizonDays: horizonDays,
            fallbackPermissionsVersion: permissionsVersion,
          );
    String money(Object? value) => MoneyDto.fromJson(value as PersonaJson).formatDisplay();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(schema['title'] as String),
        for (final n in screenNodes(schema['root'] as PersonaJson))
          if (bindings[n['id']] case final PersonaJson b)
            if (b['kind'] == 'AxfNarrativeData')
              Text(b['text'] as String)
            else if (b['kind'] == 'AxfSignalData')
              Focus(
                focusNode: signalFocusNodes?[n['id'] as String],
                child: Semantics(
                  label: b['intent'] as String,
                  child: AfCard(
                    key: ValueKey(n['id'] as String),
                    child: LayoutBuilder(
                      builder: (context, constraints) {
                        final id = n['id'] as String;
                        final title = Text(n['label'] as String, softWrap: true);
                        final subtitle = Text(
                          'Comparison ${money(b['comparison'])}${b['scheduledDays'] == null ? '' : ' · ${(b['scheduledDays'] as List<Object?>).join(' / ')}'}',
                          softWrap: true,
                        );
                        final trailing = Text(money(b['value']), softWrap: true);
                        final stacked = constraints.maxWidth < 400 || MediaQuery.textScalerOf(context).scale(14) > 18;
                        final targets = dayTargets[id] ?? const <OwnerDayDrilldownTarget>[];
                        final body = stacked
                            ? Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                spacing: 4,
                                children: [title, trailing, subtitle],
                              )
                            : AfListTile(title: title, subtitle: subtitle, trailing: trailing);
                        if (targets.isEmpty) return body;
                        return Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          spacing: 6,
                          children: [
                            body,
                            if (highlightedSignalId == id)
                              const Text('Исходный сигнал', key: ValueKey('owner_signal_origin_marker'), softWrap: true),
                            Wrap(
                              spacing: 8,
                              runSpacing: 6,
                              children: [
                                for (final target in targets)
                                  AfButton(
                                    key: target.buttonKey,
                                    onPressed: () => onOpenDay!(target),
                                    child: Text(target.buttonLabel, softWrap: true),
                                  ),
                              ],
                            ),
                          ],
                        );
                      },
                    ),
                  ),
                ),
              ),
      ],
    );
  }
}

/// Immutable bank-vs-book reconciliation and commitment basis shown in the owner breakdown.
/// Money stays strictly in `MoneyDto` (zero floating-point math).
final class OwnerBankReconciliationBasis {
  const OwnerBankReconciliationBasis({
    this.bankClosing,
    this.bookClosing,
    this.restrictedAmount,
    this.remainingRent,
    this.futureOutflowsTotal,
    this.movementVariance,
    this.bookVariance,
    this.continuityGapMessage = '',
    this.lastConfirmedVersion = '',
  });

  final MoneyDto? bankClosing;
  final MoneyDto? bookClosing;
  final MoneyDto? restrictedAmount;
  final MoneyDto? remainingRent;
  final MoneyDto? futureOutflowsTotal;
  final MoneyDto? movementVariance;
  final MoneyDto? bookVariance;
  final String continuityGapMessage;
  final String lastConfirmedVersion;

  bool get hasMovementVariance =>
      movementVariance != null && movementVariance!.minorString != '0';

  bool get hasBookVariance =>
      bookVariance != null && bookVariance!.minorString != '0';

  bool get needsReconciliation =>
      hasMovementVariance || hasBookVariance || continuityGapMessage.isNotEmpty;
}

/// Read-only day breakdown card rendering one exact snapshot day without mixing versions or days.
class AfOwnerDayPaymentsView extends StatelessWidget {
  const AfOwnerDayPaymentsView({
    super.key,
    required this.selectedDay,
    this.target,
    this.snapshot,
    this.loading = false,
    this.error = '',
    this.errorSupportRef = '',
    this.snapshotMismatch = false,
    this.dayMissing = false,
    this.authDenied = false,
    this.originPeriod = '',
    this.reconciliationBasis,
    this.showBreakdown = true,
    this.lastConfirmedVersion = '',
    this.allowDeferralRequest = false,
    this.onOpenBasis,
    this.onRequestDeferral,
    this.rowFocusNodes,
    this.deferralSlot,
    this.onRequestAccess,
    this.onRefreshDay,
    this.onRefreshAll,
    this.onBackToSignal,
    this.keyPrefix = 'owner_day',
  });

  final String selectedDay;
  final OwnerDayDrilldownTarget? target;
  final OwnerCashDaySnapshot? snapshot;
  final bool loading;
  final String error;
  final String errorSupportRef;
  final bool snapshotMismatch;
  final bool dayMissing;
  final bool authDenied;
  final String originPeriod;
  final OwnerBankReconciliationBasis? reconciliationBasis;
  final bool showBreakdown;
  final String lastConfirmedVersion;
  final bool allowDeferralRequest;
  final ValueChanged<OwnerDayFlowLine>? onOpenBasis;
  final ValueChanged<OwnerDayFlowLine>? onRequestDeferral;
  final Map<String, FocusNode>? rowFocusNodes;
  final Widget? deferralSlot;
  final VoidCallback? onRequestAccess;
  final VoidCallback? onRefreshDay;
  final VoidCallback? onRefreshAll;
  final VoidCallback? onBackToSignal;
  final String keyPrefix;

  @override
  Widget build(BuildContext context) {
    final activeDay = selectedDay.isNotEmpty ? selectedDay : (target?.day ?? '');
    final dayLabel = activeDay.isNotEmpty ? formatDayShortRu(activeDay) : 'не выбран';
    final snapId = snapshot?.id.isNotEmpty == true
        ? snapshot!.id
        : (target?.snapshotId.isNotEmpty == true ? target!.snapshotId : '');
    final confirmedVersion = lastConfirmedVersion.isNotEmpty
        ? lastConfirmedVersion
        : (reconciliationBasis?.lastConfirmedVersion ?? '');
    final dayPoint = !snapshotMismatch && !authDenied && snapshot != null && activeDay.isNotEmpty
        ? snapshot!.findDay(activeDay)
        : null;
    final flows = showBreakdown &&
            !snapshotMismatch &&
            !authDenied &&
            snapshot != null &&
            activeDay.isNotEmpty &&
            dayPoint != null
        ? snapshot!.flowsForDay(activeDay)
        : const <OwnerDayFlowLine>[];
    final basis = !snapshotMismatch && !authDenied ? reconciliationBasis : null;

    return AfCard(
      key: ValueKey('${keyPrefix}_payments_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          Text('Состав платежей на $dayLabel', key: ValueKey('${keyPrefix}_payments_title'), softWrap: true),
          if (activeDay.isNotEmpty)
            Text('Аргумент дня: $activeDay', key: ValueKey('${keyPrefix}_arg'), softWrap: true),
          if (snapId.isNotEmpty && !authDenied)
            Text('Снимок: $snapId', key: ValueKey('${keyPrefix}_snapshot_id'), softWrap: true),
          if (confirmedVersion.isNotEmpty && (authDenied || snapshotMismatch))
            Text(
              'Последняя подтверждённая версия: $confirmedVersion',
              key: ValueKey('${keyPrefix}_last_confirmed_version'),
              softWrap: true,
            ),
          if (snapshot != null && !snapshotMismatch && !authDenied) ...[
            Text('На дату расчёта: ${snapshot!.asOfDay}', key: ValueKey('${keyPrefix}_as_of'), softWrap: true),
            Text('Валюта: ${snapshot!.currency}', softWrap: true),
          ],
          if (originPeriod.isNotEmpty)
            Text('Период сохранён: $originPeriod', softWrap: true),
          if (loading)
            Text('Загружаем состав дня…', key: ValueKey('${keyPrefix}_loading'), softWrap: true)
          else if (error.isNotEmpty) ...[
            Text(error, key: ValueKey('${keyPrefix}_error'), softWrap: true),
            if (errorSupportRef.isNotEmpty)
              Text('Код обращения · $errorSupportRef', key: ValueKey('${keyPrefix}_support_ref'), softWrap: true),
          ] else if (snapshot != null && dayPoint != null) ...[
            if (!showBreakdown) ...[
              Text(
                basis?.needsReconciliation == true
                    ? 'Требуется сверка банка и учёта на $dayLabel.'
                    : 'Разрешённый итог на $dayLabel: ${dayPoint.p50.formatDisplay()}',
                key: ValueKey('${keyPrefix}_rollback_summary'),
                softWrap: true,
              ),
            ] else ...[
              Text('Начало горизонта: ${snapshot!.freeCashB0.formatDisplay()}', softWrap: true),
              Text('Резерв ЕНС: ${snapshot!.ensUpcomingReserve.formatDisplay()}', softWrap: true),
              if (basis?.bankClosing != null)
                Text(
                  'Остаток банка: ${basis!.bankClosing!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_bank_closing'),
                  softWrap: true,
                ),
              if (basis?.bookClosing != null)
                Text(
                  'Остаток по книге: ${basis!.bookClosing!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_book_closing'),
                  softWrap: true,
                ),
              if (basis?.restrictedAmount != null)
                Text(
                  'Ограничения: ${basis!.restrictedAmount!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_restricted'),
                  softWrap: true,
                ),
              if (basis?.remainingRent != null)
                Text(
                  'Остаток аренды: ${basis!.remainingRent!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_remaining_rent'),
                  softWrap: true,
                ),
              if (basis?.futureOutflowsTotal != null)
                Text(
                  'Будущий расход: ${basis!.futureOutflowsTotal!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_future_outflows'),
                  softWrap: true,
                ),
              if (basis?.movementVariance != null)
                Text(
                  'Расхождение оборота: ${basis!.movementVariance!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_movement_variance'),
                  softWrap: true,
                ),
              if (basis?.bookVariance != null)
                Text(
                  'Расхождение с книгой: ${basis!.bookVariance!.formatDisplay()}',
                  key: ValueKey('${keyPrefix}_book_variance'),
                  softWrap: true,
                ),
              if (basis != null && basis.continuityGapMessage.isNotEmpty)
                Text(
                  'Разрыв последовательности: ${basis.continuityGapMessage}',
                  key: ValueKey('${keyPrefix}_continuity_gap'),
                  softWrap: true,
                ),
              if (basis?.needsReconciliation == true)
                Text(
                  'Уверенный прогноз недоступен до завершения сверки.',
                  key: ValueKey('${keyPrefix}_reconciliation_warning'),
                  softWrap: true,
                ),
              Text('Минимум (p50): ${snapshot!.minBalanceP50.formatDisplay()}', softWrap: true),
              if (snapshot!.minimumP50Day.isNotEmpty)
                Text(
                  'День минимума (p50): ${formatDayShortRu(snapshot!.minimumP50Day)} (${snapshot!.minimumP50Day})',
                  key: ValueKey('${keyPrefix}_minimum_day'),
                  softWrap: true,
                ),
              if (snapshot!.firstGapP50Day.isNotEmpty)
                Text(
                  'Первый дефицит (p50): ${formatDayShortRu(snapshot!.firstGapP50Day)} (${snapshot!.firstGapP50Day})',
                  key: ValueKey('${keyPrefix}_first_gap'),
                  softWrap: true,
                ),
              Text(
                'Остаток на конец дня ($dayLabel): ${dayPoint.p50.formatDisplay()}',
                key: ValueKey('${keyPrefix}_closing'),
                softWrap: true,
              ),
              if (flows.isEmpty)
                Text('На $dayLabel платежей нет.', key: ValueKey('${keyPrefix}_empty_flows'), softWrap: true)
              else
                for (var i = 0; i < flows.length; i++)
                  AfCard(
                    key: ValueKey('${keyPrefix}_flow_$i'),
                    child: Wrap(
                      spacing: 8,
                      runSpacing: 4,
                      children: [
                        Text(flows[i].reasonLabel, softWrap: true),
                        if (flows[i].sourceId.isNotEmpty) Text(flows[i].sourceId, softWrap: true),
                        Text(flows[i].amount.formatDisplay(), softWrap: true),
                        if (onOpenBasis != null && flows[i].sourceId.isNotEmpty)
                          AfButton(
                            key: ValueKey('${keyPrefix}_open_basis_$i'),
                            onPressed: () => onOpenBasis!(flows[i]),
                            child: const Text('Открыть основание', softWrap: true),
                          ),
                        if (allowDeferralRequest &&
                            onRequestDeferral != null &&
                            flows[i].sourceId.isNotEmpty)
                          Focus(
                            focusNode: rowFocusNodes?[flows[i].sourceId],
                            child: AfButton(
                              key: ValueKey('${keyPrefix}_request_deferral_$i'),
                              onPressed: () => onRequestDeferral!(flows[i]),
                              child: const Text('Запросить перенос', softWrap: true),
                            ),
                          ),
                      ],
                    ),
                  ),
              if (deferralSlot != null) deferralSlot!,
              const Text(
                'Чтение не создаёт снимков и не отправляет черновик на подпись.',
                softWrap: true,
              ),
            ],
          ],
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              if (authDenied && onRequestAccess != null)
                AfButton(
                  key: ValueKey('${keyPrefix}_request_access_btn'),
                  primary: true,
                  onPressed: onRequestAccess,
                  child: const Text('Запросить доступ', softWrap: true),
                ),
              if (snapshotMismatch && onRefreshAll != null)
                AfButton(
                  key: ValueKey('${keyPrefix}_refresh_all_btn'),
                  primary: true,
                  onPressed: onRefreshAll,
                  child: const Text('Обновить всё', softWrap: true),
                ),
              if (dayMissing && onRefreshDay != null)
                AfButton(
                  key: ValueKey('${keyPrefix}_recalc_btn'),
                  primary: true,
                  onPressed: onRefreshDay,
                  child: const Text('Пересчитать', softWrap: true),
                ),
              if (!snapshotMismatch && !dayMissing && !authDenied && onRefreshDay != null)
                AfButton(
                  key: ValueKey('${keyPrefix}_refresh_btn'),
                  onPressed: onRefreshDay,
                  child: Text(error.isNotEmpty ? 'Повторить' : 'Обновить', softWrap: true),
                ),
              if (onBackToSignal != null)
                AfButton(
                  key: ValueKey('${keyPrefix}_back_to_signal_btn'),
                  onPressed: onBackToSignal,
                  child: const Text('Назад к сигналу', softWrap: true),
                ),
            ],
          ),
        ],
      ),
    );
  }
}
