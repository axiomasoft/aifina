import 'dart:async';
import 'dart:io';

import 'package:aifina_client/src/docs/edo_history_controller.dart';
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
}
