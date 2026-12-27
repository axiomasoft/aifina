import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/month_close_http_source.dart';
import 'package:aifina_client/src/shell/month_close_readiness_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _period = '2026-12';

PersonaJson _chiefShell(String orgId, {String period = _period}) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'close', 'reports'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': period,
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': chief,
    'destinations': <PersonaJson>[chief],
    'help': <String>['Помощь'],
  };
}

PersonaJson _chiefPage(String orgId) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'ООО «Север»',
  'role': 'chief_accountant',
  'period': _period,
  'permissionsVersion': 'p7',
  'drafts': const <Object?>[],
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'studio.chief_workbench',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'studio.chief_workbench',
        'title': 'Главный бухгалтер',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
  },
};

UiSchemaV2 _minimalSchema() => const UiSchemaV2(
  schemaVersion: '2.0',
  schemaId: 'ledger.manual_memo',
  revisionId: 'rev_1',
  title: 'Memo',
  entityRef: 'ledger.manual_memo',
  rawJson: <String, Object?>{
    'schemaVersion': '2.0',
    'schemaId': 'ledger.manual_memo',
    'revisionId': 'rev_1',
    'title': 'Memo',
    'component': 'AfPage',
    'children': <Object?>[],
  },
);

Map<String, Object?> _v2Finding({
  required String orgId,
  required String sourceCode,
  String? displayCode,
  String translationVersion = kMcTranslationVersion,
  required String objectKind,
  required String objectId,
  required String message,
  String severity = 'BLOCKING',
  String route = 'ledger.account.entries',
  String catalog = kMcLedgerCatalog,
  String revision = kMcLedgerRevision,
}) => <String, Object?>{
  'rule_code': displayCode ?? sourceCode,
  'severity': severity,
  'object_ref': objectId,
  'message': message,
  'finding_ref': <String, Object?>{
    'schemaVersion': kMcSchemaVersionV2,
    'origin': <String, Object?>{
      'orgId': orgId,
      'bookCode': 'RSBU',
      'postingPeriod': _period,
      'checkVersion': 'chk-v2',
      'catalog': catalog,
      'revision': revision,
      'sourceCode': sourceCode,
      'objectKind': objectKind,
      'objectId': objectId,
    },
    if (displayCode != null)
      'translation': <String, Object?>{
        'targetCatalog': kMcCopilotCatalog,
        'targetRevision': kMcCopilotRevision,
        'displayCode': displayCode,
        'translationVersion': translationVersion,
      },
    'severity': severity,
    'source': catalog == kMcLedgerCatalog ? 'LEDGER_PRECHECK' : 'COPILOT_PREDICATE',
    'actionRoute': route,
  },
};

void main() {
  testWidgets(
    'AifinaApp wires HttpMonthCloseReadinessDataSource into AfDualPersonaShell and supports Z156 roundtrip timing',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1367, 900));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      var fixedD = false;
      var runPosts = 0;
      const amountMinor = '-1250'; // second-amount repeat vs Z156 base -500
      final capturedReportQueries = <Map<String, Object?>>[];

      final http = HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:18081'),
        httpExecutor: ({
          required String method,
          required Uri uri,
          required Map<String, String> headers,
          String? bodyJson,
        }) async {
          final p = uri.path;
          if (p == '/api/v1/ui/shell') {
            return (statusCode: 200, body: _chiefShell(_orgA));
          }
          if (p.startsWith('/api/v1/ui/screens/')) {
            return (statusCode: 200, body: _chiefPage(_orgA));
          }
          if (p == '/api/v1/ledger/month-close/run') {
            runPosts++;
            return (statusCode: 403, body: <String, Object?>{'code': 'forbidden'});
          }
          if (p == '/api/v1/metadata/views/analytics.month_close_findings') {
            final rows = <Object?>[
              if (!fixedD)
                _v2Finding(
                  orgId: _orgA,
                  sourceCode: 'MC-01',
                  displayCode: 'MC-02',
                  objectKind: 'account',
                  objectId: 'C',
                  message: 'Остаток $amountMinor по документу Д',
                ),
              _v2Finding(
                orgId: _orgA,
                sourceCode: 'MC-12',
                displayCode: 'MC-01',
                objectKind: 'period',
                objectId: _period,
                message: 'Дисбаланс периода 250 по группе Е',
                route: 'ledger.period.reconciliation',
              ),
            ];
            return (
              statusCode: 200,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'postingPeriod': _period,
                  'scheduleSha256': 'sha_sched_2',
                  'packSha256': 'sha_pack_2',
                  'checksEvaluated': 36,
                  'passed': false,
                  'rows': rows,
                },
                'meta': <String, Object?>{'requestId': 'req_1', 'policyEpoch': 7},
              },
            );
          }
          if (p == '/api/v1/reports/query') {
            final parsed = bodyJson == null
                ? <String, Object?>{}
                : jsonDecode(bodyJson) as Map<String, Object?>;
            capturedReportQueries.add(parsed);
            return (
              statusCode: 200,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'pinnedWatermark': '101',
                  'rows': <Object?>[
                    <String, Object?>{
                      'accountId': 'C',
                      'accountCode': 'C',
                      'documentId': 'doc_D_1250',
                      'period': <String, String>{
                        'start': '2026-12-01',
                        'end': '2026-12-31',
                      },
                      'offBalance': false,
                      'openingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'openingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverCr': <String, String>{'minor': '1250', 'currency': 'RUB'},
                      'closingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '1250', 'currency': 'RUB'},
                      'warning': null,
                    },
                  ],
                },
              },
            );
          }
          return (statusCode: 404, body: <String, Object?>{'code': 'not_found'});
        },
      );
      final persona = HttpPersonaTransport(http);

      await t.pumpWidget(
        AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: _orgA,
            transport: http,
            initialSchema: _minimalSchema(),
            personaTransport: persona,
            writeMode: 'CLOUD',
          ),
          initialSection: 'close',
        ),
      );
      await t.pumpAndSettle();

      final shell = t.widget<AfDualPersonaShell>(find.byType(AfDualPersonaShell));
      expect(shell.monthCloseSource, isA<HttpMonthCloseReadinessDataSource>());

      await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('L1 MC-01 → A1 MC-02'), findsOneWidget);
      expect(find.textContaining('L1 MC-12 → A1 MC-01'), findsOneWidget);
      expect(find.textContaining('-1250'), findsOneWidget);

      const rowKey = 'ledger_precheck:mc-36-l1:MC-01:C';
      final sw = Stopwatch()..start();
      await t.tap(find.byKey(const ValueKey('mc_open_$rowKey')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('mc_detail_empty')), findsNothing);
      expect(find.textContaining('-1250'), findsWidgets);
      expect(capturedReportQueries.last['viewKey'], 'reports.osv');
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      sw.stop();
      expect(find.byKey(const ValueKey('mc_detail_empty')), findsOneWidget);
      final rowFocus = Focus.of(
        t.element(find.byKey(const ValueKey('mc_row_$rowKey'))),
        scopeOk: false,
      );
      expect(rowFocus.hasFocus || rowFocus.hasPrimaryFocus, isTrue);
      // Record real measured return time in seconds (well within interactive threshold).
      final returnSec = sw.elapsedMicroseconds / 1000000.0;
      debugPrint('J09A_RETURN_TIME_SEC=${returnSec.toStringAsFixed(6)}');
      expect(returnSec, lessThan(5.0));

      // Also verify MC-12 (ledger.period.reconciliation) uses valid reports.osv query
      // and never sends reports.reconciliation without partyId/contractId/roles.
      const mc12RowKey = 'ledger_precheck:mc-36-l1:MC-12:$_period';
      await t.tap(find.byKey(const ValueKey('mc_open_$mc12RowKey')));
      await t.pumpAndSettle();
      expect(capturedReportQueries.last['viewKey'], 'reports.osv');
      expect(find.byKey(const ValueKey('mc_detail_empty')), findsNothing);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();

      fixedD = true;
      await t.tap(find.byKey(const ValueKey('mc_check_readiness_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('L1 MC-01 → A1 MC-02'), findsNothing);
      expect(find.textContaining('L1 MC-12 → A1 MC-01'), findsOneWidget);
      expect(runPosts, 0);
    },
  );

  test(
    'HttpMonthCloseReadinessDataSource handles Z156 second-amount, Z157 errors/tampering/org mismatch, Z159 reconcile, and Z165 export revocation over loopback TCP',
    () async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      var mode = 'ok';
      var reportMode = 'other';
      var actionResultMode = 'rejected_no_effect';
      var exportStatus = 200;
      var runPostCount = 0;
      final reportQueries = <Map<String, Object?>>[];

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(server.close);
      server.listen((req) async {
        final p = req.uri.path;
        if (p == '/api/v1/ledger/month-close/run') {
          runPostCount++;
          req.response.statusCode = 403;
          req.response.headers.contentType = ContentType.json;
          req.response.write(jsonEncode(<String, Object?>{'code': 'forbidden'}));
          await req.response.close();
          return;
        }
        if (p == '/api/v1/reports/export/pdf' || p == '/api/v1/reports/export/xlsx') {
          if (exportStatus != 200) {
            req.response.statusCode = exportStatus;
            req.response.headers.contentType = ContentType.json;
            req.response.write(
              jsonEncode(<String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'detail': 'revoked on page 2',
              }),
            );
          } else if (p.endsWith('/pdf')) {
            req.response.headers.contentType = ContentType('application', 'pdf');
            req.response.add(utf8.encode('%PDF-1.7\n1 0 obj<<>>endobj\n'));
          } else {
            req.response.headers.contentType = ContentType(
              'application',
              'vnd.openxmlformats-officedocument.spreadsheetml.sheet',
            );
            req.response.add(<int>[0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00]);
          }
          await req.response.close();
          return;
        }

        req.response.headers.contentType = ContentType.json;
        if (p == '/api/v1/metadata/views/analytics.month_close_findings') {
          if (mode == 'copilot_missing') {
            req.response.statusCode = 422;
            req.response.write(
              jsonEncode(<String, Object?>{
                'code': 'aifina.copilot.missing_tax_facts',
                'detail': 'tax facts missing',
              }),
            );
          } else if (mode == 'foreign_org') {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'postingPeriod': _period,
                  'passed': false,
                  'checksEvaluated': 36,
                  'rows': <Object?>[
                    _v2Finding(
                      orgId: _orgB,
                      sourceCode: 'MC-01',
                      displayCode: 'MC-02',
                      objectKind: 'account',
                      objectId: 'C',
                      message: 'foreign row',
                    ),
                  ],
                },
              }),
            );
          } else if (mode == 'bad_translation') {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'postingPeriod': _period,
                  'passed': false,
                  'checksEvaluated': 36,
                  'rows': <Object?>[
                    _v2Finding(
                      orgId: _orgA,
                      sourceCode: 'MC-01',
                      displayCode: 'MC-99',
                      objectKind: 'account',
                      objectId: 'C',
                      message: 'tampered translation pair',
                    ),
                  ],
                  'unmappedLedgerBlockers': <Object?>[
                    _v2Finding(
                      orgId: _orgA,
                      sourceCode: 'MC-21',
                      objectKind: 'period',
                      objectId: _period,
                      message: 'unmapped blocker',
                    ),
                  ],
                },
              }),
            );
          } else if (mode == 'forbidden') {
            req.response.statusCode = 403;
            req.response.write(
              jsonEncode(<String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'detail': 'denied',
              }),
            );
          } else {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'postingPeriod': _period,
                  'scheduleSha256': 's1',
                  'packSha256': 'p1',
                  'checksEvaluated': 36,
                  'passed': false,
                  'rows': <Object?>[
                    _v2Finding(
                      orgId: _orgA,
                      sourceCode: 'MC-01',
                      displayCode: 'MC-02',
                      objectKind: 'account',
                      objectId: 'C',
                      message: 'ok',
                    ),
                  ],
                },
              }),
            );
          }
        } else if (p == '/api/v1/ledger/periods/$_period/preflight') {
          req.response.write(
            jsonEncode(<String, Object?>{
              'data': <String, Object?>{
                'checksEvaluated': 36,
                'passed': false,
                'findings': <Object?>[
                  <String, Object?>{
                    'rule_code': 'MC-01',
                    'severity': 'BLOCKING',
                    'object_ref': 'C',
                    'message': 'book blocker preserved',
                  },
                ],
              },
            }),
          );
        } else if (p == '/api/v1/reports/query') {
          final bodyText = await utf8.decoder.bind(req).join();
          final parsed = bodyText.isEmpty
              ? <String, Object?>{}
              : jsonDecode(bodyText) as Map<String, Object?>;
          reportQueries.add(parsed);
          if (reportMode == 'account_ulid') {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'pinnedWatermark': '200',
                  'rows': <Object?>[
                    <String, Object?>{
                      'accountId': 'acc_01J00000000000000000000081',
                      'period': <String, String>{'start': '2026-12-01', 'end': '2026-12-31'},
                      'offBalance': false,
                      'openingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'openingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverDr': <String, String>{'minor': '34050', 'currency': 'RUB'},
                      'turnoverCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'closingDr': <String, String>{'minor': '34050', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'warning': null,
                    },
                  ],
                },
              }),
            );
          } else if (reportMode == 'period_osv') {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'pinnedWatermark': '201',
                  'rows': <Object?>[
                    <String, Object?>{
                      'accountId': 'acc_01J00000000000000000000010',
                      'period': <String, String>{'start': '2026-12-01', 'end': '2026-12-31'},
                      'offBalance': false,
                      'openingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'openingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'closingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'warning': null,
                    },
                    <String, Object?>{
                      'accountId': 'acc_01J00000000000000000000051',
                      'period': <String, String>{'start': '2026-12-01', 'end': '2026-12-31'},
                      'offBalance': false,
                      'openingDr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'openingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'turnoverDr': <String, String>{'minor': '1000', 'currency': 'RUB'},
                      'turnoverCr': <String, String>{'minor': '2250', 'currency': 'RUB'},
                      'closingDr': <String, String>{'minor': '1000', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '2250', 'currency': 'RUB'},
                      'warning': null,
                    },
                  ],
                },
              }),
            );
          } else if (reportMode == 'wrong_period') {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'pinnedWatermark': '202',
                  'rows': <Object?>[
                    <String, Object?>{
                      'accountId': 'acc_01J00000000000000000000051',
                      'period': <String, String>{'start': '2025-01-01', 'end': '2025-01-31'},
                      'offBalance': false,
                      'closingDr': <String, String>{'minor': '999', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'warning': null,
                    },
                  ],
                },
              }),
            );
          } else {
            req.response.write(
              jsonEncode(<String, Object?>{
                'data': <String, Object?>{
                  'pinnedWatermark': '203',
                  'rows': <Object?>[
                    <String, Object?>{
                      'accountId': 'OTHER',
                      'period': <String, String>{'start': '2026-12-01', 'end': '2026-12-31'},
                      'offBalance': false,
                      'closingDr': <String, String>{'minor': '100', 'currency': 'RUB'},
                      'closingCr': <String, String>{'minor': '0', 'currency': 'RUB'},
                      'warning': null,
                    },
                  ],
                },
              }),
            );
          }
        } else if (p == '/api/v1/actions/intent_z153_001/result') {
          // Flat B38 financial-action-result.v1 envelope matching action_results.rs.
          final (resultStr, effectsCount, receiptId, replayed) = switch (actionResultMode) {
            'accepted' => ('accepted', 1, 'rcp_01J00000000000000000000099', true),
            'accepted_no_effect' => ('accepted', 0, null, false),
            'unknown_outcome' => ('unknown_outcome', 0, null, false),
            'queued' => ('queued', 0, null, false),
            _ => ('rejected_no_effect', 0, null, false),
          };
          req.response.write(
            jsonEncode(<String, Object?>{
              'contractVersion': 'financial-action-result.v1',
              'envelopeKind': 'action_result',
              'orgId': actionResultMode == 'foreign_org' ? _orgB : _orgA,
              'placement': 'local_sqlite3mc',
              'role': 'chief_accountant',
              'actorKind': 'human',
              'policyEpoch': 7,
              'action': 'read_by_key',
              'attemptKey': 'intent_z153_001',
              'receiptId': receiptId,
              'result': resultStr,
              'effects': effectsCount,
              'idempotencyReplayed': replayed,
              'cancelAllowed': false,
              'retryAllowed': false,
              'notes': 'recordedClient=1.0.0;commandKey=ledger.month_close.run',
            }),
          );
        } else {
          req.response.statusCode = 404;
          req.response.write(jsonEncode(<String, Object?>{'code': 'not_found'}));
        }
        await req.response.close();
      });

      final http = HttpWsTransport(
        baseUri: Uri.parse('http://127.0.0.1:${server.port}'),
      );
      final src = HttpMonthCloseReadinessDataSource(HttpPersonaTransport(http));

      // Empty period must fail explicitly (no silent 2026-12 default).
      await expectLater(
        src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: ''),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 422)),
      );

      // Valid v2 scoped response.
      final ok = await src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: _period);
      expect(ok.rows.single.originConfirmed, isTrue);
      expect(ok.rows.single.canDrillDown, isTrue);

      // Tampered translation pair downgraded to unknownRevision/readOnly; MC-21 kept.
      mode = 'bad_translation';
      final tampered = await src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: _period);
      expect(tampered.rows.single.unknownRevision, isTrue);
      expect(tampered.rows.single.canDrillDown, isFalse);
      expect(tampered.unmappedLedgerBlockers.single.findingRef?.origin.sourceCode, 'MC-21');
      expect(tampered.closeAllowed, isFalse);

      // Missing copilot tax facts preserves ledger preflight blocker separately.
      mode = 'copilot_missing';
      final fallback = await src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: _period);
      expect(fallback.sourceErrors.single.code, 'aifina.copilot.missing_tax_facts');
      expect(fallback.rows.single.ruleCode, 'MC-01');
      expect(fallback.closeAllowed, isFalse);

      // Foreign org rejected with 403.
      mode = 'foreign_org';
      await expectLater(
        src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: _period),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      // 403 denied propagates.
      mode = 'forbidden';
      await expectLater(
        src.loadReadiness(orgId: _orgA, bookCode: 'RSBU', postingPeriod: _period),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );

      // Missing target in drilldown returns null (no auto-substitution of OTHER).
      final missing = await src.loadDrilldown(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        finding: ok.rows.single,
      );
      expect(missing, isNull);
      expect(reportQueries.last['viewKey'], 'reports.osv');

      // Account ULID target queries reports.account_osv and extracts closingDr - closingCr (34050).
      const accUlid = 'acc_01J00000000000000000000081';
      final ulidFinding = McFindingItem.fromBackendJson(
        _v2Finding(
          orgId: _orgA,
          sourceCode: 'MC-01',
          displayCode: 'MC-02',
          objectKind: 'account',
          objectId: accUlid,
          message: 'account balance check',
        ),
        expectedOrgId: _orgA,
        expectedBookCode: 'RSBU',
        expectedPeriod: _period,
      );
      reportMode = 'account_ulid';
      final accDetail = await src.loadDrilldown(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        finding: ulidFinding,
      );
      expect(accDetail, isNotNull);
      expect(reportQueries.last['viewKey'], 'reports.account_osv');
      expect((reportQueries.last['filters'] as Map)['accountId'], accUlid);
      expect(accDetail!.amountMinor, '34050');
      expect(accDetail.currency, 'RUB');

      // Period reconciliation (MC-12) queries reports.osv (never invalid reports.reconciliation)
      // and computes net closing balance closingDr - closingCr using BigInt (1000 - 2250 = -1250).
      final mc12Finding = McFindingItem.fromBackendJson(
        _v2Finding(
          orgId: _orgA,
          sourceCode: 'MC-12',
          displayCode: 'MC-01',
          objectKind: 'period',
          objectId: _period,
          message: 'period imbalance',
          route: 'ledger.period.reconciliation',
        ),
        expectedOrgId: _orgA,
        expectedBookCode: 'RSBU',
        expectedPeriod: _period,
      );
      reportMode = 'period_osv';
      final periodDetail = await src.loadDrilldown(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        finding: mc12Finding,
      );
      expect(periodDetail, isNotNull);
      expect(reportQueries.last['viewKey'], 'reports.osv');
      final mc12Filters = reportQueries.last['filters'] as Map<String, Object?>;
      expect(mc12Filters.keys.toSet(), {'bookCode', 'currency', 'period'});
      expect(periodDetail!.amountMinor, '-1250');
      expect(periodDetail.accountCode, 'acc_01J00000000000000000000051');

      // Period reconciliation returns null if server only returns rows from a different period.
      reportMode = 'wrong_period';
      final wrongPeriod = await src.loadDrilldown(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        finding: mc12Finding,
      );
      expect(wrongPeriod, isNull);

      // PDF and XLSX magic-byte verification + 403 revocation produces no partial file.
      final pdfOk = await src.exportReport(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        format: 'pdf',
      );
      expect(pdfOk.complete, isTrue);
      final xlsxOk = await src.exportReport(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        format: 'xlsx',
      );
      expect(xlsxOk.complete, isTrue);
      exportStatus = 403;
      final xlsxRevoked = await src.exportReport(
        orgId: _orgA,
        bookCode: 'RSBU',
        postingPeriod: _period,
        format: 'xlsx',
      );
      expect(xlsxRevoked.complete, isFalse);
      expect(xlsxRevoked.errorCode, 'aifina.auth.permission_denied');

      // Reconcile pending run reads flat B38 financial-action-result.v1 without posting a close command.
      actionResultMode = 'rejected_no_effect';
      final rejected = await src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001');
      expect(rejected.status, 'rejected_no_effect');
      expect(rejected.errorCode, 'aifina.ledger.rejected_no_effect');
      expect(rejected.note, contains('commandKey=ledger.month_close.run'));
      expect(rejected.note, contains('effects=0'));
      expect(rejected.recheckRequired, isTrue);
      expect(rejected.sendCount, 1);

      actionResultMode = 'accepted';
      final accepted = await src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001');
      expect(accepted.status, 'accepted');
      expect(accepted.errorCode, isEmpty);
      expect(accepted.note, contains('effects=1'));
      expect(accepted.recheckRequired, isFalse);

      actionResultMode = 'accepted_no_effect';
      final acceptedZero = await src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001');
      expect(acceptedZero.recheckRequired, isTrue);

      actionResultMode = 'unknown_outcome';
      final unknown = await src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001');
      expect(unknown.status, 'unknown_outcome');
      expect(unknown.errorCode, 'aifina.ledger.unknown_outcome');
      expect(unknown.recheckRequired, isTrue);

      actionResultMode = 'queued';
      final queued = await src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001');
      expect(queued.status, 'queued');
      expect(queued.recheckRequired, isTrue);

      actionResultMode = 'foreign_org';
      await expectLater(
        src.reconcilePendingRun(orgId: _orgA, intentKey: 'intent_z153_001'),
        throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
      );
      expect(runPostCount, 0);
    },
  );
}
