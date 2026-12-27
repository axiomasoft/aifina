import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'af_owner_cash_snapshot.dart';

export 'af_owner_cash_snapshot.dart';

Iterable<PersonaJson> screenNodes(PersonaJson root) sync* {
  yield root;
  for (final child in (root['children'] as List<Object?>? ?? []).cast<PersonaJson>()) {
    yield* screenNodes(child);
  }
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
                        final stacked =
                            constraints.maxWidth < 400 || MediaQuery.textScalerOf(context).scale(14) > 18;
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
                              const Text(
                                'Исходный сигнал',
                                key: ValueKey('owner_signal_origin_marker'),
                                softWrap: true,
                              ),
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
    this.snapshotId = '',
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
  final String snapshotId;

  bool get hasMovementVariance =>
      movementVariance != null && movementVariance!.minorString != '0';

  bool get hasBookVariance =>
      bookVariance != null && bookVariance!.minorString != '0';

  bool get needsReconciliation =>
      hasMovementVariance || hasBookVariance || continuityGapMessage.isNotEmpty;

  /// Parses an optional `reconciliationBasis` object from a forecast response payload.
  /// Enforces `MoneyDto` string amounts, currency match, and optional `snapshotId` match.
  static OwnerBankReconciliationBasis? fromForecastJson(
    PersonaJson raw, {
    required String expectedCurrency,
    required String expectedSnapshotId,
  }) {
    final data = raw['data'] is PersonaJson ? raw['data'] as PersonaJson : raw;
    final basisRaw = data['reconciliationBasis'];
    if (basisRaw == null) return null;
    if (basisRaw is! PersonaJson) {
      throw const FormatException('aifina.treasury.invalid_reconciliation_basis');
    }
    final basisSnap = basisRaw['snapshotId'] is String
        ? (basisRaw['snapshotId'] as String).trim()
        : '';
    if (basisSnap.isNotEmpty && basisSnap != expectedSnapshotId) {
      throw FormatException(
        'aifina.treasury.reconciliation_snapshot_mismatch:$basisSnap!=$expectedSnapshotId',
      );
    }
    MoneyDto? optMoney(String field) {
      final value = basisRaw[field];
      if (value == null) return null;
      if (value is! PersonaJson) {
        throw FormatException('aifina.treasury.invalid_money:reconciliationBasis.$field');
      }
      final parsed = MoneyDto.fromJson(value);
      if (parsed.currency != expectedCurrency) {
        throw FormatException('aifina.treasury.currency_mismatch:reconciliationBasis.$field');
      }
      return parsed;
    }

    final gapMsg = basisRaw['continuityGapMessage'] is String
        ? (basisRaw['continuityGapMessage'] as String).trim()
        : '';
    final confirmed = basisRaw['lastConfirmedVersion'] is String
        ? (basisRaw['lastConfirmedVersion'] as String).trim()
        : '';
    return OwnerBankReconciliationBasis(
      bankClosing: optMoney('bankClosing'),
      bookClosing: optMoney('bookClosing'),
      restrictedAmount: optMoney('restrictedAmount'),
      remainingRent: optMoney('remainingRent'),
      futureOutflowsTotal: optMoney('futureOutflowsTotal'),
      movementVariance: optMoney('movementVariance'),
      bookVariance: optMoney('bookVariance'),
      continuityGapMessage: gapMsg,
      lastConfirmedVersion: confirmed,
      snapshotId: basisSnap,
    );
  }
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
    this.snapshotMissing = false,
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
  final bool snapshotMissing;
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
    final blocked = snapshotMismatch || snapshotMissing || authDenied;
    final snapId = snapshot?.id.isNotEmpty == true
        ? snapshot!.id
        : (target?.snapshotId.isNotEmpty == true ? target!.snapshotId : '');
    final confirmedVersion = lastConfirmedVersion.isNotEmpty
        ? lastConfirmedVersion
        : (reconciliationBasis?.lastConfirmedVersion ?? '');
    final dayPoint = !blocked && snapshot != null && activeDay.isNotEmpty
        ? snapshot!.findDay(activeDay)
        : null;
    final flows = showBreakdown && !blocked && snapshot != null && activeDay.isNotEmpty && dayPoint != null
        ? snapshot!.flowsForDay(activeDay)
        : const <OwnerDayFlowLine>[];
    final basis = !blocked ? reconciliationBasis : null;
    final requiresFullRefresh = snapshotMismatch || snapshotMissing;

    return AfCard(
      key: ValueKey('${keyPrefix}_payments_card'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 6,
        children: [
          Text('Состав платежей на $dayLabel', key: ValueKey('${keyPrefix}_payments_title'), softWrap: true),
          if (activeDay.isNotEmpty)
            Text('Аргумент дня: $activeDay', key: ValueKey('${keyPrefix}_arg'), softWrap: true),
          if (snapId.isNotEmpty && !authDenied && !snapshotMissing)
            Text('Снимок: $snapId', key: ValueKey('${keyPrefix}_snapshot_id'), softWrap: true),
          if (confirmedVersion.isNotEmpty && blocked)
            Text(
              'Последняя подтверждённая версия: $confirmedVersion',
              key: ValueKey('${keyPrefix}_last_confirmed_version'),
              softWrap: true,
            ),
          if (snapshot != null && !blocked) ...[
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
              if (requiresFullRefresh && onRefreshAll != null)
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
              if (!requiresFullRefresh && !dayMissing && !authDenied && onRefreshDay != null)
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
