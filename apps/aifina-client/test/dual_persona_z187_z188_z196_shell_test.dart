import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docId = 'doc_01J00000000000000000000196';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];
const _chiefSections = <String>['ledger', 'primary_docs'];

PersonaJson _fixtureOwnerScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['owner'] as PersonaJson);
}

final class _ContractServer {
  _ContractServer({
    required this.role,
    required this.orgId,
  });

  String role;
  String orgId;
  int taxStatus = 200;
  PersonaJson taxBody = <String, Object?>{};
  int logisticsStatus = 200;
  PersonaJson logisticsBody = <String, Object?>{};
  PersonaJson journalBody = <String, Object?>{};
  final List<String> requests = <String>[];

  PersonaJson get _destination => role == 'owner'
      ? <String, Object?>{
          'role': 'owner',
          'title': 'Руководитель',
          'screenKey': 'studio.owner_cockpit',
          'rowHeightPx': 44,
          'navSections': _ownerSections,
        }
      : <String, Object?>{
          'role': 'chief_accountant',
          'title': 'Главный бухгалтер',
          'screenKey': 'studio.chief_workbench',
          'rowHeightPx': 36,
          'navSections': _chiefSections,
        };

  HttpPersonaTransport buildTransport() => HttpPersonaTransport(
        HttpWsTransport(
          baseUri: Uri.parse('http://127.0.0.1:18080'),
          httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
            requests.add('$method ${uri.path}');
            if (uri.path == '/api/v1/ui/shell') {
              return (
                statusCode: 200,
                body: <String, Object?>{
                  'orgId': orgId,
                  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
                  'period': '2026-12-01 — 2026-12-31',
                  'freshness': '2026-12-21T10:00:00Z',
                  'asOfDay': '2026-12-20',
                  'currency': 'RUB',
                  'active': _destination,
                  'destinations': <PersonaJson>[_destination],
                },
              );
            }
            if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
              return (
                statusCode: 200,
                body: <String, Object?>{
                  'orgId': orgId,
                  'permissionsVersion': 'p7',
                  'taxRegisterAllowed': true,
                  'screen': _fixtureOwnerScreen(),
                },
              );
            }
            if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
              return (
                statusCode: 200,
                body: <String, Object?>{
                  'orgId': orgId,
                  'permissionsVersion': 'p7',
                  'drafts': <Object?>[],
                  'queueCount': 0,
                  'queueComplete': true,
                  'queueEmptyConfirmed': true,
                },
              );
            }
            if (uri.path == '/api/v1/personas/approvals') {
              return (
                statusCode: 200,
                body: <String, Object?>{
                  'data': <String, Object?>{'approvals': <Object?>[]},
                  'meta': <String, Object?>{},
                },
              );
            }
            if (uri.path == '/api/v1/tax/deadline') {
              return (statusCode: taxStatus, body: taxBody);
            }
            if (uri.path == '/api/v1/analytics/logistics-variance') {
              return (statusCode: logisticsStatus, body: logisticsBody);
            }
            if (uri.path.startsWith('/api/v1/ui/screens/studio.journal')) {
              return (statusCode: 200, body: journalBody);
            }
            return (
              statusCode: 200,
              body: <String, Object?>{'orgId': orgId, 'items': <Object?>[]},
            );
          },
        ),
      );
}

void main() {
  testWidgets(
    'L21a Z187 shell path over real HttpTaxDeadlineDataSource: 180000/170000, [5,25,28], 403, org switch, return',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1366, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final server = _ContractServer(role: 'owner', orgId: _orgA)
        ..taxBody = <String, Object?>{
          'data': <String, Object?>{
            'id': 'tax_z187',
            'orgId': _orgA,
            'label': 'Налоговое обязательство (VAT, 2026-Q4)',
            'dueDay': '2026-12-26',
            'calendarConfirmed': true,
            'scheduledDays': const <int>[],
            'obligation': const <String, Object?>{'minor': '18000000', 'currency': 'RUB'},
            'reserve': const <String, Object?>{'minor': '17000000', 'currency': 'RUB'},
            'basisId': 'rule_vat_2026_q4',
            'taxIncludedInForecast': true,
            'deductedOnce': true,
          },
        };

      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('shell_tax_a'),
            api: server.buildTransport(),
            account: const Text('owner'),
            orgId: _orgA,
          ),
        ),
      );
      await tester.pumpAndSettle();

      // cockpit -> Налоги -> open_deadline
      await tester.tap(find.byKey(const ValueKey('shell_nav_taxes')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('owner_primary_open_deadline')));
      await tester.pumpAndSettle();

      expect(server.requests, contains('GET /api/v1/tax/deadline'));
      expect(find.byKey(const ValueKey('tax_deadline_coverage')), findsOneWidget);
      expect(find.textContaining('Недостаёт'), findsOneWidget);

      // Return
      await tester.tap(find.byKey(const ValueKey('tax_deadline_back')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('tax_deadline_coverage')), findsNothing);

      // Covered 180000 / 180000
      server.taxBody = <String, Object?>{
        'data': <String, Object?>{
          'id': 'tax_z187',
          'orgId': _orgA,
          'label': 'Налоговое обязательство (VAT, 2026-Q4)',
          'dueDay': '2026-12-26',
          'calendarConfirmed': true,
          'scheduledDays': const <int>[],
          'obligation': const <String, Object?>{'minor': '18000000', 'currency': 'RUB'},
          'reserve': const <String, Object?>{'minor': '18000000', 'currency': 'RUB'},
        },
      };
      await tester.tap(find.byKey(const ValueKey('owner_primary_open_deadline')));
      await tester.pumpAndSettle();
      expect(find.text('Покрыто'), findsOneWidget);

      // Unconfirmed [5, 25, 28] — no coverage promise
      await tester.tap(find.byKey(const ValueKey('tax_deadline_back')));
      await tester.pumpAndSettle();
      server.taxBody = <String, Object?>{
        'data': <String, Object?>{
          'id': 'tax_z187_unconf',
          'orgId': _orgA,
          'label': 'Ближайшее налоговое обязательство (ЕНС)',
          'dueDay': null,
          'calendarConfirmed': false,
          'scheduledDays': const <int>[5, 25, 28],
          'obligation': const <String, Object?>{'minor': '18000000', 'currency': 'RUB'},
          'reserve': const <String, Object?>{'minor': '18000000', 'currency': 'RUB'},
        },
      };
      await tester.tap(find.byKey(const ValueKey('owner_primary_open_deadline')));
      await tester.pumpAndSettle();
      expect(find.text('Срок не подтверждён'), findsOneWidget);
      expect(find.textContaining('5 / 25 / 28'), findsWidgets);

      // 403 denied
      await tester.tap(find.byKey(const ValueKey('tax_deadline_back')));
      await tester.pumpAndSettle();
      server
        ..taxStatus = 403
        ..taxBody = <String, Object?>{'code': 'aifina.auth.permission_denied'};
      await tester.tap(find.byKey(const ValueKey('owner_primary_open_deadline')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('tax_deadline_denied')), findsOneWidget);

      // Org switch clears prior panel state
      final serverB = _ContractServer(role: 'owner', orgId: _orgB);
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('shell_tax_b'),
            api: serverB.buildTransport(),
            account: const Text('owner'),
            orgId: _orgB,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('tax_deadline_denied')), findsNothing);
    },
  );

  testWidgets(
    'L22a Z188 shell path over real HttpLogisticsVarianceDataSource: 1366/1367 rail, 403, empty, org switch, return',
    (tester) async {
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final server = _ContractServer(role: 'owner', orgId: _orgA)
        ..logisticsBody = <String, Object?>{
          'orgId': _orgA,
          'comparison': <String, Object?>{
            'comparable': true,
            'expenseDelta': const <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
            'baseShare': <String, Object?>{
              'known': true,
              'exactNum': '2000000',
              'exactDen': '20000000',
              'display': '10%',
            },
            'currentShare': <String, Object?>{
              'known': true,
              'exactNum': '3000000',
              'exactDen': '30000000',
              'display': '10%',
            },
            'exactShareEqual': true,
          },
        };

      await tester.binding.setSurfaceSize(const Size(1366, 900));
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('shell_pnl_a'),
            api: server.buildTransport(),
            account: const Text('owner'),
            orgId: _orgA,
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('shell_nav_pnl')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('owner_primary_explain_change')));
      await tester.pumpAndSettle();

      expect(server.requests, contains('POST /api/v1/analytics/logistics-variance'));
      expect(find.byKey(const ValueKey('logistics_variance_ready')), findsOneWidget);
      expect(find.textContaining('10%'), findsOneWidget);
      expect(find.byKey(const ValueKey('logistics_no_causation_note')), findsOneWidget);

      // 1367 px width keeps panel intact
      await tester.binding.setSurfaceSize(const Size(1367, 900));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('logistics_variance_ready')), findsOneWidget);

      // Return
      await tester.tap(find.byKey(const ValueKey('logistics_variance_back')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('logistics_variance_ready')), findsNothing);

      // Empty period
      server.logisticsBody = <String, Object?>{
        'orgId': _orgA,
        'comparison': <String, Object?>{'comparable': false, 'reasonCode': 'empty_period'},
      };
      await tester.tap(find.byKey(const ValueKey('owner_primary_explain_change')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('logistics_variance_empty')), findsOneWidget);

      // 403 denied
      await tester.tap(find.byKey(const ValueKey('logistics_empty_change_period')));
      await tester.pumpAndSettle();
      server
        ..logisticsStatus = 403
        ..logisticsBody = <String, Object?>{'code': 'aifina.auth.permission_denied'};
      await tester.tap(find.byKey(const ValueKey('owner_primary_explain_change')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('logistics_variance_denied')), findsOneWidget);

      // Org switch clears panel
      final serverB = _ContractServer(role: 'owner', orgId: _orgB);
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('shell_pnl_b'),
            api: serverB.buildTransport(),
            account: const Text('owner'),
            orgId: _orgB,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('logistics_variance_denied')), findsNothing);
    },
  );

  testWidgets(
    'L30a Z196 shell path on real studio.journal payload: 34050 -> -34050 net 0, replacement 33550, closed source, org switch, return',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1366, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final server = _ContractServer(role: 'chief_accountant', orgId: _orgA)
        ..journalBody = <String, Object?>{
          'orgId': _orgA,
          'postingGroupId': 'pgr_01',
          'journalEntryId': 'jrn_orig',
          'entries': <Object?>[
            <String, Object?>{
              'journalEntryId': 'jrn_orig',
              'entryId': 'jrn_orig',
              'bookCode': 'RSBU',
              'postingGroupId': 'pgr_01',
              'orgId': _orgA,
              'kind': 'original',
              'amount': const <String, Object?>{'minor': '34050', 'currency': 'RUB'},
              'reason': 'Поступление УПД №184',
            },
          ],
          'chain': <Object?>[
            <String, Object?>{
              'journalEntryId': 'jrn_orig',
              'entryId': 'jrn_orig',
              'bookCode': 'RSBU',
              'postingGroupId': 'pgr_01',
              'orgId': _orgA,
              'kind': 'original',
              'amount': const <String, Object?>{'minor': '34050', 'currency': 'RUB'},
              'reason': 'Поступление УПД №184',
            },
            <String, Object?>{
              'journalEntryId': 'jrn_rev',
              'entryId': 'jrn_rev',
              'bookCode': 'RSBU',
              'postingGroupId': 'pgr_02',
              'orgId': _orgA,
              'kind': 'reversal',
              'amount': const <String, Object?>{'minor': '-34050', 'currency': 'RUB'},
              'reason': 'Сторно ошибки суммы',
              'reversesEntryId': 'jrn_orig',
            },
          ],
          'draft': <String, Object?>{'id': _docId, 'number': 'УПД №184'},
        };

      final shellKey = GlobalKey();
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: shellKey,
            api: server.buildTransport(),
            account: const Text('chief'),
            orgId: _orgA,
            journalEntryDocId: _docId,
          ),
        ),
      );
      await tester.pumpAndSettle();

      (shellKey.currentState! as dynamic).focusTarget('studio.journal');
      await tester.pumpAndSettle();
      await tester.tap(find.text('Учёт'));
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('journal_chain_net')), findsOneWidget);
      expect(find.textContaining('Обратных групп: 1'), findsOneWidget);
      expect(find.byKey(const ValueKey('journal_source_snapshot')), findsOneWidget);
      expect(find.byKey(const ValueKey('journal_correction_btn')), findsOneWidget);

      // Replacement 33550 with closed source hides source fields and correction command
      server.journalBody = <String, Object?>{
        'orgId': _orgA,
        'postingGroupId': 'pgr_03',
        'journalEntryId': 'jrn_repl',
        'sourceDenied': true,
        'entries': <Object?>[
          <String, Object?>{
            'journalEntryId': 'jrn_repl',
            'entryId': 'jrn_repl',
            'bookCode': 'RSBU',
            'postingGroupId': 'pgr_03',
            'orgId': _orgA,
            'kind': 'replacement',
            'amount': const <String, Object?>{'minor': '33550', 'currency': 'RUB'},
            'reason': 'Замена на 33550',
            'replacesEntryId': 'jrn_orig',
          },
        ],
        'chain': <Object?>[
          <String, Object?>{
            'journalEntryId': 'jrn_orig',
            'entryId': 'jrn_orig',
            'bookCode': 'RSBU',
            'postingGroupId': 'pgr_01',
            'orgId': _orgA,
            'kind': 'original',
            'amount': const <String, Object?>{'minor': '34050', 'currency': 'RUB'},
            'reason': 'Исходная',
          },
          <String, Object?>{
            'journalEntryId': 'jrn_rev',
            'entryId': 'jrn_rev',
            'bookCode': 'RSBU',
            'postingGroupId': 'pgr_02',
            'orgId': _orgA,
            'kind': 'reversal',
            'amount': const <String, Object?>{'minor': '-34050', 'currency': 'RUB'},
            'reason': 'Сторно',
            'reversesEntryId': 'jrn_orig',
          },
          <String, Object?>{
            'journalEntryId': 'jrn_repl',
            'entryId': 'jrn_repl',
            'bookCode': 'RSBU',
            'postingGroupId': 'pgr_03',
            'orgId': _orgA,
            'kind': 'replacement',
            'amount': const <String, Object?>{'minor': '33550', 'currency': 'RUB'},
            'reason': 'Замена на 33550',
            'replacesEntryId': 'jrn_orig',
          },
        ],
      };
      await tester.tap(find.byKey(const ValueKey('ledger_open_entry_btn')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('journal_source_snapshot')), findsNothing);
      expect(find.byKey(const ValueKey('journal_correction_btn')), findsNothing);
      expect(find.byKey(const ValueKey('journal_source_closed_notice')), findsOneWidget);

      // Return
      await tester.tap(find.byKey(const ValueKey('journal_chain_back')));
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('journal_source_closed_notice')), findsNothing);

      // Org switch clears prior journal state
      final serverB = _ContractServer(role: 'chief_accountant', orgId: _orgB);
      await tester.pumpWidget(
        AfAppRoot(
          home: AfDualPersonaShell(
            key: const ValueKey('shell_chief_b'),
            api: serverB.buildTransport(),
            account: const Text('chief'),
            orgId: _orgB,
            journalEntryDocId: _docId,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('journal_chain_net')), findsNothing);
    },
  );
}
