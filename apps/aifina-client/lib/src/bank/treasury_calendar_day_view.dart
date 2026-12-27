/// Thin Flutter view for read-only treasury calendar day composition (`L24a` / `L44a`).
///
/// Reuses [OwnerCashDaySnapshot] and optional [AfCalendarDeferralPanel] slot without
/// adding business logic or `double`/`num` money math. Never creates a payment or sends
/// a deferral request on read/open.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../cockpit/af_owner_cockpit_view.dart';

const String kCfoTreasuryScreenId = 'aifina.cfo.treasury';
const String kBankCalendarScreenId = 'aifina.bank_treasury_operator.calendar';
const String kOpenDayActionId = 'open_day';

final class TreasuryCalendarDayView extends StatelessWidget {
  const TreasuryCalendarDayView({
    super.key,
    required this.screenId,
    required this.heading,
    required this.actionLabel,
    required this.emptyStepLabel,
    required this.abilityLabel,
    required this.selectedDay,
    this.snapshot,
    this.incompleteSnapshot = false,
    this.accessDenied = false,
    this.loading = false,
    this.errorMessage = '',
    this.onReload,
    this.onOpenDay,
    this.onEmptyAction,
    this.onSelectFlow,
    this.deferralSlot,
  });

  final String screenId;
  final String heading;
  final String actionLabel;
  final String emptyStepLabel;
  final String abilityLabel;
  final String selectedDay;
  final OwnerCashDaySnapshot? snapshot;
  final bool incompleteSnapshot;
  final bool accessDenied;
  final bool loading;
  final String errorMessage;
  final VoidCallback? onReload;
  final ValueChanged<String>? onOpenDay;
  final VoidCallback? onEmptyAction;
  final ValueChanged<OwnerDayFlowLine>? onSelectFlow;
  final Widget? deferralSlot;

  @override
  Widget build(BuildContext context) {
    final snap = snapshot;
    final dayLines = snap == null
        ? const <OwnerDayFlowLine>[]
        : (selectedDay.isEmpty
            ? snap.drilldownTrace
            : snap.drilldownTrace.where((l) => l.day == selectedDay).toList(growable: false));
    final dayPoint = snap == null || selectedDay.isEmpty
        ? null
        : snap.dailySeries.where((p) => p.day == selectedDay).firstOrNull;

    return AfCard(
      key: ValueKey('treasury_calendar_view_$screenId'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfHeading(heading),
              AfButton(
                key: ValueKey('treasury_open_day_btn_$screenId'),
                primary: true,
                onPressed: accessDenied || onOpenDay == null
                    ? null
                    : () => onOpenDay!(selectedDay),
                child: Text(actionLabel),
              ),
              if (onReload != null)
                AfButton(
                  key: ValueKey('treasury_calendar_reload_$screenId'),
                  onPressed: onReload,
                  child: const Text('Обновить'),
                ),
            ],
          ),
          Text(
            'Экран: $screenId · действие: $kOpenDayActionId · допуск: $abilityLabel. '
            'Просмотр не отправляет заявку и не создаёт платёж.',
            key: ValueKey('treasury_calendar_meta_$screenId'),
            softWrap: true,
          ),
          if (errorMessage.isNotEmpty)
            AfCard(
              key: ValueKey('treasury_calendar_error_$screenId'),
              child: Text(errorMessage, softWrap: true),
            ),
          if (accessDenied)
            const AfCard(
              key: ValueKey('treasury_calendar_denied'),
              child: Text(
                'Доступ к календарю или основанию закрыт. Сведения скрыты.',
                softWrap: true,
              ),
            )
          else if (incompleteSnapshot)
            const AfCard(
              key: ValueKey('treasury_calendar_incomplete'),
              child: Text(
                'Неполная версия снимка — вывод о достаточности остатка недоступен.',
                softWrap: true,
              ),
            )
          else if (loading)
            AfCard(
              key: ValueKey('treasury_calendar_loading_$screenId'),
              child: const Text(
                'Загрузка снимка дня...',
                softWrap: true,
              ),
            )
          else if (snap == null || (selectedDay.isNotEmpty && dayLines.isEmpty && dayPoint == null))
            AfCard(
              key: ValueKey('treasury_calendar_empty_$screenId'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('Нет данных за выбранную дату или диапазон.', softWrap: true),
                  AfButton(
                    key: ValueKey('treasury_calendar_empty_step_$screenId'),
                    onPressed: onEmptyAction ?? onReload,
                    child: Text(emptyStepLabel),
                  ),
                ],
              ),
            )
          else ...[
            Text(
              'Снимок: ${snap.id} · начало ряда: ${snap.freeCashB0.formatDisplay()} · '
              'минимум: ${snap.minBalanceP50.formatDisplay()} (${snap.firstGapP50Day})',
              key: ValueKey('treasury_calendar_summary_$screenId'),
              softWrap: true,
            ),
            if (dayPoint != null)
              Text(
                'Остаток на ${dayPoint.day}: ${dayPoint.p50.formatDisplay()}',
                key: ValueKey('treasury_calendar_day_balance_$screenId'),
                softWrap: true,
              ),
            for (final line in dayLines)
              AfCard(
                key: ValueKey('treasury_calendar_line_${line.sourceId}'),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      '${line.day} · ${line.reason} · ${line.sourceId} · ${line.amount.formatDisplay()}',
                      softWrap: true,
                    ),
                    if (onSelectFlow != null)
                      AfButton(
                        key: ValueKey('treasury_calendar_defer_${line.sourceId}'),
                        onPressed: () => onSelectFlow!(line),
                        child: const Text('Перенести'),
                      ),
                  ],
                ),
              ),
            if (deferralSlot != null) deferralSlot!,
          ],
        ],
      ),
    );
  }
}
