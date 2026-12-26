import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/bank/bank_statement_import_controller.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrg = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
const _kConn = 'pay_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const _kAcc = 'pay_01J9Z8K4M2N6P8Q0R2S4T6V8W2';
const _kDay = '2026-12-21';
const _kAcc20 = '40702810400000000001';
const _kAccX = '40702810400000009999';
const _kSha = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';

PersonaJson _rawEntry(String ext, String sbp, String purpose, int seq) => <String, Object?>{
      'externalEntryId': ext,
      'bookingDate': _kDay,
      'amount': <String, Object?>{'minor': '7000000', 'currency': 'RUB'},
      'isCredit': false,
      'counterpartyName': 'Synthetic Lessor',
      'counterpartyInn': '7707083893',
      'purpose': purpose,
      'status': 'POSTED_SETTLED',
      'sbpTrxId': sbp,
      'settledRail': 'SBP',
      'occurrenceSeq': seq,
    };

void main() {
  test('Live v2 wire contract: WireMoney totals, rawBatches hydration, accept connectionId+entries, pendingReviewCount', () async {
    final calls = <(String, String, PersonaJson?, String?)>[];
    final adapter = HttpBankStatementImportDataSource(
      accountsLoader: (_) async => const <BankAccountOption>[
        BankAccountOption(
          accountId: _kAcc,
          account20: _kAcc20,
          connectionId: _kConn,
          label: 'Счёт S',
          currency: 'RUB',
        ),
      ],
      sendV2: (method, path, {body, idempotencyKey}) async {
        calls.add((method, path, body, idempotencyKey));
        if (path == '/api/v2/bank/statements/attempts/stage-file') {
          return <String, Object?>{
            'data': <String, Object?>{
              'contractVersion': '2',
              'attemptId': 'pay_att_1',
              'intentKey': idempotencyKey,
              'previewVersion': 1,
              'state': 'REVIEWED',
              'sourceKind': 'FILE',
              'period': <String, Object?>{'start': _kDay, 'end': _kDay},
              'connectionId': _kConn,
              'sourceSha256': _kSha,
              'accounts': <PersonaJson>[
                <String, Object?>{
                  'accountId': _kAcc,
                  'account20': _kAcc20,
                  'unknownAccount': false,
                  'coverage': 'PARTIAL',
                  'totalsByCurrency': <String, Object?>{
                    'RUB': <String, Object?>{
                      'newInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                      'newOutflow': <String, Object?>{'minor': '14000000', 'currency': 'RUB'},
                      'duplicateInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                      'duplicateOutflow': <String, Object?>{'minor': '7000000', 'currency': 'RUB'},
                    },
                  },
                  'items': <PersonaJson>[
                    <String, Object?>{'lineIndex': 0, 'disposition': 'NEW', 'selected': true},
                    <String, Object?>{'lineIndex': 1, 'disposition': 'NEW', 'selected': true},
                    <String, Object?>{
                      'lineIndex': 2,
                      'disposition': 'PENDING_REVIEW',
                      'selected': false,
                      'reasonCode': 'missing_article',
                    },
                    <String, Object?>{
                      'lineIndex': 3,
                      'disposition': 'REJECTED',
                      'selected': false,
                      'reasonCode': 'invalid_booking_date',
                    },
                  ],
                },
                <String, Object?>{
                  'account20': _kAccX,
                  'unknownAccount': true,
                  'coverage': 'MISSING_EVIDENCE',
                  'totalsByCurrency': const <String, Object?>{},
                  'items': const <PersonaJson>[],
                },
              ],
            },
          };
        }
        if (path.contains('/by-intent/ik_file_live')) {
          return <String, Object?>{
            'data': <String, Object?>{
              'connectionId': _kConn,
              'mode': 'FILE_STAGE',
              'status': 'REVIEWED',
              'sourceSha256': _kSha,
              'rawBatches': <PersonaJson>[
                <String, Object?>{
                  'account20': _kAcc20,
                  'period': <String, Object?>{'start': _kDay, 'end': _kDay},
                  'entries': <PersonaJson>[
                    _rawEntry('ext-r', 'sbp-r', 'Rent R', 0),
                    _rawEntry('ext-u', 'sbp-u', 'Service U', 1),
                    _rawEntry('ext-p', 'sbp-p', '', 2),
                  ],
                },
              ],
              'lineErrors': <PersonaJson>[
                <String, Object?>{
                  'code': 'invalid_booking_date',
                  'message': 'bad date',
                  'account20': _kAcc20,
                  'lineNumber': 14,
                },
              ],
              'attempt': <String, Object?>{
                'contractVersion': '2',
                'attemptId': 'pay_att_1',
                'intentKey': 'ik_file_live',
                'previewVersion': 1,
                'state': 'REVIEWED',
                'sourceKind': 'FILE',
                'period': <String, Object?>{'start': _kDay, 'end': _kDay},
                'connectionId': _kConn,
                'sourceSha256': _kSha,
                'accounts': <PersonaJson>[
                  <String, Object?>{
                    'accountId': _kAcc,
                    'account20': _kAcc20,
                    'unknownAccount': false,
                    'coverage': 'PARTIAL',
                    'totalsByCurrency': <String, Object?>{
                      'RUB': <String, Object?>{
                        'newInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                        'newOutflow': <String, Object?>{'minor': '14000000', 'currency': 'RUB'},
                        'duplicateInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                        'duplicateOutflow': <String, Object?>{'minor': '7000000', 'currency': 'RUB'},
                      },
                    },
                    'items': <PersonaJson>[
                      <String, Object?>{'lineIndex': 0, 'disposition': 'NEW', 'selected': true},
                      <String, Object?>{'lineIndex': 1, 'disposition': 'NEW', 'selected': true},
                      <String, Object?>{
                        'lineIndex': 2,
                        'disposition': 'PENDING_REVIEW',
                        'selected': false,
                        'reasonCode': 'missing_article',
                      },
                      <String, Object?>{
                        'lineIndex': 3,
                        'disposition': 'REJECTED',
                        'selected': false,
                        'reasonCode': 'invalid_booking_date',
                      },
                    ],
                  },
                  <String, Object?>{
                    'account20': _kAccX,
                    'unknownAccount': true,
                    'coverage': 'MISSING_EVIDENCE',
                    'totalsByCurrency': const <String, Object?>{},
                    'items': const <PersonaJson>[],
                  },
                ],
              },
            },
          };
        }
        if (path.endsWith('/accept')) {
          expect(body?['connectionId'], _kConn);
          expect(body?.containsKey('intentKey'), isFalse);
          expect(body?['sourceSha256'], _kSha);
          expect((body?['entries'] as List<Object?>).length, 3);
          expect(body?['selectedIndices'], <int>[0, 1]);
          return <String, Object?>{
            'data': <String, Object?>{
              'recordKind': 'STATEMENT_ACCEPT_RECEIPT',
              'contractVersion': '2',
              'receiptId': 'pay_rcp_1',
              'intentKey': 'ik_file_live',
              'accountId': _kAcc,
              'previewVersion': 1,
              'lastConfirmedVersion': 2,
              'addedIds': <String>['pay_tx_r', 'pay_tx_u'],
              'duplicateIds': <String>['pay_tx_dup'],
              'replayed': false,
              'report': <String, Object?>{
                'addedCount': 2,
                'duplicateCount': 1,
                'pendingReviewCount': 2,
                'rejectedCount': 1,
              },
              'totalsByCurrency': <String, Object?>{
                'RUB': <String, Object?>{
                  'currency': 'RUB',
                  'newInflowMinor': '0',
                  'newOutflowMinor': '14000000',
                  'duplicateInflowMinor': '0',
                  'duplicateOutflowMinor': '7000000',
                  'totalSourceCount': 6,
                },
              },
            },
          };
        }
        if (path.contains('/receipt')) {
          return <String, Object?>{'data': null};
        }
        if (path.contains('/by-intent/ik_poll_live')) {
          return <String, Object?>{
            'data': <String, Object?>{
              'connectionId': _kConn,
              'status': 'DONE',
              'mode': 'REVIEW_ONLY',
              'stageStatus': 'PARSED_AWAITING_REVIEW',
              'batchSha256': _kSha,
              'rawBatch': <String, Object?>{
                'account20': _kAcc20,
                'period': <String, Object?>{'start': _kDay, 'end': _kDay},
                'entries': <PersonaJson>[_rawEntry('ext-r', 'sbp-r', 'Rent R', 0)],
              },
              'attempt': <String, Object?>{
                'contractVersion': '2',
                'attemptId': 'pay_job_1',
                'intentKey': 'ik_poll_live',
                'previewVersion': 1,
                'state': 'PARSED',
                'sourceKind': 'API_POLL',
                'period': <String, Object?>{'start': _kDay, 'end': _kDay},
                'connectionId': _kConn,
                'sourceSha256': _kSha,
                'accounts': <PersonaJson>[
                  <String, Object?>{
                    'accountId': _kAcc,
                    'account20': _kAcc20,
                    'unknownAccount': false,
                    'coverage': 'PARTIAL',
                    'totalsByCurrency': <String, Object?>{
                      'RUB': <String, Object?>{
                        'newInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                        'newOutflow': <String, Object?>{'minor': '7000000', 'currency': 'RUB'},
                        'duplicateInflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                        'duplicateOutflow': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                      },
                    },
                    'items': <PersonaJson>[
                      <String, Object?>{'lineIndex': 0, 'disposition': 'NEW', 'selected': true},
                    ],
                  },
                ],
              },
            },
          };
        }
        throw StateError('unexpected path: $path');
      },
    );

    final acc = (await adapter.listAccounts(orgId: _kOrg)).single;
    final preview = await adapter.stageFile(
      orgId: _kOrg,
      account: acc,
      file: const BankPickedFile(name: 's.txt', base64Bytes: 'AQID', byteLength: 3),
      periodStart: _kDay,
      periodEnd: _kDay,
      intentKey: 'ik_file_live',
    );
    expect(preview.connectionId, _kConn);
    expect(preview.sourceSha256, _kSha);
    expect(preview.totalsByCurrency['RUB']?.newOutflowMinor, '14000000');
    expect(preview.totalsByCurrency['RUB']?.duplicateOutflowMinor, '7000000');
    expect(preview.unknownAccounts, <String>[_kAccX]);
    expect(preview.lineErrors.single.code, 'invalid_booking_date');
    expect(preview.lines[0].rawEntry?['sbpTrxId'], 'sbp-r');
    expect(preview.lines[0].purpose, 'Rent R');

    final receipt = await adapter.acceptSelection(
      orgId: _kOrg,
      preview: preview,
      selectedIndices: const <int>[0, 1],
      intentKey: 'ik_file_live',
    );
    expect(receipt.addedCount, 2);
    expect(receipt.duplicateCount, 1);
    expect(receipt.pendingCount, 2);
    expect(receipt.rejectedCount, 1);
    expect(receipt.totalsByCurrency['RUB']?.newOutflowMinor, '14000000');

    expect(await adapter.readReceipt(orgId: _kOrg, intentKey: 'missing'), isNull);

    final poll = await adapter.lookupByIntent(orgId: _kOrg, intentKey: 'ik_poll_live');
    expect(poll.isQueuedOnly, isFalse);
    expect(poll.preview?.lines.single.rawEntry?['externalEntryId'], 'ext-r');
    expect(poll.preview?.totalsByCurrency['RUB']?.newOutflowMinor, '7000000');
  });

  test('Negative controller guards: role change clears state, vanished account not substituted, empty account20 blocks sync', () async {
    final c = BankStatementImportController()
      ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewSubmission: true);
    final acc1 = const BankAccountOption(
      accountId: 'acc_1',
      account20: _kAcc20,
      connectionId: _kConn,
      label: 'S',
      currency: 'RUB',
    );
    final acc2 = const BankAccountOption(
      accountId: 'acc_2',
      account20: '',
      connectionId: 'conn_2',
      label: 'Conn without account20',
      currency: 'RUB',
    );
    final src = HttpBankStatementImportDataSource(
      accountsLoader: (_) async => <BankAccountOption>[acc2],
      sendV2: (_, _, {body, idempotencyKey}) async => throw StateError('must not send'),
    );

    c.selectAccount(acc1, onChanged: () {});
    await c.loadAccounts(src, onChanged: () {});
    expect(c.selectedAccount, isNull); // vanished account is never auto-substituted

    c.selectAccount(acc2, onChanged: () {});
    await c.requestBankSync(src, onChanged: () {});
    expect(c.errorCode, 'aifina.bank.account20_required');

    final completer = Completer<List<BankAccountOption>>();
    final slowSrc = HttpBankStatementImportDataSource(
      accountsLoader: (_) => completer.future,
      sendV2: (_, _, {body, idempotencyKey}) async => <String, Object?>{},
    );
    final pendingLoad = c.loadAccounts(slowSrc, onChanged: () {});
    c.bindContext(orgId: _kOrg, role: 'cfo', allowNewSubmission: true);
    completer.complete(<BankAccountOption>[acc1]);
    await pendingLoad;
    expect(c.accounts, isEmpty); // stale response from previous role discarded
  });

  testWidgets('AifinaApp auto-wires HttpBankStatementImportDataSource from HttpPersonaTransport', (t) async {
    t.view.physicalSize = const Size(1400, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(() {
      t.view.resetPhysicalSize();
      t.view.resetDevicePixelRatio();
    });

    final seenPaths = <String>[];
    final http = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:1'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        seenPaths.add('$method ${uri.path}');
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrg,
              'orgTitle': 'Synthetic Org',
              'period': _kDay,
              'freshness': 'LIVE',
              'active': <String, Object?>{
                'role': 'bank_treasury_operator',
                'screenKey': 'studio.bank_statements',
                'title': 'Банк и казначейство',
                'navSections': const <String>['statements'],
              },
              'destinations': <PersonaJson>[
                <String, Object?>{
                  'role': 'bank_treasury_operator',
                  'screenKey': 'studio.bank_statements',
                  'title': 'Банк и казначейство',
                  'navSections': const <String>['statements'],
                },
              ],
            },
          );
        }
        if (uri.path == '/api/v1/ui/screens/studio.bank_statements') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrg,
              'orgTitle': 'Synthetic Org',
              'role': 'bank_treasury_operator',
              'permissionsVersion': 'p1',
              'screen': <String, Object?>{
                'document': <String, Object?>{
                  'formKey': 'bank_statements',
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': <String, Object?>{
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': 'aifina.bank_treasury_operator.statements',
                    'title': 'Выписки',
                    'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': <Object?>[]},
                  },
                },
              },
            },
          );
        }
        if (uri.path == '/api/v1/bank/connections') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <PersonaJson>[
                <String, Object?>{'id': _kConn, 'provider': 'tochka'},
              ],
            },
          );
        }
        if (uri.path == '/api/v2/bank/statements/attempts/stage-file') {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:authz:denied',
              'code': 'aifina.authz.access_denied',
              'title': 'Forbidden',
              'detail': 'denied',
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{});
      },
    );
    final persona = HttpPersonaTransport(http);
    final schema = UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'ledger.manual_memo',
      'title': 'Test',
      'root': <String, Object?>{'component': 'AfPage', 'id': 'root', 'children': <Object?>[]},
    });

    await t.pumpWidget(
      AifinaApp(
        initialSection: 'statements',
        bankFilePicker: () async =>
            const BankPickedFile(name: 's.txt', base64Bytes: 'AQID', byteLength: 3),
        session: BootstrappedAifinaClient(
          orgId: _kOrg,
          transport: http,
          initialSchema: schema,
          personaTransport: persona,
          writeMode: 'CLOUD',
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(seenPaths, contains('GET /api/v1/bank/connections'));
    expect(find.byKey(const ValueKey('bank_import_root')), findsOneWidget);
    expect(find.textContaining('Подключение tochka'), findsWidgets);

    await t.tap(find.byKey(const ValueKey('bank_import_upload_file_btn')));
    await t.pumpAndSettle();
    expect(seenPaths, contains('POST /api/v2/bank/statements/attempts/stage-file'));
    expect(find.byKey(const ValueKey('bank_import_forbidden_stage')), findsOneWidget);
    expect(find.byKey(const ValueKey('bank_import_request_access_btn')), findsOneWidget);
  });

  test(
    'Live loopback aifina-api E2E (Z108/Z109/Z117/Z119 + recovery seconds)',
    () async {
      final serverUrl = Platform.environment['AIFINA_LIVE_BANK_URL'];
      final connId = Platform.environment['AIFINA_LIVE_CONN_ID'];
      final acc20 = Platform.environment['AIFINA_LIVE_ACC_20'];
      final bearer = Platform.environment['AIFINA_BEARER_TOKEN'];
      final metricsPath = Platform.environment['AIFINA_LIVE_METRICS_OUT'];
      if (serverUrl == null || connId == null || acc20 == null || bearer == null) {
        return;
      }

      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      final http = HttpWsTransport(baseUri: Uri.parse(serverUrl));
      final persona = HttpPersonaTransport(http);
      final source = HttpBankStatementImportDataSource.fromPersonaTransport(
        persona,
        accountsLoader: (_) async {
          final raw = await persona.listBankConnections();
          final rows = (raw['data'] as List<Object?>).whereType<PersonaJson>().toList();
          expect(rows.any((r) => r['id'] == connId), isTrue);
          return <BankAccountOption>[
            BankAccountOption(
              accountId: Platform.environment['AIFINA_LIVE_ACC_ID'] ?? connId,
              account20: acc20,
              connectionId: connId,
              label: 'Live Account S',
              currency: 'RUB',
            ),
          ];
        },
      );

      final ctrl = BankStatementImportController()
        ..bindContext(orgId: _kOrg, role: 'bank_treasury_operator', allowNewSubmission: true);
      await ctrl.loadAccounts(source, onChanged: () {});
      expect(ctrl.accounts, hasLength(1));

      // 1. Z109 corrupted container -> rejected by real aifina-parser-worker (zero writes).
      final corruptBytes = utf8.encode('NOT_A_VALID_1C_STATEMENT\x00\x01corrupt');
      final corruptOk = await ctrl.pickAndStageFile(
        source,
        () async => BankPickedFile(
          name: 'corrupt.txt',
          base64Bytes: base64Encode(corruptBytes),
          byteLength: corruptBytes.length,
        ),
        intentKeyOverride: 'live-z109-corrupt-01',
        onChanged: () {},
      );
      expect(corruptOk, isFalse);
      final corruptCode = ctrl.errorCode;
      expect(corruptCode, isNotEmpty);
      expect(ctrl.preview, isNull);

      // 2. Z108 zero-length file -> rejected with ZERO_LENGTH.
      await ctrl.pickAndStageFile(
        source,
        () async => const BankPickedFile(name: 'empty.txt', base64Bytes: '', byteLength: 0),
        intentKeyOverride: 'live-z108-empty-01',
        onChanged: () {},
      );
      expect(ctrl.preview?.coverage, BankCoverageStatus.zeroLength);

      // 3. Valid 1C statement with R (7000000) and U (7000000) + unknown account X.
      final validText = '1CClientBankExchange\n'
          'Кодировка=UTF-8\n'
          'СекцияРасчСчет\n'
          'РасчСчет=$acc20\n'
          'ДатаНачала=21.12.2026\n'
          'ДатаКонца=21.12.2026\n'
          'НачальныйОстаток=420000.00\n'
          'КонечныйОстаток=280000.00\n'
          'КонецРасчСчет\n'
          'СекцияДокумент=Платежное поручение\n'
          'Номер=101\n'
          'Дата=21.12.2026\n'
          'Сумма=70000.00\n'
          'ПлательщикСчет=$acc20\n'
          'ПолучательСчет=40702810400000000099\n'
          'ПолучательИНН=7707083893\n'
          'Получатель=Synthetic Lessor\n'
          'НазначениеПлатежа=Rent payment R\n'
          'КонецДокумента\n'
          'СекцияДокумент=Платежное поручение\n'
          'Номер=102\n'
          'Дата=21.12.2026\n'
          'Сумма=70000.00\n'
          'ПлательщикСчет=$acc20\n'
          'ПолучательСчет=40702810400000000099\n'
          'ПолучательИНН=7707083893\n'
          'Получатель=Synthetic Lessor\n'
          'НазначениеПлатежа=One-off service U\n'
          'КонецДокумента\n'
          'СекцияРасчСчет\n'
          'РасчСчет=$_kAccX\n'
          'ДатаНачала=21.12.2026\n'
          'ДатаКонца=21.12.2026\n'
          'НачальныйОстаток=0.00\n'
          'КонечныйОстаток=0.00\n'
          'КонецРасчСчет\n'
          'КонецФайла\n';
      final validBytes = utf8.encode(validText);
      final stagedOk = await ctrl.pickAndStageFile(
        source,
        () async => BankPickedFile(
          name: 'valid.txt',
          base64Bytes: base64Encode(validBytes),
          byteLength: validBytes.length,
        ),
        intentKeyOverride: 'live-z109-valid-01',
        onChanged: () {},
      );
      expect(stagedOk, isTrue, reason: 'stage failed: ${ctrl.errorCode} ${ctrl.errorMessage}');
      expect(ctrl.preview?.totalsByCurrency['RUB']?.newOutflowMinor, '14000000');
      expect(ctrl.preview?.unknownAccounts, contains(_kAccX));
      expect(ctrl.selectedIndices, <int>{0, 1});

      // 4. Accept selected R & U atomically, then recover receipt read-only and measure seconds.
      await ctrl.acceptSelected(source, onChanged: () {});
      expect(ctrl.stage, BankImportStage.accepted, reason: '${ctrl.errorCode} ${ctrl.errorMessage}');
      expect(ctrl.receipt?.addedCount, 2);
      expect(ctrl.receipt?.duplicateCount, 0);
      expect(ctrl.receipt?.pendingCount, 0);
      expect(ctrl.receipt?.rejectedCount, 0);
      expect(ctrl.lastConfirmedVersion, 'v2');

      final sw = Stopwatch()..start();
      ctrl.onAppPaused();
      ctrl.receipt = null;
      await ctrl.recoverByIntent(source, intentKey: 'live-z109-valid-01', onChanged: () {});
      sw.stop();
      final recoverySeconds = sw.elapsedMicroseconds / 1000000.0;
      expect(ctrl.stage, BankImportStage.accepted);
      expect(ctrl.receipt?.addedIds, hasLength(2));
      expect(ctrl.receipt?.lastConfirmedVersion, 2);

      // 5. Async API sync 202 QUEUED -> wait/recover -> accept not triggered twice.
      await ctrl.requestBankSync(
        source,
        intentKeyOverride: 'live-z111-sync-01',
        onChanged: () {},
      );
      expect(ctrl.stage, BankImportStage.queuedSync);

      final syncSw = Stopwatch()..start();
      for (var i = 0; i < 40; i++) {
        await ctrl.recoverByIntent(source, intentKey: 'live-z111-sync-01', onChanged: () {});
        if (ctrl.stage == BankImportStage.preview) break;
        await Future<void>.delayed(const Duration(milliseconds: 50));
      }
      syncSw.stop();
      expect(ctrl.stage, BankImportStage.preview);
      expect(ctrl.preview?.lines, hasLength(2));
      final syncDispositions = <String>[
        for (final l in ctrl.preview?.lines ?? const <BankAttemptLine>[]) l.disposition.wire,
      ];

      final metrics = <String, Object?>{
        'corruptCode': corruptCode,
        'corruptRejected': true,
        'zeroLengthCoverage': BankCoverageStatus.zeroLength.wire,
        'validNewOutflowMinor': '14000000',
        'unknownAccounts': <String>[_kAccX],
        'receiptAddedCount': ctrl.receipt?.addedCount,
        'receiptDuplicateCount': ctrl.receipt?.duplicateCount,
        'receiptPendingCount': ctrl.receipt?.pendingCount,
        'receiptRejectedCount': ctrl.receipt?.rejectedCount,
        'lastConfirmedVersion': ctrl.lastConfirmedVersion,
        'receiptRecoverySeconds': recoverySeconds,
        'syncRecoverySeconds': syncSw.elapsedMicroseconds / 1000000.0,
        'syncPreviewDispositions': syncDispositions,
        'syncPreviewLines': ctrl.preview?.lines.length ?? 0,
      };
      if (metricsPath != null && metricsPath.isNotEmpty) {
        await File(metricsPath).writeAsString(jsonEncode(metrics));
      }
    },
    skip: Platform.environment['AIFINA_LIVE_BANK_URL'] == null,
  );
}
