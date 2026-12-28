/// Exact, AI-free Z187 tax deadline obligation and coverage evaluation for Flutter (`L21a`).
///
/// Mirrors `apps/aifina-web/src/cockpit/taxDeadline.ts` and `AfTaxDeadlinePanel.tsx`.
/// Never uses `double`/`num` for money, never promises coverage from unconfirmed
/// legacy `scheduledDays: [5, 25, 28]`, and rejects homonymous chief-accountant
/// tax calculation keys inside owner views.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

typedef TaxDeadlineJson = Map<String, Object?>;

final _safeIdRe = RegExp(r'^[A-Za-z0-9._:-]{1,128}$');
final _safeDayRe = RegExp(r'^\d{4}-\d{2}-\d{2}$');

/// Reject homonymous chief-accountant tax calculation keys inside owner views.
bool isChiefTaxCalculationKey(String? key) {
  if (key == null) return false;
  final normalized = key.trim().toLowerCase();
  if (normalized.isEmpty) return false;
  return normalized == 'tax.calculation.run' ||
      normalized == 'tax.declaration.sign_submit' ||
      normalized == 'tax.ens_notification.prepare' ||
      normalized.contains('chief_accountant') ||
      normalized.contains('tax_calculation');
}

BigInt _parseMinor(MoneyDto dto) => BigInt.parse(dto.minorString);

/// Nearest tax obligation snapshot bound to a single organization and permissions epoch.
final class TaxDeadlineObligation {
  const TaxDeadlineObligation({
    required this.id,
    required this.label,
    required this.obligation,
    required this.reserve,
    required this.calendarConfirmed,
    this.orgId,
    this.dueDay,
    this.forecastTotal,
    this.scheduledDays = const <int>[],
    this.basisId,
    this.basisLabel,
    this.basisPageCount,
    this.permissionsVersion,
    this.chiefCalcKey,
  });

  final String id;
  final String? orgId;
  final String label;
  final String? dueDay;
  final MoneyDto obligation;
  final MoneyDto reserve;
  final MoneyDto? forecastTotal;
  final bool calendarConfirmed;
  final List<int> scheduledDays;
  final String? basisId;
  final String? basisLabel;
  final int? basisPageCount;
  final String? permissionsVersion;
  final String? chiefCalcKey;

  /// Tax reserve is always included inside the cash forecast once (never double-deducted).
  bool get taxIncludedInForecast => true;
  bool get deductedOnce => true;

  /// Returns `null` if a chief calculation key leaked onto the obligation.
  String? get safeBasisId =>
      (basisId != null && !isChiefTaxCalculationKey(basisId)) ? basisId : null;

  /// Returns true when the server explicitly confirmed a concrete due date.
  bool get hasConfirmedDueDate =>
      calendarConfirmed && dueDay != null && _safeDayRe.hasMatch(dueDay!);

  factory TaxDeadlineObligation.fromLegacyBinding(
    TaxDeadlineJson binding, {
    String? orgId,
    String? permissionsVersion,
  }) {
    final reserve = MoneyDto.fromJson(binding['value'] as TaxDeadlineJson);
    final rawDays = binding['scheduledDays'];
    final days = rawDays is List<Object?>
        ? rawDays
              .whereType<int>()
              .where((d) => d >= 1 && d <= 31)
              .toList(growable: false)
        : const <int>[];
    final rawBasis = binding['basisDocId'] as String?;
    return TaxDeadlineObligation(
      id: 'tax_reserve_nearest',
      orgId: orgId,
      label: 'Ближайшее налоговое обязательство (ЕНС)',
      dueDay: null,
      obligation: reserve,
      reserve: reserve,
      calendarConfirmed: false,
      scheduledDays: days,
      basisId: (rawBasis != null && !isChiefTaxCalculationKey(rawBasis))
          ? rawBasis
          : null,
      basisLabel: rawBasis != null ? 'Основание резерва (только чтение)' : null,
      permissionsVersion: permissionsVersion,
    );
  }

  factory TaxDeadlineObligation.fromJson(TaxDeadlineJson raw) {
    final data = raw['data'] is TaxDeadlineJson ? raw['data']! as TaxDeadlineJson : raw;
    final rawId = (data['id'] as String?)?.trim() ?? '';
    final id = _safeIdRe.hasMatch(rawId) ? rawId : 'tax_deadline';
    final rawDue = (data['dueDay'] as String?)?.trim() ?? '';
    final dueDay = _safeDayRe.hasMatch(rawDue) ? rawDue : null;
    final rawBasis = (data['basisId'] as String?)?.trim();
    final safeBasis =
        (rawBasis != null && rawBasis.isNotEmpty && !isChiefTaxCalculationKey(rawBasis))
        ? rawBasis
        : null;
    final rawDays = data['scheduledDays'];
    final days = rawDays is List<Object?>
        ? rawDays
              .whereType<int>()
              .where((d) => d >= 1 && d <= 31)
              .toList(growable: false)
        : const <int>[];
    return TaxDeadlineObligation(
      id: id,
      orgId: (data['orgId'] as String?)?.trim(),
      label: ((data['label'] as String?)?.trim().isNotEmpty ?? false)
          ? (data['label']! as String).trim()
          : 'Ближайшее налоговое обязательство',
      dueDay: dueDay,
      obligation: MoneyDto.fromJson(data['obligation'] as TaxDeadlineJson),
      reserve: MoneyDto.fromJson(data['reserve'] as TaxDeadlineJson),
      forecastTotal: data['forecastTotal'] is TaxDeadlineJson
          ? MoneyDto.fromJson(data['forecastTotal']! as TaxDeadlineJson)
          : null,
      calendarConfirmed: data['calendarConfirmed'] == true && dueDay != null,
      scheduledDays: days,
      basisId: safeBasis,
      basisLabel: (data['basisLabel'] as String?)?.trim(),
      basisPageCount: data['basisPageCount'] as int?,
      permissionsVersion: (data['permissionsVersion'] as String?)?.trim(),
      chiefCalcKey: (data['chiefCalcKey'] as String?)?.trim(),
    );
  }
}

enum TaxCoverageStatus { calendarUnconfirmed, currencyMismatch, covered, shortfall }

final class TaxCoverageEvaluation {
  const TaxCoverageEvaluation({
    required this.status,
    required this.promiseAllowed,
    required this.display,
    required this.detail,
    this.difference,
  });

  final TaxCoverageStatus status;
  final bool promiseAllowed;
  final MoneyDto? difference;
  final String display;
  final String detail;
}

/// Evaluate exact integer minor-unit tax coverage for Z187 without double-deducting forecast.
TaxCoverageEvaluation evaluateTaxCoverage(TaxDeadlineObligation deadline) {
  if (!deadline.hasConfirmedDueDate) {
    final daysHint = deadline.scheduledDays.isEmpty
        ? ''
        : ' (справочные дни: ${deadline.scheduledDays.join(' / ')})';
    return TaxCoverageEvaluation(
      status: TaxCoverageStatus.calendarUnconfirmed,
      promiseAllowed: false,
      display: 'Срок не подтверждён',
      detail:
          'Календарь компании не подтверждён$daysHint. Обещание покрытия недоступно.',
    );
  }
  if (deadline.reserve.currency != deadline.obligation.currency) {
    return const TaxCoverageEvaluation(
      status: TaxCoverageStatus.currencyMismatch,
      promiseAllowed: false,
      display: 'Несовпадение валюты',
      detail: 'Валюта резерва и налогового обязательства различаются.',
    );
  }
  final reserveMinor = _parseMinor(deadline.reserve);
  final obligationMinor = _parseMinor(deadline.obligation);
  final diffMinor = reserveMinor - obligationMinor;
  if (diffMinor >= BigInt.zero) {
    final surplus = MoneyDto.fromJson(<String, Object?>{
      'minor': diffMinor.toString(),
      'currency': deadline.reserve.currency,
    });
    return TaxCoverageEvaluation(
      status: TaxCoverageStatus.covered,
      promiseAllowed: true,
      difference: surplus,
      display: 'Покрыто',
      detail:
          'Резерв покрывает обязательство на ${deadline.dueDay}. '
          'Налог учтён в прогнозе один раз.',
    );
  }
  final shortfall = MoneyDto.fromJson(<String, Object?>{
    'minor': (-diffMinor).toString(),
    'currency': deadline.reserve.currency,
  });
  return TaxCoverageEvaluation(
    status: TaxCoverageStatus.shortfall,
    promiseAllowed: false,
    difference: shortfall,
    display: 'Недостаёт ${shortfall.formatDisplay()}',
    detail:
        'Для срока ${deadline.dueDay} недостаёт ${shortfall.formatDisplay()}. '
        'Повторное вычитание из прогноза не выполняется.',
  );
}

final class TaxDeadlineBasisItem {
  const TaxDeadlineBasisItem({
    required this.id,
    required this.label,
    required this.date,
    required this.amount,
  });

  final String id;
  final String label;
  final String date;
  final MoneyDto amount;
}

enum TaxDeadlinePanelKind { idle, loading, empty, denied, error, ready }

enum TaxDeadlineBasisKind { idle, loading, denied, error, ready }

final class TaxDeadlineBasisState {
  const TaxDeadlineBasisState({
    required this.kind,
    this.items = const <TaxDeadlineBasisItem>[],
    this.message = '',
    this.supportRef = '',
    this.page = 0,
    this.pageCount = 0,
    this.hasMore = false,
  });

  const TaxDeadlineBasisState.idle() : this(kind: TaxDeadlineBasisKind.idle);

  final TaxDeadlineBasisKind kind;
  final List<TaxDeadlineBasisItem> items;
  final String message;
  final String supportRef;
  final int page;
  final int pageCount;
  final bool hasMore;
}

final class TaxDeadlinePanelState {
  const TaxDeadlinePanelState({
    required this.kind,
    this.deadline,
    this.coverage,
    this.message = '',
    this.supportRef = '',
    this.fromLegacyFallback = false,
  });

  final TaxDeadlinePanelKind kind;
  final TaxDeadlineObligation? deadline;
  final TaxCoverageEvaluation? coverage;
  final String message;
  final String supportRef;
  final bool fromLegacyFallback;
}

/// Live HTTP source for Z187 tax deadline reads targeting `GET /api/v1/tax/deadline`.
class HttpTaxDeadlineDataSource implements TaxDeadlineDataSource {
  const HttpTaxDeadlineDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<TaxDeadlineObligation?> loadNearestDeadline({
    required String orgId,
    required String permissionsVersion,
  }) async {
    final raw = await _api.request('tax/deadline');
    final data = raw['data'] is TaxDeadlineJson ? raw['data']! as TaxDeadlineJson : raw;
    final respOrg = (data['orgId'] as String?)?.trim();
    if (respOrg != null && respOrg.isNotEmpty && respOrg != orgId) {
      throw StateError('aifina.auth.org_mismatch');
    }
    return TaxDeadlineObligation.fromJson(data);
  }

  @override
  Future<List<TaxDeadlineBasisItem>> loadBasisPage({
    required String orgId,
    required String deadlineId,
    required String basisId,
    int page = 1,
  }) async {
    return const <TaxDeadlineBasisItem>[];
  }
}

/// Optional live source for Z187 tax deadline reads backed by `GET /api/v1/tax/deadline`.
abstract interface class TaxDeadlineDataSource {
  Future<TaxDeadlineObligation?> loadNearestDeadline({
    required String orgId,
    required String permissionsVersion,
  });

  Future<List<TaxDeadlineBasisItem>> loadBasisPage({
    required String orgId,
    required String deadlineId,
    required String basisId,
    int page = 1,
  });
}

/// Thin owner-side Z187 tax deadline obligation and coverage panel.
class AfTaxDeadlinePanel extends StatelessWidget {
  const AfTaxDeadlinePanel({
    super.key,
    required this.state,
    this.basisState = const TaxDeadlineBasisState.idle(),
    this.onCheckCalendar,
    this.onOpenBasis,
    this.onLoadMoreBasis,
    this.onRetry,
    this.onBack,
  });

  final TaxDeadlinePanelState state;
  final TaxDeadlineBasisState basisState;
  final VoidCallback? onCheckCalendar;
  final VoidCallback? onOpenBasis;
  final VoidCallback? onLoadMoreBasis;
  final VoidCallback? onRetry;
  final VoidCallback? onBack;

  @override
  Widget build(BuildContext context) {
    switch (state.kind) {
      case TaxDeadlinePanelKind.idle:
        return const SizedBox.shrink();
      case TaxDeadlinePanelKind.loading:
        return const AfCard(
          key: ValueKey('tax_deadline_loading'),
          child: Text('Загружаем ближайший налоговый срок и статус календаря…', softWrap: true),
        );
      case TaxDeadlinePanelKind.empty:
        return AfCard(
          key: const ValueKey('tax_deadline_empty'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Подтверждённый налоговый срок не найден.',
                softWrap: true,
              ),
              AfButton(
                key: const ValueKey('tax_deadline_empty_check_calendar'),
                onPressed: onCheckCalendar,
                child: const Text('Проверить настройку календаря с бухгалтером', softWrap: true),
              ),
            ],
          ),
        );
      case TaxDeadlinePanelKind.denied:
        return AfCard(
          key: const ValueKey('tax_deadline_denied'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Доступ к налоговому обязательству отозван.',
                softWrap: true,
              ),
              if (state.supportRef.isNotEmpty)
                Text('Код обращения · ${state.supportRef}', softWrap: true),
              if (onBack != null)
                AfButton(
                  key: const ValueKey('tax_deadline_back'),
                  onPressed: onBack,
                  child: const Text('Вернуться к календарю', softWrap: true),
                ),
            ],
          ),
        );
      case TaxDeadlinePanelKind.error:
        return AfCard(
          key: const ValueKey('tax_deadline_error'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(
                state.message.isNotEmpty
                    ? state.message
                    : 'Не удалось загрузить ближайший налоговый срок.',
                softWrap: true,
              ),
              if (state.supportRef.isNotEmpty)
                Text('Код обращения · ${state.supportRef}', softWrap: true),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (onRetry != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_retry'),
                      onPressed: onRetry,
                      child: const Text('Повторить', softWrap: true),
                    ),
                  if (onCheckCalendar != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_empty_check_calendar'),
                      onPressed: onCheckCalendar,
                      child: const Text(
                        'Проверить настройку календаря с бухгалтером',
                        softWrap: true,
                      ),
                    ),
                  if (onBack != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_back'),
                      onPressed: onBack,
                      child: const Text('Вернуться к календарю', softWrap: true),
                    ),
                ],
              ),
            ],
          ),
        );
      case TaxDeadlinePanelKind.ready:
        final deadline = state.deadline;
        if (deadline == null) return const SizedBox.shrink();
        final coverage = state.coverage ?? evaluateTaxCoverage(deadline);
        final basisId = deadline.safeBasisId;
        final chiefBlocked = isChiefTaxCalculationKey(deadline.chiefCalcKey);
        return AfCard(
          key: ValueKey('tax_deadline_ready_${deadline.id}'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            spacing: 6,
            children: [
              Text(deadline.label, key: const ValueKey('tax_deadline_title'), softWrap: true),
              Text(
                deadline.hasConfirmedDueDate
                    ? 'Срок: ${deadline.dueDay}'
                    : 'Срок не подтверждён (справочные дни: ${deadline.scheduledDays.join(' / ')})',
                key: const ValueKey('tax_deadline_due'),
                softWrap: true,
              ),
              Text(
                'Обязательство: ${deadline.obligation.formatDisplay()} · '
                'Резерв: ${deadline.reserve.formatDisplay()}',
                key: const ValueKey('tax_deadline_amounts'),
                softWrap: true,
              ),
              if (deadline.forecastTotal != null)
                Text(
                  'Состав прогноза (налог учтён один раз): '
                  '${deadline.forecastTotal!.formatDisplay()}',
                  key: const ValueKey('tax_deadline_forecast_total'),
                  softWrap: true,
                ),
              Text(
                coverage.display,
                key: const ValueKey('tax_deadline_coverage'),
                softWrap: true,
              ),
              Text(coverage.detail, softWrap: true),
              if (chiefBlocked)
                const Text(
                  'Расчёт главбуха не открывается из карточки руководителя.',
                  key: ValueKey('tax_deadline_chief_blocked'),
                  softWrap: true,
                ),
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  if (basisId != null && onOpenBasis != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_open_basis'),
                      onPressed: onOpenBasis,
                      child: const Text('Открыть основание', softWrap: true),
                    ),
                  if (!deadline.hasConfirmedDueDate && onCheckCalendar != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_empty_check_calendar'),
                      onPressed: onCheckCalendar,
                      child: const Text(
                        'Проверить настройку календаря с бухгалтером',
                        softWrap: true,
                      ),
                    ),
                  if (onBack != null)
                    AfButton(
                      key: const ValueKey('tax_deadline_back'),
                      onPressed: onBack,
                      child: const Text('Вернуться к календарю', softWrap: true),
                    ),
                ],
              ),
              if (basisState.kind == TaxDeadlineBasisKind.loading)
                const Text(
                  'Загружаем основание обязательства…',
                  key: ValueKey('tax_deadline_basis_loading'),
                  softWrap: true,
                )
              else if (basisState.kind == TaxDeadlineBasisKind.denied)
                Text(
                  basisState.message.isNotEmpty
                      ? basisState.message
                      : 'Основание недоступно для текущей роли.',
                  key: const ValueKey('tax_deadline_basis_denied'),
                  softWrap: true,
                )
              else if (basisState.kind == TaxDeadlineBasisKind.ready) ...[
                for (final row in basisState.items)
                  Text(
                    '${row.date} · ${row.label} · ${row.amount.formatDisplay()}',
                    key: ValueKey('tax_deadline_basis_row_${row.id}'),
                    softWrap: true,
                  ),
                if (basisState.hasMore && onLoadMoreBasis != null)
                  AfButton(
                    key: const ValueKey('tax_deadline_basis_more'),
                    onPressed: onLoadMoreBasis,
                    child: const Text('Загрузить следующую страницу', softWrap: true),
                  ),
              ],
            ],
          ),
        );
    }
  }
}
