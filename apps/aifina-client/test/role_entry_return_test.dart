import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];

PersonaJson _money(String minor) => <String, Object?>{'minor': minor, 'currency': 'RUB'};

PersonaJson _dayPoint(String day, String p50Minor) => <String, Object?>{
  'day': day,
  'p10': _money(p50Minor),
  'p50': _money(p50Minor),
  'p90': _money(p50Minor),
};

PersonaJson _flow(String day, String reason, String minor, String sourceId) => <String, Object?>{
  'day': day,
  'reason': reason,
  'sourceId': sourceId,
  'contribution': <String, Object?>{
    'p10': _money(minor),
    'p50': _money(minor),
    'p90': _money(minor),
  },
};

PersonaJson _ownerScreen({required bool empty}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  if (empty) {
    screen['bindings'] = <String, Object?>{};
  } else {
    final bindings = Map<String, Object?>.from(screen['bindings'] as PersonaJson);
    bindings['forecast_minimum'] = <String, Object?>{
      'kind': 'AxfSignalData',
      'value': _money('-12000000'),
      'comparison': _money('0'),
      'intent': 'danger',
      'snapshotId': 'snap_z185',
      'asOfDay': '2026-12-21',
      'horizonDays': 30,
      'currency': 'RUB',
      'permissionsVersion': 'p1',
      'firstGap': <String, Object?>{'day': '2026-12-26', 'balance': _money('-2000000')},
      'minimum': <String, Object?>{'day': '2026-12-28', 'balance': _money('-12000000')},
    };
    screen['operationContext'] = <String, Object?>{
      'snapshotId': 'snap_z185',
      'asOfDay': '2026-12-21',
      'permissionsVersion': 'p1',
    };
    screen['currency'] = 'RUB';
    screen['horizonDays'] = 30;
    screen['bindings'] = bindings;
  }
  return screen;
}

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return fixture['chiefAccountant'] as PersonaJson;
}

PersonaJson _z185Snapshot() => <String, Object?>{
  'orgId': _orgA,
  'id': 'snap_z185',
  'asOfDay': '2026-12-21',
  'horizonDays': 30,
  'currency': 'RUB',
  'freeCashB0': _money('42000000'),
  'ensUpcomingReserve': _money('0'),
  'minBalance': <String, Object?>{
    'p10': _money('-12000000'),
    'p50': _money('-12000000'),
    'p90': _money('-12000000'),
  },
  'firstGapDays': <Object?>[null, '2026-12-26', null],
  'dailySeries': <PersonaJson>[
    _dayPoint('2026-12-26', '-2000000'),
    _dayPoint('2026-12-28', '-12000000'),
    _dayPoint('2026-12-29', '11000000'),
  ],
  'drilldownTrace': <PersonaJson>[
    _flow('2026-12-26', 'supplier_payment', '-44000000', 'doc_01J000000000000000000026'),
    _flow('2026-12-28', 'scheduled_outflow', '-10000000', 'doc_01J000000000000000000028'),
    _flow('2026-12-29', 'ar_collection', '23000000', 'doc_01J000000000000000000029'),
  ],
  'narrativeSummaryRu': 'Первый разрыв 26 декабря (−20 000 ₽), минимум 28 декабря (−120 000 ₽).',
};

final class _OwnerReturnApi implements PersonaTransport, ForecastSnapshotApi {
  _OwnerReturnApi({required this.empty});

  bool empty;
  int screenReads = 0;
  int writes = 0;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'permissionsVersion': 'p1',
        'active': <String, Object?>{
          'role': 'owner',
          'screenKey': 'studio.owner_cockpit',
          'title': 'Owner Cockpit',
          'navSections': _ownerSections,
          'rowHeightPx': 44,
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'owner',
            'screenKey': 'studio.owner_cockpit',
            'title': 'Owner Cockpit',
            'navSections': _ownerSections,
            'rowHeightPx': 44,
          },
        ],
      };
    }
    if (screen == 'studio.owner_cockpit') {
      screenReads++;
      return <String, Object?>{'orgId': _orgA, 'screen': _ownerScreen(empty: empty)};
    }
    throw StateError('Unexpected screen: $screen');
  }

  @override
  Future<PersonaJson> loadForecastSnapshot({
    required String asOfDay,
    required String currency,
    int horizonDays = 30,
    String? expectedSnapshotId,
  }) async => _z185Snapshot();

  @override
  Future<void> activate(String role) async {
    writes++;
    throw StateError('Unexpected activate: $role');
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes++;
    throw StateError('Unexpected write: $draft');
  }
}

final class _ChiefReturnApi implements PersonaTransport {
  _ChiefReturnApi({required this.empty, this.omitCompleteness = false});

  bool empty;
  bool omitCompleteness;
  int writes = 0;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _orgA,
        'permissionsVersion': 'p1',
        'active': <String, Object?>{
          'role': 'chief_accountant',
          'screenKey': 'studio.chief_workbench',
          'title': 'Chief Accountant Workbench',
          'navSections': <String>['ledger', 'primary_docs'],
          'rowHeightPx': 28,
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'chief_accountant',
            'screenKey': 'studio.chief_workbench',
            'title': 'Chief Accountant Workbench',
            'navSections': <String>['ledger', 'primary_docs'],
            'rowHeightPx': 28,
          },
        ],
      };
    }
    if (screen == 'studio.chief_workbench') {
      final drafts = empty
          ? <PersonaJson>[]
          : <PersonaJson>[
              <String, Object?>{
                'id': 'doc_01J000000000000000000184',
                'orgId': _orgA,
                'number': 'УПД №184',
                'date': '2026-12-21',
                'revision': 1,
                'lines': <PersonaJson>[],
              },
              <String, Object?>{
                'id': 'doc_01J000000000000000000185',
                'orgId': _orgA,
                'number': 'УПД №185',
                'date': '2026-12-21',
                'revision': 1,
                'lines': <PersonaJson>[],
              },
            ];
      return <String, Object?>{
        'orgId': _orgA,
        'screen': _chiefScreen(),
        'drafts': drafts,
        'canCreateDraft': true,
        if (!omitCompleteness) ...<String, Object?>{
          'queueCount': drafts.length,
          'queueComplete': true,
          'queueEmptyConfirmed': drafts.isEmpty,
        },
      };
    }
    throw StateError('Unexpected screen: $screen');
  }

  @override
  Future<void> activate(String role) async {
    writes++;
    throw StateError('Unexpected activate: $role');
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async {
    writes++;
    throw StateError('Unexpected write: $draft');
  }
}

void main() {
  testWidgets('Owner open_risk targets first deficit, empty check-sources button reloads, PopScope pops ownerBackStack', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final api = _OwnerReturnApi(empty: true);
    await t.pumpWidget(AfDualPersonaShell(api: api, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();

    // Empty cockpit renders actionable 'Проверить источники данных' button.
    final checkBtn = find.byKey(const ValueKey('owner_empty_check_sources'));
    expect(checkBtn, findsOneWidget);
    expect(find.text('Проверить источники данных'), findsOneWidget);

    final readsBefore = api.screenReads;
    api.empty = false;
    await t.tap(checkBtn);
    await t.pumpAndSettle();
    expect(api.screenReads, greaterThan(readsBefore));
    expect(find.byKey(const ValueKey('owner_empty_check_sources')), findsNothing);

    // Primary open_risk opens first_gap (26 Dec, -20 000), not minimum (28 Dec, -120 000).
    await t.tap(find.byKey(const ValueKey('owner_primary_open_risk')));
    await t.pumpAndSettle();
    expect(find.text('Показать платежи на 26 декабря'), findsOneWidget);
    expect(find.text('Аргумент дня: 2026-12-26'), findsOneWidget);
    expect(find.textContaining('−20\u00a0000,00 RUB'), findsWidgets);

    // System Back pops ownerBackStack back to cockpit via PopScope.
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('owner_section_cockpit')), findsOneWidget);
    expect(api.writes, 0);
    expect(t.takeException(), isNull);
  });

  testWidgets('Chief confirmed empty shows first-doc cue, omits create when incomplete, and PopScope returns from detail', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final unconfirmed = _ChiefReturnApi(empty: true, omitCompleteness: true);
    await t.pumpWidget(AfDualPersonaShell(api: unconfirmed, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsNothing);
    expect(find.byKey(const ValueKey('chief_empty_queue_hint')), findsNothing);

    final emptyApi = _ChiefReturnApi(empty: true);
    await t.pumpWidget(AfDualPersonaShell(key: UniqueKey(), api: emptyApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_empty_queue_hint')), findsOneWidget);
    expect(find.textContaining('Создать первый документ'), findsOneWidget);
    expect(find.byKey(const ValueKey('chief_create_receipt_btn')), findsOneWidget);

    final filledApi = _ChiefReturnApi(empty: false);
    await t.pumpWidget(AfDualPersonaShell(key: UniqueKey(), api: filledApi, orgId: _orgA, account: const SizedBox()));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);

    // System Back pops DetailSplitDocWorkbench detail back to queue list.
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    final row184 = find.byKey(const ValueKey('chief_queue_row_doc_01J000000000000000000184'));
    final row185 = find.byKey(const ValueKey('chief_queue_row_doc_01J000000000000000000185'));
    expect(row184, findsOneWidget);
    expect(row185, findsOneWidget);

    // Opening a row and pressing system Back pops historyBack to queue list.
    await t.tap(row185);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsOneWidget);
    await t.binding.handlePopRoute();
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('chief_detail_title')), findsNothing);
    expect(row184, findsOneWidget);
    expect(filledApi.writes, 0);
    expect(t.takeException(), isNull);
  });
}
