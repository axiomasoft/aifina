import 'package:aifina_client/src/analytics/af_logistics_variance_panel.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';

LogisticsPeriodSnapshot _week({
  required String id,
  required String startDay,
  required String endDay,
  required String expenseMinor,
  String? revenueMinor,
}) => LogisticsPeriodSnapshot(
  id: id,
  label: id,
  startDay: startDay,
  endDay: endDay,
  expense: MoneyDto.fromJson({'minor': expenseMinor, 'currency': 'RUB'}),
  revenue: revenueMinor == null
      ? null
      : MoneyDto.fromJson({'minor': revenueMinor, 'currency': 'RUB'}),
);

void main() {
  test('Z188 exact rational comparison: +10000 delta, 10% twice, unknown without revenue', () {
    final res = evaluateLogisticsVariance(
      expectedOrgId: _orgA,
      actualOrgId: _orgA,
      basePeriod: _week(
        id: 'w49',
        startDay: '2026-12-01',
        endDay: '2026-12-07',
        expenseMinor: '2000000',
        revenueMinor: '20000000',
      ),
      currentPeriod: _week(
        id: 'w50',
        startDay: '2026-12-08',
        endDay: '2026-12-14',
        expenseMinor: '3000000',
        revenueMinor: '30000000',
      ),
    );
    expect(res.comparable, isTrue);
    expect(res.expenseDelta?.minorString, '1000000');
    expect(res.baseShare?.display, '10%');
    expect(res.currentShare?.display, '10%');
    expect(res.exactShareEqual, isTrue);

    final noBase = evaluateLogisticsVariance(
      expectedOrgId: _orgA,
      actualOrgId: _orgA,
      basePeriod: _week(
        id: 'w49',
        startDay: '2026-12-01',
        endDay: '2026-12-07',
        expenseMinor: '2000000',
        revenueMinor: '20000000',
      ),
      currentPeriod: _week(
        id: 'w50',
        startDay: '2026-12-08',
        endDay: '2026-12-14',
        expenseMinor: '3000000',
      ),
    );
    expect(noBase.comparable, isTrue);
    expect(noBase.currentShare?.known, isFalse);
    expect(noBase.currentShare?.display, 'неизвестна');
    expect(noBase.exactShareEqual, isNull);

    final mismatch = evaluateLogisticsVariance(
      expectedOrgId: _orgA,
      actualOrgId: _orgB,
      basePeriod: _week(id: 'w49', startDay: '2026-12-01', endDay: '2026-12-07', expenseMinor: '1'),
      currentPeriod: _week(id: 'w50', startDay: '2026-12-08', endDay: '2026-12-14', expenseMinor: '1'),
    );
    expect(mismatch.comparable, isFalse);
    expect(mismatch.reasonCode, 'org_mismatch');
  });

  test('HttpLogisticsVarianceDataSource hits real POST /api/v1/analytics/logistics-variance', () async {
    Uri? seenUri;
    String? seenMethod;
    final api = HttpPersonaTransport(
      HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18080'),
        httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
          seenMethod = method;
          seenUri = uri;
          return (
            statusCode: 200,
            body: {
              'orgId': _orgA,
              'comparison': {
                'comparable': true,
                'expenseDelta': {'minor': '1000000', 'currency': 'RUB'},
                'baseShare': {'known': true, 'exactNum': '2000000', 'exactDen': '20000000', 'display': '10%'},
                'currentShare': {'known': true, 'exactNum': '3000000', 'exactDen': '30000000', 'display': '10%'},
                'exactShareEqual': true,
              },
            },
          );
        },
      ),
    );
    final src = HttpLogisticsVarianceDataSource(api);
    final out = await src.evaluate(
      LogisticsVarianceRequest(
        id: 'alert_z188',
        orgId: _orgA,
        basisRef: 'doc_z188',
        currency: 'RUB',
        basePeriod: _week(
          id: 'w49',
          startDay: '2026-12-01',
          endDay: '2026-12-07',
          expenseMinor: '2000000',
          revenueMinor: '20000000',
        ),
        currentPeriod: _week(
          id: 'w50',
          startDay: '2026-12-08',
          endDay: '2026-12-14',
          expenseMinor: '3000000',
          revenueMinor: '30000000',
        ),
      ),
    );
    expect(seenMethod, 'POST');
    expect(seenUri?.path, '/api/v1/analytics/logistics-variance');
    expect(out.comparable, isTrue);
    expect(out.exactShareEqual, isTrue);
  });

  testWidgets('Z188 panel renders empty cue, no-causation note, and hides data on 403', (t) async {
    int periodClicks = 0;
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfLogisticsVariancePanel(
            state: const LogisticsPanelState(kind: LogisticsPanelKind.empty),
            onChangePeriod: () => periodClicks++,
          ),
        ),
      ),
    );
    await t.tap(find.byKey(const ValueKey('logistics_empty_change_period')));
    expect(periodClicks, 1);

    final comp = evaluateLogisticsVariance(
      expectedOrgId: _orgA,
      actualOrgId: _orgA,
      basePeriod: _week(
        id: 'w49',
        startDay: '2026-12-01',
        endDay: '2026-12-07',
        expenseMinor: '2000000',
        revenueMinor: '20000000',
      ),
      currentPeriod: _week(
        id: 'w50',
        startDay: '2026-12-08',
        endDay: '2026-12-14',
        expenseMinor: '3000000',
      ),
    );
    await t.pumpWidget(
      AfAppRoot(
        home: AfPage(
          body: AfLogisticsVariancePanel(
            state: LogisticsPanelState(kind: LogisticsPanelKind.ready, comparison: comp),
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('logistics_no_causation_note')), findsOneWidget);
    expect(find.textContaining('неизвестна'), findsOneWidget);

    await t.pumpWidget(
      const AfAppRoot(
        home: AfPage(
          body: AfLogisticsVariancePanel(
            state: LogisticsPanelState(kind: LogisticsPanelKind.denied),
          ),
        ),
      ),
    );
    expect(find.byKey(const ValueKey('logistics_variance_denied')), findsOneWidget);
    expect(find.byKey(const ValueKey('logistics_variance_delta')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
