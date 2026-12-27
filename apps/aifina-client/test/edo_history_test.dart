import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/main.dart' show AifinaApp, BootstrappedAifinaClient;
import 'package:aifina_client/src/docs/edo_history_controller.dart';
import 'package:aifina_client/src/docs/edo_history_http_source.dart';
import 'package:aifina_client/src/docs/ukep_signing_controller.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J0000000000000000000000A';
const _kOrgB = 'org_01J0000000000000000000000B';
const _kEnv1 = 'env_01J00000000000000000001491';
const _kEnv2 = 'env_01J00000000000000000001542';
const _kDoc1 = 'doc_01J00000000000000000001491';
const _kDoc2 = 'doc_01J00000000000000000001542';

final class _FakePersonaTransport implements PersonaTransport {
  @override
  Future<void> activate(String targetRole) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrgA,
        'orgTitle': 'Организация А',
        'period': '2026-12',
        'permissionsVersion': 'p7',
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'chief_accountant',
            'title': 'Главный бухгалтер',
            'screenKey': 'studio.accountant',
            'permissionsVersion': 'p7',
            'navSections': <String>['edo_history', 'edo', 'primary_docs'],
          },
        ],
        'active': <String, Object?>{
          'role': 'chief_accountant',
          'title': 'Главный бухгалтер',
          'screenKey': 'studio.accountant',
          'permissionsVersion': 'p7',
          'navSections': <String>['edo_history', 'edo', 'primary_docs'],
        },
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'orgTitle': 'Организация А',
      'role': 'chief_accountant',
      'permissionsVersion': 'p7',
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'edo_history',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'studio.accountant',
            'title': 'История обмена ЭДО',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
    };
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => <String, Object?>{};
}

final class _FakeEdoSource implements EdoHistoryDataSource {
  _FakeEdoSource({this.dropNextReply = false, this.empty = false});

  bool dropNextReply;
  bool empty;
  Object? throwOnConnection;
  Object? throwOnHistory;
  int sendCalls = 0;
  final Map<String, EdoDeliveryRecord> deliveries = <String, EdoDeliveryRecord>{};
  Completer<List<EdoExchangeEnvelope>>? pendingHistory;

  final List<EdoExchangeEnvelope> sample = const <EdoExchangeEnvelope>[
    EdoExchangeEnvelope(
      envelopeId: _kEnv1,
      documentId: _kDoc1,
      documentDate: '2026-12-20',
      operatorCode: 'diadoc',
      boxId: 'box_org_a',
      recipient: 'ООО Поставщик',
      titleSeller: 'Титул продавца v1',
      titleBuyer: 'Титул покупателя v1',
      operatorState: 'OPERATOR_ACCEPTED',
      lastSyncAt: '2026-12-20T10:15:00Z',
      scanRef: 'cas://scan/$_kDoc1.pdf',
      originalRef: 'cas://orig/$_kEnv1.xml',
      printedViewRef: 'cas://print/$_kDoc1.pdf',
      confirmedGroupCount: 1,
      ledgerEffects: 1,
      lastConfirmedVersion: 'v1',
      events: <EdoEventEntry>[
        EdoEventEntry(
          eventId: 'ev_1',
          envelopeId: _kEnv1,
          documentId: _kDoc1,
          eventKind: 'RECEIVE_ORIGINAL',
          state: 'OPERATOR_ACCEPTED',
          occurredAt: '2026-12-20T10:10:00Z',
          deliveryKey: 'dlv_1',
        ),
      ],
      receiptChain: <String>['dlv_1'],
    ),
    EdoExchangeEnvelope(
      envelopeId: _kEnv2,
      documentId: _kDoc2,
      documentDate: '2026-12-21',
      operatorCode: 'diadoc',
      boxId: 'box_org_a',
      recipient: 'ООО Контрагент',
      titleSeller: 'Титул продавца v2',
      titleBuyer: 'Титул покупателя v2',
      operatorState: 'DELIVERY_CONFIRMED',
      lastSyncAt: '2026-12-21T08:00:00Z',
      scanRef: 'cas://scan/$_kDoc2.pdf',
      originalRef: 'cas://orig/$_kEnv2.xml',
      printedViewRef: 'cas://print/$_kDoc2.pdf',
      confirmedGroupCount: 1,
      lastConfirmedVersion: 'v2',
      receiptChain: <String>['dlv_2'],
    ),
  ];

  @override
  Future<List<EdoExchangeEnvelope>> listHistory({
    required String orgId,
    String? documentId,
  }) async {
    if (pendingHistory != null) {
      final c = pendingHistory!;
      pendingHistory = null;
      return c.future;
    }
    if (throwOnHistory != null) throw throwOnHistory!;
    if (empty || orgId == _kOrgB) return const <EdoExchangeEnvelope>[];
    return sample;
  }

  @override
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId}) async =>
      deliveries.values.toList();

  @override
  Future<EdoDeliveryRecord?> getDeliveryByKey({
    required String orgId,
    required String deliveryKey,
  }) async => deliveries[deliveryKey];

  @override
  Future<String> checkMailboxConnection({required String orgId}) async {
    if (throwOnConnection != null) throw throwOnConnection!;
    return '2026-12-26T15:00:00Z';
  }

  @override
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async {
    sendCalls++;
    final rec = EdoDeliveryRecord(
      deliveryKey: attemptKey,
      envelopeId: envelopeId,
      operatorState: 'FINAL_REJECTED',
      queued: false,
      effects: 1,
      attemptKey: attemptKey,
      lastExchangeAt: '2026-12-26T15:01:00Z',
      reason: 'Неверная ставка НДС в ответе',
    );
    deliveries[attemptKey] = rec;
    if (dropNextReply) {
      dropNextReply = false;
      throw const SocketException('Simulated connection drop after enqueue');
    }
    return rec;
  }
}

void main() {
  test('Z149: separate scan/original/printed actions, event dedup, zero ledger change', () async {
    final src = _FakeEdoSource();
    final c = EdoHistoryController();
    c.bindContext(
      orgId: _kOrgA,
      role: 'chief_accountant',
      policyEpoch: 7,
      canRead: true,
      allowEdoSend: true,
    );
    await c.loadHistory(src);

    // Separate opening of scan, EDO original, and printed view.
    c.openArtifact(EdoArtifactKind.scan);
    expect(c.lastOpenedArtifactRef, 'cas://scan/$_kDoc1.pdf');
    c.openArtifact(EdoArtifactKind.edoOriginal);
    expect(c.lastOpenedArtifactRef, 'cas://orig/$_kEnv1.xml');
    c.openArtifact(EdoArtifactKind.printedView);
    expect(c.lastOpenedArtifactRef, 'cas://print/$_kDoc1.pdf');

    // Duplicate eventId ignored; distinct eventId recorded; single confirmed group preserved.
    expect(
      c.applyIncomingEvent(
        _kEnv1,
        const EdoEventEntry(
          eventId: 'ev_1',
          envelopeId: _kEnv1,
          documentId: _kDoc1,
          eventKind: 'RECEIVE_ORIGINAL',
          state: 'OPERATOR_ACCEPTED',
          occurredAt: '2026-12-20T10:10:00Z',
        ),
      ),
      isFalse,
    );
    expect(c.selectedEnvelope!.events.length, 1);
    expect(
      c.applyIncomingEvent(
        _kEnv1,
        const EdoEventEntry(
          eventId: 'ev_2',
          envelopeId: _kEnv1,
          documentId: _kDoc1,
          eventKind: 'OPERATOR_RECEIPT',
          state: 'DELIVERY_CONFIRMED',
          occurredAt: '2026-12-20T10:12:00Z',
          deliveryKey: 'dlv_1b',
        ),
      ),
      isTrue,
    );
    expect(c.selectedEnvelope!.events.length, 2);
    expect(c.selectedEnvelope!.confirmedGroupCount, 1);
    expect(c.selectedEnvelope!.ledgerEffects, 1);
  });

  test('Z153 & Z154: gateway outage, lost reply queue check, monotonic state, role revoke, stale race', () async {
    var nowMs = 1766700000000;
    final src = _FakeEdoSource(dropNextReply: true);
    final c = EdoHistoryController(clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs));
    c.bindContext(
      orgId: _kOrgA,
      role: 'chief_accountant',
      policyEpoch: 7,
      canRead: true,
      allowEdoSend: true,
    );
    await c.loadHistory(src);

    // Z153: gateway unavailable surfaces reason and lastExchangeAt.
    src.throwOnConnection = const EdoHistoryProblem(
      status: 503,
      code: 'aifina.edo.unavailable',
      message: 'Gateway down',
      reason: 'gateway_unavailable',
      lastExchangeAt: '2026-12-20T10:15:00Z',
    );
    await c.checkConnection(src);
    expect(c.status, EdoViewStatus.gatewayUnavailable);
    expect(c.gatewayReason, 'gateway_unavailable');
    expect(c.lastExchangeAt, '2026-12-20T10:15:00Z');

    // Enqueue reply with dropped response -> pendingQueueCheck; recover without resend.
    final sentOk = await c.sendReply(
      src,
      envelopeId: _kEnv1,
      attemptKey: 'dlv_z153_01',
      reasonText: 'Уточнение',
    );
    expect(sentOk, isFalse);
    expect(c.hasPendingQueueCheck, isTrue);
    expect(src.sendCalls, 1);

    nowMs += 2000;
    final found = await c.checkDeliveryQueue(src);
    expect(found, isNotNull);
    expect(found!.operatorState, 'FINAL_REJECTED');
    expect(found.reason, contains('НДС'));
    expect(c.lastRecoverySeconds, closeTo(2.0, 0.01));
    expect(src.sendCalls, 1);

    // Z154: discrepancy and annulment advance state; late delivery replay does NOT downgrade.
    c.selectEnvelope(_kEnv2);
    expect(
      c.applyIncomingEvent(
        _kEnv2,
        const EdoEventEntry(
          eventId: 'ev_disc',
          envelopeId: _kEnv2,
          documentId: _kDoc2,
          eventKind: 'DISCREPANCY_NOTICE',
          state: 'DISCREPANCY',
          occurredAt: '2026-12-21T09:00:00Z',
          reason: 'Расхождение суммы',
          deliveryKey: 'dlv_2_disc',
        ),
      ),
      isTrue,
    );
    expect(c.selectedEnvelope!.operatorState, 'DISCREPANCY');
    c.applyIncomingEvent(
      _kEnv2,
      const EdoEventEntry(
        eventId: 'ev_annul',
        envelopeId: _kEnv2,
        documentId: _kDoc2,
        eventKind: 'ANNULMENT',
        state: 'ANNULLED',
        occurredAt: '2026-12-21T10:00:00Z',
        deliveryKey: 'dlv_2_annul',
      ),
    );
    expect(c.selectedEnvelope!.operatorState, 'ANNULLED');
    c.applyIncomingEvent(
      _kEnv2,
      const EdoEventEntry(
        eventId: 'ev_late_confirm',
        envelopeId: _kEnv2,
        documentId: _kDoc2,
        eventKind: 'LATE_CONFIRM',
        state: 'DELIVERY_CONFIRMED',
        occurredAt: '2026-12-21T11:00:00Z',
      ),
    );
    expect(c.selectedEnvelope!.operatorState, 'ANNULLED');

    // Rollback mode disables send while keeping mailbox connection check.
    src.throwOnConnection = null;
    c.bindContext(
      orgId: _kOrgA,
      role: 'chief_accountant',
      policyEpoch: 7,
      canRead: true,
      allowEdoSend: false,
    );
    final blockedSend = await c.sendReply(
      src,
      envelopeId: _kEnv1,
      attemptKey: 'dlv_blocked',
      reasonText: 'Blocked',
    );
    expect(blockedSend, isFalse);
    await c.checkConnection(src);
    expect(c.lastExchangeAt, '2026-12-26T15:00:00Z');

    // Stale async history after org switch ignored; role revocation clears details.
    final delayed = Completer<List<EdoExchangeEnvelope>>();
    src.pendingHistory = delayed;
    final inFlight = c.loadHistory(src);
    c.bindContext(
      orgId: _kOrgB,
      role: 'external_auditor',
      policyEpoch: 8,
      canRead: false,
      allowEdoSend: false,
    );
    delayed.complete(src.sample);
    await inFlight;
    expect(c.envelopes, isEmpty);
    expect(c.status, EdoViewStatus.forbidden);
  });

  testWidgets('AfDualPersonaShell edo_history: 1366 keyboard, empty mailbox, rollback, narrow back', (tester) async {
    final api = _FakePersonaTransport();
    final src = _FakeEdoSource();
    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('Accountant'),
          initialSection: 'edo_history',
          edoHistorySource: src,
          allowEdoSend: false,
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('edo_rollback_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_send_reply_btn')), findsNothing);
    expect(find.byKey(const ValueKey('edo_open_scan_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_open_original_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_open_printed_btn')), findsOneWidget);

    // Keyboard ArrowDown moves to second envelope.
    Focus.of(tester.element(find.byKey(const ValueKey('edo_env_row_$_kEnv1')))).requestFocus();
    await tester.pumpAndSettle();
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
    await tester.pumpAndSettle();
    expect(find.textContaining('Титул продавца v2'), findsOneWidget);

    // Resize 1366 -> 480 narrow sequential navigation + Back to list.
    await tester.binding.setSurfaceSize(const Size(480, 900));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('edo_env_row_$_kEnv1')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_back_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('edo_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_list_pane')), findsOneWidget);
  });

  testWidgets('Empty mailbox offers connection check', (tester) async {
    final api = _FakePersonaTransport();
    final src = _FakeEdoSource(empty: true);
    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('Accountant'),
          initialSection: 'edo_history',
          edoHistorySource: src,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_empty_mailbox')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_empty_check_conn_btn')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('edo_empty_check_conn_btn')));
    await tester.pumpAndSettle();
    expect(find.textContaining('2026-12-26T15:00:00Z'), findsWidgets);
  });

  test('HttpEdoHistoryDataSource matches live routes/edo.rs contracts, 503 hint, 404, and org guard (B64A-01)', () async {
    final recorded = <Map<String, Object?>>[];
    bool return503Sync = false;
    bool return503SendDisabled = false;
    bool returnCrossOrg = false;

    final host = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18081'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        final Object? bodyObj =
            bodyJson != null && bodyJson.isNotEmpty ? jsonDecode(bodyJson) : null;
        recorded.add(<String, Object?>{
          'method': method,
          'path': uri.path,
          'query': uri.query,
          'idempotencyKey': headers['Idempotency-Key'] ?? headers['idempotency-key'],
          'humanActorProof': headers['X-Human-Actor-Proof'] ?? headers['x-human-actor-proof'],
          'clientVersion': headers['X-Aifina-Client-Version'] ?? headers['x-aifina-client-version'],
          'body': bodyObj,
        });

        if (method == 'GET' && uri.path == '/api/v1/edo/history') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                if (returnCrossOrg) 'orgId': _kOrgB,
                'documentId': _kDoc1,
                'recipient': '2BM-supplier',
                'effectiveState': 'FINAL_REJECTED',
                'requiresReconciliation': false,
                'ledgerEffectsFromNotifications': 0,
                'postingRequiresSeparateCommand': true,
                'titles': <Object?>[
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'entityId': 'title_seller_1',
                    'participant': '2BM-supplier',
                    'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                    'state': 'OPERATOR_ACCEPTED',
                  },
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'entityId': 'title_buyer_1',
                    'participant': '2BM-supplier',
                    'custodyRefs': <String>['cas://orig/$_kEnv1-buyer.xml'],
                    'state': 'OPERATOR_ACCEPTED',
                  },
                ],
                'receipts': <Object?>[
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'operatorCode': 'DIADOC',
                    'boxId': 'box_org_a',
                    'documentId': _kDoc1,
                    'participant': '2BM-supplier',
                    'messageId': 'msg-1',
                    'entityId': 'ev-final',
                    'state': 'FINAL_REJECTED',
                    'kind': 'rejected',
                    'rank': 3,
                    'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                  },
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'operatorCode': 'DIADOC',
                    'boxId': 'box_org_a',
                    'documentId': _kDoc1,
                    'participant': '2BM-supplier',
                    'messageId': 'msg-0',
                    'entityId': 'ev-late-accept',
                    'state': 'DELIVERY_CONFIRMED',
                    'kind': 'accepted',
                    'rank': 1,
                    'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                  },
                ],
                'deliveries': const <Object?>[],
              },
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/deliveries') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <Object?>[
                <String, Object?>{
                  'jobId': 'cmd_01',
                  'deliveryKey': 'dlv_live_1',
                  'commandKind': 'reply',
                  'state': 'DONE',
                  'envelopeState': 'FINAL_REJECTED',
                  'operatorCode': 'DIADOC',
                  'boxId': 'box_org_a',
                  'envelopeId': _kEnv1,
                  'documentId': _kDoc1,
                  'deliveryConfirmed': false,
                  'retryAllowed': false,
                },
              ],
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/deliveries/dlv_live_1') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'jobId': 'cmd_01',
                'deliveryKey': 'dlv_live_1',
                'commandKind': 'reply',
                'state': 'DONE',
                'envelopeState': 'FINAL_REJECTED',
                'operatorCode': 'DIADOC',
                'boxId': 'box_org_a',
                'envelopeId': _kEnv1,
                'documentId': _kDoc1,
                'deliveryConfirmed': false,
                'lastExchangeAt': '2026-12-27T10:00:00Z',
              },
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/deliveries/missing') {
          return (
            statusCode: 404,
            body: <String, Object?>{
              'code': 'aifina.edo.delivery_not_found',
              'status': 404,
              'title': 'Not Found',
              'detail': 'delivery job not found',
              'hint': 'lastExchangeAt=never',
            },
          );
        }
        if (method == 'POST' && uri.path == '/api/v1/edo/sync/trigger') {
          if (return503Sync) {
            return (
              statusCode: 503,
              body: <String, Object?>{
                'code': 'aifina.edo.unavailable',
                'status': 503,
                'title': 'Service Unavailable',
                'detail': 'EDO gateway unavailable',
                'hint': 'reason=gateway_unavailable;lastExchangeAt=2026-12-20T10:15:00Z;queued=false',
              },
            );
          }
          return (
            statusCode: 202,
            body: <String, Object?>{
              'data': <String, Object?>{'status': 'QUEUED', 'deliveryConfirmed': false},
            },
          );
        }
        if (method == 'POST' &&
            uri.path == '/api/v1/edo/envelopes/$_kEnv1/universal-message') {
          if (return503SendDisabled) {
            return (
              statusCode: 503,
              body: <String, Object?>{
                'code': 'aifina.edo.send_disabled',
                'status': 503,
                'title': 'Service Unavailable',
                'detail': 'Creating new EDO replies is disabled',
                'hint': 'reason=send_disabled;lastExchangeAt=2026-12-20T10:15:00Z',
              },
            );
          }
          return (
            statusCode: 202,
            body: <String, Object?>{
              'data': <String, Object?>{
                'jobId': 'cmd_02',
                'deliveryKey': 'dlv_reply_99',
                'commandKind': 'reply',
                'status': 'QUEUED',
                'deliveryConfirmed': false,
                'envelopeId': _kEnv1,
              },
            },
          );
        }
        return (statusCode: 404, body: const <String, Object?>{});
      },
    );
    final persona = HttpPersonaTransport(host);
    final source = HttpEdoHistoryDataSource(
      persona,
      clientVersionProvider: () => '1.0',
      humanActorProofProvider: () => 'hap_test_proof',
      legacyReceiptProvider: () => const <String>['cas://xml/1', 'cas://sig/1'],
    );

    final envs = await source.listHistory(orgId: _kOrgA, documentId: _kDoc1);
    expect(envs.length, 1);
    expect(envs.first.operatorState, 'FINAL_REJECTED'); // late DELIVERY_CONFIRMED did not downgrade
    expect(envs.first.titleSeller, 'title_seller_1');
    expect(envs.first.titleBuyer, 'title_buyer_1');
    expect(envs.first.originalRef, 'cas://orig/$_kEnv1.xml');
    expect(envs.first.events.length, 2);
    expect(envs.first.ledgerEffects, 0);

    final delivs = await source.listDeliveries(orgId: _kOrgA);
    expect(delivs.length, 1);
    expect(delivs.first.operatorState, 'FINAL_REJECTED');
    expect(delivs.first.queued, isFalse);

    final single = await source.getDeliveryByKey(orgId: _kOrgA, deliveryKey: 'dlv_live_1');
    expect(single, isNotNull);
    expect(single!.lastExchangeAt, '2026-12-27T10:00:00Z');
    expect(await source.getDeliveryByKey(orgId: _kOrgA, deliveryKey: 'missing'), isNull);

    // Sync sends strictly Mailbox {operatorCode, boxId} with Idempotency-Key.
    return503Sync = true;
    await expectLater(
      () => source.checkMailboxConnection(orgId: _kOrgA),
      throwsA(
        isA<EdoHistoryProblem>()
            .having((e) => e.status, 'status', 503)
            .having((e) => e.reason, 'reason', 'gateway_unavailable')
            .having((e) => e.lastExchangeAt, 'lastExchangeAt', '2026-12-20T10:15:00Z'),
      ),
    );
    final syncReq = recorded.lastWhere((r) => r['path'] == '/api/v1/edo/sync/trigger');
    expect(syncReq['body'], <String, Object?>{'operatorCode': 'DIADOC', 'boxId': 'box_org_a'});
    expect((syncReq['idempotencyKey'] as String?)?.isNotEmpty, isTrue);
    expect(syncReq['clientVersion'], '1.0');

    // Reply sends strictly ReplyRequest fields + Idempotency-Key + X-Human-Actor-Proof.
    final queued = await source.enqueueReply(
      orgId: _kOrgA,
      envelopeId: _kEnv1,
      attemptKey: 'dlv_reply_99',
      reasonText: 'Уточните сумму НДС',
    );
    expect(queued.deliveryKey, 'dlv_reply_99');
    expect(queued.queued, isTrue);
    final replyReq = recorded.lastWhere(
      (r) => r['path'] == '/api/v1/edo/envelopes/$_kEnv1/universal-message',
    );
    expect(replyReq['idempotencyKey'], 'dlv_reply_99');
    expect(replyReq['humanActorProof'], 'hap_test_proof');
    expect(replyReq['body'], <String, Object?>{
      'envelopeId': _kEnv1,
      'code': 'US2999_CLARIFY',
      'reasonText': 'Уточните сумму НДС',
      'legacyReceipt': <String>['cas://xml/1', 'cas://sig/1'],
    });

    // 503 send_disabled preserves reason and lastExchangeAt.
    return503SendDisabled = true;
    await expectLater(
      () => source.enqueueReply(
        orgId: _kOrgA,
        envelopeId: _kEnv1,
        attemptKey: 'dlv_reply_100',
        reasonText: 'Blocked',
      ),
      throwsA(
        isA<EdoHistoryProblem>()
            .having((e) => e.status, 'status', 503)
            .having((e) => e.reason, 'reason', 'send_disabled')
            .having((e) => e.lastExchangeAt, 'lastExchangeAt', '2026-12-20T10:15:00Z'),
      ),
    );

    // Org mismatch fails closed with 403.
    returnCrossOrg = true;
    await expectLater(
      () => source.listHistory(orgId: _kOrgA),
      throwsA(isA<EdoHistoryProblem>().having((e) => e.status, 'status', 403)),
    );
  });

  testWidgets('AifinaApp auto-wires HttpEdoHistoryDataSource with B62a on real edo section (B64A-01)', (tester) async {
    bool return403History = false;
    final requestedPaths = <String>[];

    final host = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18082'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        requestedPaths.add('$method ${uri.path}');
        if (uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Организация А',
              'period': '2026-12',
              'permissionsVersion': 'p7',
              'destinations': <Object?>[
                <String, Object?>{
                  'role': 'chief_accountant',
                  'title': 'Главный бухгалтер',
                  'screenKey': 'studio.accountant',
                  'permissionsVersion': 'p7',
                  'navSections': <String>['edo', 'primary_docs'],
                },
              ],
              'active': <String, Object?>{
                'role': 'chief_accountant',
                'title': 'Главный бухгалтер',
                'screenKey': 'studio.accountant',
                'permissionsVersion': 'p7',
                'navSections': <String>['edo', 'primary_docs'],
              },
            },
          );
        }
        if (uri.path.startsWith('/api/v1/ui/screens/')) {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Организация А',
              'role': 'chief_accountant',
              'permissionsVersion': 'p7',
              'screen': <String, Object?>{
                'document': <String, Object?>{
                  'formKey': 'studio.accountant',
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': <String, Object?>{
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': 'studio.accountant',
                    'title': 'Бухгалтер',
                    'root': <String, Object?>{
                      'component': 'AfPage',
                      'id': 'page_root',
                      'children': const <Object?>[],
                    },
                  },
                },
              },
            },
          );
        }
        if (uri.path == '/api/v1/edo/envelopes' ||
            uri.path == '/api/v1/edo/mchd' ||
            uri.path == '/api/v1/edo/signatures') {
          return (statusCode: 200, body: <String, Object?>{'data': const <Object?>[]});
        }
        if (uri.path == '/api/v1/edo/history') {
          if (return403History) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.authz.access_denied',
                'status': 403,
                'title': 'Forbidden',
                'detail': 'history denied',
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'documentId': _kDoc1,
                'recipient': '2BM-supplier',
                'effectiveState': 'OPERATOR_ACCEPTED',
                'requiresReconciliation': false,
                'titles': <Object?>[
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'entityId': 'seller_t1',
                    'participant': '2BM-supplier',
                    'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                    'state': 'OPERATOR_ACCEPTED',
                  },
                ],
                'receipts': <Object?>[
                  <String, Object?>{
                    'envelopeId': _kEnv1,
                    'operatorCode': 'DIADOC',
                    'boxId': 'box_org_a',
                    'documentId': _kDoc1,
                    'participant': '2BM-supplier',
                    'messageId': 'msg-1',
                    'entityId': 'ev-1',
                    'state': 'OPERATOR_ACCEPTED',
                    'kind': 'accepted',
                    'rank': 1,
                    'custodyRefs': <String>['cas://orig/$_kEnv1.xml'],
                  },
                ],
                'deliveries': const <Object?>[],
              },
            },
          );
        }
        if (uri.path == '/api/v1/edo/deliveries') {
          return (statusCode: 200, body: <String, Object?>{'data': const <Object?>[]});
        }
        if (uri.path == '/api/v1/edo/sync/trigger') {
          return (
            statusCode: 503,
            body: <String, Object?>{
              'code': 'aifina.edo.unavailable',
              'status': 503,
              'title': 'Service Unavailable',
              'detail': 'EDO gateway unavailable',
              'hint': 'reason=gateway_unavailable;lastExchangeAt=2026-12-20T10:15:00Z;queued=false',
            },
          );
        }
        return (statusCode: 404, body: const <String, Object?>{});
      },
    );

    final schema = UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': 'studio.accountant',
      'title': 'Бухгалтер',
      'root': <String, Object?>{
        'component': 'AfPage',
        'id': 'page_root',
        'children': const <Object?>[],
      },
    });

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AifinaApp(
          session: BootstrappedAifinaClient(
            orgId: _kOrgA,
            initialSchema: schema,
            personaTransport: HttpPersonaTransport(host),
          ),
          initialSection: 'edo',
          // NO edoHistorySource or ukepSigningSource injected — auto-derived!
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('edo_subsection_switcher')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('edo_subsection_history_btn')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('edo_history_root')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_env_row_$_kEnv1')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_send_reply_btn')), findsOneWidget);
    expect(requestedPaths, contains('GET /api/v1/edo/history'));
    expect(requestedPaths, contains('GET /api/v1/edo/deliveries'));

    // 503 gateway unavailable surfaces banner with reason and lastExchangeAt.
    await tester.tap(find.byKey(const ValueKey('edo_check_connection_header_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_gateway_unavailable_banner')), findsOneWidget);
    expect(find.textContaining('2026-12-20T10:15:00Z'), findsWidgets);

    // 403 revocation hides details and removes reply button.
    return403History = true;
    await tester.tap(find.byKey(const ValueKey('edo_reload_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_forbidden_card')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_send_reply_btn')), findsNothing);
  });

  testWidgets('AfDualPersonaShell Z153 UI sendReply -> drop -> resize/switch -> queue check without resend (B64A-02)', (tester) async {
    final api = _FakePersonaTransport();
    final edoSrc = _FakeEdoSource(dropNextReply: true);
    final ukepSrc = _MinimalUkepSource();

    await tester.binding.setSurfaceSize(const Size(1366, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));

    await tester.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: api,
          orgId: _kOrgA,
          account: const Text('Chief'),
          initialSection: 'edo',
          ukepSigningSource: ukepSrc,
          edoHistorySource: edoSrc,
          allowEdoSend: true,
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Navigate from B62a sign to B64a history via subsection switcher.
    await tester.tap(find.byKey(const ValueKey('edo_subsection_history_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_send_reply_btn')), findsOneWidget);

    await tester.enterText(
      find.byKey(const ValueKey('edo_reply_reason_field')),
      'Проверить ставку НДС',
    );
    await tester.pumpAndSettle();

    // Send reply -> simulated SocketException -> pending banner, reply button hidden.
    await tester.tap(find.byKey(const ValueKey('edo_send_reply_btn')));
    await tester.pumpAndSettle();
    expect(edoSrc.sendCalls, 1);
    expect(find.byKey(const ValueKey('edo_pending_queue_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_send_reply_btn')), findsNothing);

    // Resize 1366 -> 480 and switch B64a -> B62a -> B64a; pending state MUST survive.
    await tester.binding.setSurfaceSize(const Size(480, 900));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_pending_queue_banner')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('edo_subsection_sign_btn')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const ValueKey('edo_subsection_history_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_pending_queue_banner')), findsOneWidget);

    // Check queue recovers FINAL_REJECTED and reason WITHOUT resending.
    await tester.tap(find.byKey(const ValueKey('edo_check_queue_btn')));
    await tester.pumpAndSettle();
    expect(edoSrc.sendCalls, 1);
    expect(find.byKey(const ValueKey('edo_pending_queue_banner')), findsNothing);
    expect(find.textContaining('Окончательный отказ'), findsWidgets);
    expect(find.textContaining('Неверная ставка НДС'), findsWidgets);

    // On narrow screen open the envelope detail pane to verify correction action.
    await tester.tap(find.byKey(const ValueKey('edo_env_row_$_kEnv1')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_open_correction_btn')), findsOneWidget);
  });
}

final class _MinimalUkepSource implements UkepSigningDataSource {
  @override
  Future<List<UkepSigningContext>> listEnvelopes({required String orgId}) async =>
      const <UkepSigningContext>[];

  @override
  Future<List<UkepReceiptRecord>> listSignatures({
    required String orgId,
    required String envelopeId,
  }) async => const <UkepReceiptRecord>[];

  @override
  Future<UkepSigningContext> loadContext({
    required String orgId,
    required String envelopeId,
  }) => throw UnimplementedError();

  @override
  Future<UkepPrepareResult> prepareSign({
    required String orgId,
    required String envelopeId,
    required String expectedRevision,
    required String attemptKey,
    String certThumbprint = '',
    Map<String, Object?>? binding,
  }) => throw UnimplementedError();

  @override
  Future<UkepReceiptRecord?> readReceiptByAttemptKey({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
  }) async => null;

  @override
  Future<UkepReceiptRecord> submitSignature({
    required String orgId,
    required String envelopeId,
    required String certThumbprint,
    required String challengeId,
    required int issuedAtEpochSeconds,
    required String signingIntentJws,
    required String cmsBytes,
    required String attemptKey,
    int ttlSeconds = 60,
    String challengeJwsCompact = '',
    String? approvalSignature,
    int? signedAtEpochSeconds,
    Map<String, Object?>? binding,
  }) => throw UnimplementedError();
}
