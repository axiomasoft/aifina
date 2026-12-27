/// Live loopback HTTP contract test verifying the REAL `AfDualPersonaShell` path
/// for B35a (`HttpBankHistoryDataSource`), B35b (`HttpBankDraftActionDataSource`),
/// and B35e (`HttpBankSettlementDataSource`) with zero fake data-source injection.
library;

import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const String _kOrg = 'org_01JLIVEB350000000000000001';
const String _kAcc = 'acc_01JLIVEB350000000000000001';
const String _kTxR = 'pay_01JLIVEB35TXR000000000001';
const String _kTxU = 'pay_01JLIVEB35TXU000000000002';
const String _kReq1 = 'pay_01JLIVEB35REQ000000000001';
const String _kDraft = 'doc_01JLIVEB35DRF000000000001';

void main() {
  testWidgets(
    'Real HttpPersonaTransport -> AfDualPersonaShell opens History, creates B30 draftLink, settles B31, recovers via B38, and persists snapshot',
    (WidgetTester t) async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);
      t.view.physicalSize = const Size(1400, 1200);
      t.view.devicePixelRatio = 1;
      addTearDown(() {
        t.view.resetPhysicalSize();
        t.view.resetDevicePixelRatio();
      });
      await t.runAsync(() async {
        Map<String, Object?>? draftLink;
        final articleRevisions = <Map<String, Object?>>[];
        var articleVersion = 0;
        var paidMinor = '0';
        var draftCreates = 0;
        var articleSaves = 0;
        var settleCalls = 0;
        String? lastSettleKey;
        var dropNextSettle = true;
        var actionResultMode = 'accepted';
        final requests = <String>[];

        final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
        addTearDown(() => server.close(force: true));

        server.listen((HttpRequest req) async {
          final path = req.uri.path;
          requests.add('${req.method} $path');
          final bodyText = await utf8.decoder.bind(req).join();
          final body = bodyText.isEmpty
              ? const <String, Object?>{}
              : jsonDecode(bodyText) as Map<String, Object?>;
          req.response.headers.contentType = ContentType.json;

          void sendJson(int status, Map<String, Object?> payload) {
            req.response.statusCode = status;
            req.response.write(jsonEncode(payload));
          }

          if (path == '/api/v1/ui/shell') {
            sendJson(200, {
              'orgId': _kOrg,
              'orgTitle': 'Org Synthetic',
              'period': '2026-12-21',
              'active': {
                'role': 'primary_accountant',
                'screenKey': 'studio.bank_statements',
                'title': 'Бухгалтер',
                'navSections': ['statements', 'cash', 'primary_docs', 'treasury'],
              },
              'destinations': [
                {
                  'role': 'primary_accountant',
                  'screenKey': 'studio.bank_statements',
                  'title': 'Бухгалтер',
                  'navSections': ['statements', 'cash', 'primary_docs', 'treasury'],
                },
                {
                  'role': 'bank_treasury_operator',
                  'screenKey': 'studio.bank_statements',
                  'title': 'Оператор банка',
                  'navSections': ['statements', 'cash', 'primary_docs', 'treasury'],
                },
              ],
            });
          } else if (path == '/api/v1/ui/screens/studio.bank_statements') {
            sendJson(200, {
              'orgId': _kOrg,
              'orgTitle': 'Org Synthetic',
              'role': 'primary_accountant',
              'permissionsVersion': 'p1',
              'screen': {
                'document': {
                  'formKey': 'bank_statements',
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': {
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': 'bank.statements',
                    'title': 'Выписки',
                    'root': {
                      'component': 'AfPage',
                      'id': 'page_root',
                      'children': <Object?>[],
                    },
                  },
                },
              },
            });
          } else if (path == '/api/v1/personas/activate') {
            sendJson(200, {'data': {'activePersona': body['targetPersona'] ?? 'primary_accountant'}});
          } else if (path == '/api/v1/bank/connections') {
            sendJson(200, {'data': []});
          } else if (path == '/api/v1/bank/transactions' && req.method == 'GET') {
            sendJson(200, {
              'data': [
                {
                  'id': _kTxR,
                  'accountId': _kAcc,
                  'expired': false,
                  'journalEntryId': null,
                  'draftLink': draftLink,
                  'articleVersion': articleVersion,
                  'articleRevisions': articleRevisions,
                  'entry': {
                    'externalEntryId': 'ext-r-1',
                    'providerTxIdMutable': false,
                    'status': 'POSTED_SETTLED',
                    'bookingDate': '2026-12-21',
                    'amount': {'minor': '7000000', 'currency': 'RUB'},
                    'isCredit': false,
                    'counterpartyInn': '7701000001',
                    'purpose': 'Аренда офиса R',
                  },
                },
                {
                  'id': _kTxU,
                  'accountId': _kAcc,
                  'expired': false,
                  'journalEntryId': null,
                  'draftLink': null,
                  'articleVersion': 0,
                  'articleRevisions': const <Object?>[],
                  'entry': {
                    'externalEntryId': 'ext-u-1',
                    'providerTxIdMutable': false,
                    'status': 'POSTED_SETTLED',
                    'bookingDate': '2026-12-21',
                    'amount': {'minor': '500000', 'currency': 'RUB'},
                    'isCredit': false,
                    'counterpartyInn': '7701000001',
                    'purpose': 'Услуга U',
                  },
                },
              ],
            });
          } else if (path == '/api/v1/bank/statements/movements' && req.method == 'GET') {
            sendJson(200, {
              'data': {
                'accountId': _kAcc,
                'period': {'start': '2026-12-21', 'end': '2026-12-21'},
                'snapshotVersion': 2,
                'lastConfirmedVersion': 2,
                'totalMatching': 2,
                'hasMore': false,
                'sourcesDisabled': false,
                'items': [
                  {
                    'id': _kTxR,
                    'accountId': _kAcc,
                    'bookingDate': '2026-12-21',
                    'isCredit': false,
                    'amountMinor': '7000000',
                    'currency': 'RUB',
                    'basisAccessDenied': false,
                    'focusMatched': false,
                    'sourcesDisabled': false,
                    'sources': [
                      {
                        'sourceKind': 'FILE',
                        'sourceRefId': 'imp_live_1',
                        'sourceSha256': 'a' * 64,
                        'lineIndex': 0,
                        'externalEntryId': 'ext-r-1',
                        'bookingDate': '2026-12-21',
                        'isCredit': false,
                        'amountMinor': '7000000',
                        'currency': 'RUB',
                        'replay': false,
                      },
                    ],
                  },
                ],
              },
            });
          } else if (path == '/api/v1/bank/transactions/$_kTxR/article' && req.method == 'POST') {
            expect(body.containsKey('txId'), isFalse);
            final expected = (body['expectedVersion'] as num?)?.toInt() ?? -1;
            if (expected != articleVersion) {
              sendJson(409, {
                'type': 'urn:aifina:problem:article-conflict',
                'code': 'aifina.bank.article_version_conflict',
                'status': 409,
                'title': 'Conflict',
                'detail': 'expected $expected, current $articleVersion',
              });
            } else {
              articleSaves++;
              articleVersion++;
              articleRevisions.add({
                'version': articleVersion,
                'articleCode': body['articleCode'],
                'articleLabel': body['articleLabel'],
                'authorId': 'usr_01JLIVEB350000000000000001',
                'roleId': 'primary_accountant',
                'recordedAt': '2026-12-21',
                'recordedAtMs': 1766275200000,
                'reason': body['reason'],
                'confirmedByCore': true,
              });
              sendJson(200, {
                'data': {
                  'recordKind': 'STATEMENT_ARTICLE_REVISIONS',
                  'orgId': _kOrg,
                  'txId': _kTxR,
                  'currentVersion': articleVersion,
                  'revisions': articleRevisions,
                },
              });
            }
          } else if (path == '/api/v1/bank/transactions/$_kTxR/categorize' && req.method == 'POST') {
            // Backend `bind_path` forbids duplicate txId in body.
            expect(body.containsKey('txId'), isFalse);
            draftCreates++;
            final code = (body['proposedAccountCode'] ?? '60.01').toString();
            draftLink = {
              'draftId': _kDraft,
              'statementTxId': _kTxR,
              'status': 'DRAFT',
              'revision': draftCreates,
              'journalEntryId': null,
              'accountCode': code,
            };
            sendJson(200, {
              'data': {
                'aggregateId': _kDraft,
                'status': 'DRAFT',
                'revision': draftCreates,
                'replayed': draftCreates > 1,
                'draft': {'accountCode': code, 'statementTxId': _kTxR},
              },
            });
          } else if (path == '/api/v1/treasury/calendar' && req.method == 'GET') {
            final outstandingMinor = (BigInt.from(18000000) - BigInt.parse(paidMinor)).toString();
            sendJson(200, {
              'data': [
                {
                  'day': '2026-12-21',
                  'orgId': _kOrg,
                  'accountId': _kAcc,
                  'outflow': {'minor': outstandingMinor, 'currency': 'RUB'},
                  'requests': [
                    {
                      'id': _kReq1,
                      'amount': {'minor': outstandingMinor, 'currency': 'RUB'},
                      'totalAmount': {'minor': '18000000', 'currency': 'RUB'},
                      'paid': {'minor': paidMinor, 'currency': 'RUB'},
                      'usedAmount': {'minor': paidMinor, 'currency': 'RUB'},
                      'reserveRemaining': {'minor': outstandingMinor, 'currency': 'RUB'},
                      'state': paidMinor == '0' ? 'APPROVED_IN_CALENDAR' : 'PARTIALLY_PAID',
                      'title': 'Аренда офиса',
                      'basisKind': 'PAYMENT_ORDER',
                      'payeeInn': '7701000001',
                      'payeeAccount': '40702810400000000099',
                      'orderState': 'EXPORTED_FOR_HUMAN_SIGN_IN_BANK',
                      'allocatedTxIds': paidMinor == '0' ? const <String>[] : const <String>[_kTxR],
                      'version': paidMinor == '0' ? 1 : 2,
                    },
                  ],
                },
              ],
            });
          } else if (path == '/api/v1/metadata/commands/treasury.payment_request.settle' &&
              req.method == 'POST') {
            settleCalls++;
            lastSettleKey = req.headers.value('idempotency-key');
            paidMinor = '7000000';
            if (dropNextSettle) {
              dropNextSettle = false;
              sendJson(503, {
                'type': 'urn:aifina:problem:transient',
                'code': 'aifina.infra.timeout',
                'status': 503,
                'title': 'Upstream timeout',
                'detail': 'Response dropped after commit',
                'retryable': true,
              });
            } else {
              sendJson(200, {
                'data': {'aggregateId': _kReq1},
                'meta': {'idempotencyReplayed': true},
              });
            }
          } else if (path.startsWith('/api/v1/actions/') && path.endsWith('/result')) {
            // Exact top-level B38 `financial-action-result.v1` contract (no `data` wrapper).
            if (actionResultMode == 'accepted') {
              sendJson(200, {
                'contractVersion': 'financial-action-result.v1',
                'envelopeKind': 'action_result',
                'orgId': _kOrg,
                'placement': 'local_sqlite3mc',
                'role': 'primary_accountant',
                'actorKind': 'human',
                'policyEpoch': 1,
                'subjectId': 'usr_01JLIVEB350000000000000001',
                'action': 'read_by_key',
                'objectId': _kReq1,
                'attemptKey': lastSettleKey ?? '',
                'priorAttemptKey': lastSettleKey ?? '',
                'intentDigest': '0' * 64,
                'receiptId': 'rcp_01JLIVEB350000000000000001',
                'result': 'accepted',
                'effects': 1,
                'idempotencyReplayed': true,
              });
            } else {
              sendJson(200, {
                'contractVersion': 'financial-action-result.v1',
                'envelopeKind': 'action_result',
                'orgId': _kOrg,
                'objectId': _kReq1,
                'attemptKey': lastSettleKey ?? '',
                'receiptId': null,
                'result': actionResultMode,
                'effects': 0,
                'idempotencyReplayed': false,
              });
            }
          } else {
            sendJson(404, {
              'type': 'urn:aifina:problem:not-found',
              'code': 'aifina.http.not_found',
              'status': 404,
              'title': 'Not found',
              'detail': path,
            });
          }
          await req.response.close();
        });

        final tmpDir = Directory.systemTemp.createTempSync('aifina_b35_snap_');
        addTearDown(() => tmpDir.deleteSync(recursive: true));
        final snapshotStore = FilePrimaryDocHandoffStore(
          File('${tmpDir.path}/bank_history_snapshot.json'),
        );

        final transport = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
        final persona = HttpPersonaTransport(transport);

        // ZERO fake sources passed: AfDualPersonaShell derives live HTTP adapters from `persona`.
        await t.pumpWidget(
          AfAppRoot(
            home: AfDualPersonaShell(
              api: persona,
              orgId: _kOrg,
              initialSection: 'statements',
              bankShowHistoryInitially: true,
              bankHistorySnapshotStore: snapshotStore,
              account: const SizedBox.shrink(),
            ),
          ),
        );
        final sw = Stopwatch()..start();
        for (var i = 0; i < 12; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        sw.stop();

        expect(find.byKey(const ValueKey('bank_history_row_$_kTxR')), findsOneWidget);
        expect(find.byKey(const ValueKey('bank_history_row_$_kTxU')), findsOneWidget);

        // Select row R -> snapshot persisted to real file.
        await t.tap(find.byKey(const ValueKey('bank_history_open_row_$_kTxR')));
        await t.pump();
        expect(snapshotStore.read(), contains(_kTxR));

        // B35a-BLK-05: Save article revision via real POST /article (ZERO draft created).
        final codeField = find.byKey(const ValueKey('bank_history_article_code_field'));
        await t.ensureVisible(codeField);
        await t.enterText(codeField, '60.01');
        final labelField = find.byKey(const ValueKey('bank_history_article_label_field'));
        await t.ensureVisible(labelField);
        await t.enterText(labelField, 'Аренда офиса');
        final reasonField = find.byKey(const ValueKey('bank_history_article_reason_field'));
        await t.ensureVisible(reasonField);
        await t.enterText(reasonField, 'Уточнение статьи');
        final saveArticleBtn = find.byKey(const ValueKey('bank_history_article_save_btn'));
        await t.ensureVisible(saveArticleBtn);
        await t.tap(saveArticleBtn);
        for (var i = 0; i < 8; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        expect(articleSaves, 1);
        expect(draftCreates, 0);
        expect(find.byKey(const ValueKey('bank_draft_link_$_kTxR')), findsNothing);
        expect(find.textContaining('60.01'), findsWidgets);

        // Create B30 draft via real HTTP POST /api/v1/bank/transactions/{id}/categorize.
        final createBtn = find.byKey(const ValueKey('bank_draft_create_btn_$_kTxR'));
        await t.ensureVisible(createBtn);
        await t.tap(createBtn);
        for (var i = 0; i < 8; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        expect(draftCreates, 1);
        expect(find.byKey(const ValueKey('bank_draft_link_$_kTxR')), findsOneWidget);

        // Settle B31 via real HTTP POST metadata command -> 503 drop -> recover via B38 GET /actions/{key}/result.
        final settleSw = Stopwatch()..start();
        final matchBtn = find.byKey(const ValueKey('bank_settlement_match_btn_$_kTxR'));
        await t.ensureVisible(matchBtn);
        await t.tap(matchBtn);
        for (var i = 0; i < 8; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        expect(settleCalls, 1);
        expect(find.byKey(const ValueKey('bank_settlement_pending_notice')), findsOneWidget);
        final recoverBtn = find.byKey(const ValueKey('bank_settlement_recover_btn'));
        // B35e-BLK-04: unknown_outcome / queued must NOT recover as confirmed allocation.
        actionResultMode = 'unknown_outcome';
        await t.ensureVisible(recoverBtn);
        await t.tap(recoverBtn);
        for (var i = 0; i < 6; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        expect(find.byKey(const ValueKey('bank_settlement_pending_notice')), findsOneWidget);
        actionResultMode = 'queued';
        await t.ensureVisible(recoverBtn);
        await t.tap(recoverBtn);
        for (var i = 0; i < 6; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        expect(find.byKey(const ValueKey('bank_settlement_pending_notice')), findsOneWidget);
        // Now backend commits and returns real accepted financial-action-result.v1.
        actionResultMode = 'accepted';
        await t.ensureVisible(recoverBtn);
        await t.tap(recoverBtn);
        for (var i = 0; i < 8; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        settleSw.stop();
        expect(settleCalls, 1);
        expect(find.textContaining('Остаток заявки/резерва: 11000000'), findsOneWidget);
        expect(requests.any((r) => r == 'GET /api/v1/bank/transactions'), isTrue);
        expect(requests.any((r) => r == 'POST /api/v1/bank/transactions/$_kTxR/article'), isTrue);
        expect(requests.any((r) => r == 'POST /api/v1/bank/transactions/$_kTxR/categorize'), isTrue);
        expect(requests.any((r) => r == 'GET /api/v1/treasury/calendar'), isTrue);
        expect(
          requests.any((r) => r == 'POST /api/v1/metadata/commands/treasury.payment_request.settle'),
          isTrue,
        );
        expect(requests.any((r) => r.startsWith('GET /api/v1/actions/') && r.endsWith('/result')), isTrue);

        // Simulate real restart with a fresh AfDualPersonaShell reading the persisted file snapshot.
        final restartSw = Stopwatch()..start();
        await t.pumpWidget(
          AfAppRoot(
            home: AfDualPersonaShell(
              key: const ValueKey('restarted_shell'),
              api: persona,
              orgId: _kOrg,
              initialSection: 'statements',
              bankShowHistoryInitially: true,
              bankHistorySnapshotStore: snapshotStore,
              account: const SizedBox.shrink(),
            ),
          ),
        );
        for (var i = 0; i < 10; i++) {
          await Future<void>.delayed(const Duration(milliseconds: 25));
          await t.pump();
        }
        restartSw.stop();
        expect(find.byKey(const ValueKey('bank_history_inspector_$_kTxR')), findsOneWidget);
        // ignore: avoid_print
        print('B35A_LIVE_LOAD_SECS=${(sw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
        // ignore: avoid_print
        print('B35A_RESTART_RECOVERY_SECS=${(restartSw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
        // ignore: avoid_print
        print('B35E_LIVE_RECOVERY_SECS=${(settleSw.elapsedMicroseconds / 1e6).toStringAsFixed(6)}');
      });
    },
  );
}
