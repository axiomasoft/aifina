import 'package:aifina_client/src/cockpit/af_tax_deadline_panel.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';

TaxDeadlineObligation _z187({
  required String reserveMinor,
  required bool calendarConfirmed,
  String? dueDay = '2026-12-26',
  List<int> scheduledDays = const [26],
  String? basisId = 'doc_01J000000000000000000E6',
  String? chiefCalcKey,
}) => TaxDeadlineObligation(
  id: 'tax_deadline_z187',
  orgId: _orgA,
  label: 'ЕНС · декабрь 2026',
  dueDay: dueDay,
  obligation: MoneyDto.fromJson(const {'minor': '18000000', 'currency': 'RUB'}),
  reserve: MoneyDto.fromJson({'minor': reserveMinor, 'currency': 'RUB'}),
  forecastTotal: MoneyDto.fromJson(const {'minor': '54000000', 'currency': 'RUB'}),
  calendarConfirmed: calendarConfirmed,
  scheduledDays: scheduledDays,
  basisId: basisId,
  chiefCalcKey: chiefCalcKey,
);

void main() {
  test('Z187 exact coverage: 180000 covered, 170000 shortfall 10000, unconfirmed no promise', () {
    final covered = evaluateTaxCoverage(_z187(reserveMinor: '18000000', calendarConfirmed: true));
    expect(covered.status, TaxCoverageStatus.covered);
    expect(covered.promiseAllowed, isTrue);
    expect(covered.difference?.minorString, '0');
    expect(covered.display, 'Покрыто');

    final short = evaluateTaxCoverage(_z187(reserveMinor: '17000000', calendarConfirmed: true));
    expect(short.status, TaxCoverageStatus.shortfall);
    expect(short.promiseAllowed, isFalse);
    expect(short.difference?.minorString, '1000000');
    expect(short.display, contains('Недостаёт'));

    final unconfirmed = evaluateTaxCoverage(
      _z187(
        reserveMinor: '18000000',
        calendarConfirmed: false,
        dueDay: null,
        scheduledDays: const [5, 25, 28],
      ),
    );
    expect(unconfirmed.status, TaxCoverageStatus.calendarUnconfirmed);
    expect(unconfirmed.promiseAllowed, isFalse);
    expect(unconfirmed.difference, isNull);
    expect(unconfirmed.detail, contains('5 / 25 / 28'));

    expect(isChiefTaxCalculationKey('tax.calculation.run'), isTrue);
    expect(isChiefTaxCalculationKey('tax.declaration.sign_submit'), isTrue);
    expect(
      _z187(
        reserveMinor: '18000000',
        calendarConfirmed: true,
        basisId: 'tax.calculation.run',
      ).safeBasisId,
      isNull,
    );
  });

  testWidgets('Z187 panel renders empty cue, shortfall, basis denied, and blocks chief key', (t) async {
    int checkCalendarClicks = 0;
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfTaxDeadlinePanel(
            state: const TaxDeadlinePanelState(kind: TaxDeadlinePanelKind.empty),
            onCheckCalendar: () => checkCalendarClicks++,
          ),
        ),
      ),
    );
    await t.tap(find.byKey(const ValueKey('tax_deadline_empty_check_calendar')));
    expect(checkCalendarClicks, 1);

    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfTaxDeadlinePanel(
            state: TaxDeadlinePanelState(
              kind: TaxDeadlinePanelKind.ready,
              deadline: _z187(
                reserveMinor: '17000000',
                calendarConfirmed: true,
                basisId: 'tax.calculation.run',
                chiefCalcKey: 'tax.calculation.run',
              ),
            ),
            basisState: const TaxDeadlineBasisState(
              kind: TaxDeadlineBasisKind.denied,
              message: 'Основание недоступно для роли.',
            ),
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('tax_deadline_coverage')), findsOneWidget);
    expect(find.textContaining('Недостаёт'), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_deadline_forecast_total')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_deadline_chief_blocked')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_deadline_open_basis')), findsNothing);
    expect(find.byKey(const ValueKey('tax_deadline_basis_denied')), findsOneWidget);
    expect(t.takeException(), isNull);
  });
}
