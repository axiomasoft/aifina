import 'dart:async';
import 'dart:convert';

import 'package:aifina_client/src/docs/edo_history_controller.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _kOrgA = 'org_01J000000000000000000000AA';
const _kOrgB = 'org_01J000000000000000000000BB';
const _kDay = '2026-12-21';

EdoExchangeEnvelope _envelopeD({
  String id = 'env_d_125000',
  String docId = 'doc_d_01',
  String state = 'DELIVERED',
  String titleSeller = 'УПД №184 (D) 125000 коп.',
  List<EdoEventEntry>? events,
}) =>
    EdoExchangeEnvelope(
      envelopeId: id,
      documentId: docId,
      documentDate: _kDay,
      operatorCode: 'diadoc',
      boxId: 'box_synth_01',
      recipient: 'ООО Синтетика',
      titleSeller: titleSeller,
      titleBuyer: 'Подтверждён',
      operatorState: state,
      lastSyncAt: '2026-12-21T10:00:00Z',
      scanRef: 'scan_d_pdf',
      originalRef: 'orig_d_xml',
      printedViewRef: 'print_d_pdf',
      confirmedGroupCount: 1,
      ledgerEffects: 0,
      lastConfirmedVersion: 'v1',
      events: events ??
          <EdoEventEntry>[
            EdoEventEntry(
              eventId: 'evt_d_01',
              envelopeId: id,
              documentId: docId,
              eventKind: 'DELIVERED',
              state: 'DELIVERED',
              occurredAt: '2026-12-21T10:00:00Z',
            ),
          ],
      receiptChain: const <String>['rcpt_d_01'],
    );

final class _PrimaryAccountantTransport implements PersonaTransport {
  String activeRole = 'primary_accountant';
  String permissionsVersion = 'p7';
  bool revokeOnLoad = false;

  @override
  Future<void> activate(String role) async {
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (revokeOnLoad) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:auth:denied',
        code: 'aifina.auth.permission_denied',
        title: 'Permission denied',
        detail: 'Revoked at p8',
        status: 403,
      );
    }
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'orgId': _kOrgA,
        'orgTitle': 'Synthetic Org A',
        'period': _kDay,
        'permissionsVersion': permissionsVersion,
        'active': <String, Object?>{
          'role': activeRole,
          'screenKey': 'primary_accountant',
          'title': 'Бухгалтер по первичке',
          'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
        },
        'destinations': <PersonaJson>[
          <String, Object?>{
            'role': 'primary_accountant',
            'screenKey': 'primary_accountant',
            'title': 'Бухгалтер по первичке',
            'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
          },
        ],
      };
    }
    return <String, Object?>{
      'orgId': _kOrgA,
      'orgTitle': 'Synthetic Org A',
      'role': activeRole,
      'permissionsVersion': permissionsVersion,
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'formKey': 'primary_accountant',
          'version': 1,
          'schemaSha256': '0' * 64,
          'schemaJson': <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'schemaId': 'aifina.primary_accountant.edo',
            'title': 'Электронные документы',
            'root': <String, Object?>{
              'component': 'AfPage',
              'id': 'page_root',
              'children': const <Object?>[],
            },
          },
        },
      },
      'sectionEndpoints': <String, Object?>{
        'edo': '/api/v1/edo/history',
      },
    };
  }
}

final class _FakeEdoSource implements EdoHistoryDataSource {
  Future<List<EdoExchangeEnvelope>> Function(String orgId)? onListHistory;
  List<EdoExchangeEnvelope> envelopes = const <EdoExchangeEnvelope>[];
  int replyCalls = 0;

  @override
  Future<List<EdoExchangeEnvelope>> listHistory({required String orgId, String? documentId}) =>
      onListHistory != null ? onListHistory!(orgId) : Future<List<EdoExchangeEnvelope>>.value(envelopes);

  @override
  Future<List<EdoDeliveryRecord>> listDeliveries({required String orgId}) async =>
      const <EdoDeliveryRecord>[];

  @override
  Future<EdoDeliveryRecord?> getDeliveryByKey({required String orgId, required String deliveryKey}) async =>
      null;

  @override
  Future<EdoDeliveryRecord> enqueueReply({
    required String orgId,
    required String envelopeId,
    required String attemptKey,
    required String reasonText,
  }) async {
    replyCalls++;
    throw StateError('no sends allowed in L38a Z204 read/match verification');
  }

  @override
  Future<String> checkMailboxConnection({required String orgId}) async => '2026-12-21T10:05:00Z';
}

void main() {
  testWidgets('Empty state shows Проверить подключение; 1366/1367 rail visible; p8 revocation clears state', (t) async {
    final source = _FakeEdoSource();
    final transport = _PrimaryAccountantTransport();
    t.view.physicalSize = const Size(1366, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _kOrgA,
          initialSection: 'edo',
          edoHistorySource: source,
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_empty_mailbox')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_empty_check_conn_btn')), findsOneWidget);
    expect(find.text('Проверить подключение'), findsWidgets);

    // 1367 px stays wide with rail visible.
    t.view.physicalSize = const Size(1367, 900);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('shell_wide_rail')), findsOneWidget);
    expect(find.byKey(const ValueKey('shell_nav_edo')), findsOneWidget);

    // Load envelope D (125000 коп.) with both original & scan refs.
    source.envelopes = <EdoExchangeEnvelope>[_envelopeD()];
    await t.tap(find.byKey(const ValueKey('edo_empty_check_conn_btn')));
    await t.pumpAndSettle();
    final ctrlReload = find.byKey(const ValueKey('edo_reload_btn'));
    if (ctrlReload.evaluate().isNotEmpty) {
      await t.tap(ctrlReload);
      await t.pumpAndSettle();
    }
    expect(find.textContaining('УПД №184 (D)'), findsWidgets);

    // Revoke at p8 via lifecycle resume -> cached envelope D cleared cleanly.
    transport
      ..permissionsVersion = 'p8'
      ..revokeOnLoad = true;
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_history_root')), findsNothing);
    expect(find.textContaining('УПД №184 (D)'), findsNothing);
  });

  test('Z204: D=125000 with two sources, duplicate event ignored, 125001 discrepancy held, late org A discarded', () async {
    final orgACompleter = Completer<List<EdoExchangeEnvelope>>();
    final orgBCompleter = Completer<List<EdoExchangeEnvelope>>();
    final source = _FakeEdoSource()
      ..onListHistory = (orgId) =>
          orgId == _kOrgA ? orgACompleter.future : orgBCompleter.future;

    final ctrl = EdoHistoryController()
      ..bindContext(
        orgId: _kOrgA,
        role: 'primary_accountant',
        policyEpoch: 7,
        canRead: true,
        allowEdoSend: true,
      );

    // Start org A read, switch to org B mid-flight, finish stale org A after switch -> discarded.
    final loadA = ctrl.loadHistory(source);
    expect(ctrl.busy, isTrue);
    ctrl.bindContext(
      orgId: _kOrgB,
      role: 'primary_accountant',
      policyEpoch: 7,
      canRead: true,
      allowEdoSend: true,
    );
    final loadB = ctrl.loadHistory(source);
    orgACompleter.complete(<EdoExchangeEnvelope>[_envelopeD(id: 'env_old_org_a')]);
    await loadA;
    expect(ctrl.busy, isTrue);
    expect(ctrl.envelopes, isEmpty);

    orgBCompleter.complete(<EdoExchangeEnvelope>[
      _envelopeD(id: 'env_d_125000'),
      _envelopeD(
        id: 'env_d_125001',
        docId: '',
        state: 'DISCREPANCY',
        titleSeller: 'УПД №184 (D) 125001 коп.',
      ),
    ]);
    await loadB;
    expect(ctrl.busy, isFalse);
    expect(ctrl.envelopes, hasLength(2));
    expect(ctrl.envelopes[0].originalRef, 'orig_d_xml');
    expect(ctrl.envelopes[0].scanRef, 'scan_d_pdf');
    expect(ctrl.envelopes[0].ledgerEffects, 0);
    expect(ctrl.envelopes[1].documentId, isEmpty);
    expect(ctrl.envelopes[1].isRejectedOrDiscrepant, isTrue);

    // Replay same eventId -> ignored monotonically, 0 sends.
    final appliedDup = ctrl.applyIncomingEvent(
      'env_d_125000',
      const EdoEventEntry(
        eventId: 'evt_d_01',
        envelopeId: 'env_d_125000',
        documentId: 'doc_d_01',
        eventKind: 'RECEIVED',
        state: 'RECEIVED',
        occurredAt: '2026-12-21T09:00:00Z',
      ),
    );
    expect(appliedDup, isFalse);
    expect(ctrl.envelopes[0].operatorState, 'DELIVERED');
    expect(source.replyCalls, 0);

    // Revocation clears cached data.
    ctrl.clearOnRevocation();
    expect(ctrl.envelopes, isEmpty);
    expect(ctrl.status, EdoViewStatus.forbidden);
  });

  testWidgets('HttpPersonaTransport routes primary_accountant edo directly to EdoHistoryView with 0 UkepSigningApi calls', (t) async {
    final recorded = <String>[];
    var revokeAtP8 = false;
    var historyEnvelopes = const <Object?>[];

    final host = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:18082'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        recorded.add('$method ${uri.path}');
        if (revokeAtP8) {
          return (
            statusCode: 403,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:auth:denied',
              'code': 'aifina.auth.permission_denied',
              'title': 'Permission denied',
              'detail': 'Revoked at p8',
              'status': 403,
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Synthetic Org A',
              'period': _kDay,
              'permissionsVersion': 'p7',
              'active': <String, Object?>{
                'role': 'primary_accountant',
                'screenKey': 'primary_accountant',
                'title': 'Бухгалтер по первичке',
                'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
              },
              'destinations': <PersonaJson>[
                <String, Object?>{
                  'role': 'primary_accountant',
                  'screenKey': 'primary_accountant',
                  'title': 'Бухгалтер по первичке',
                  'navSections': const <String>['primary_docs', 'edo', 'bank_statements', 'parties', 'recon'],
                },
              ],
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/ui/screens/primary_accountant') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _kOrgA,
              'orgTitle': 'Synthetic Org A',
              'role': 'primary_accountant',
              'permissionsVersion': 'p7',
              'screen': <String, Object?>{
                'document': <String, Object?>{
                  'formKey': 'primary_accountant',
                  'version': 1,
                  'schemaSha256': '0' * 64,
                  'schemaJson': jsonDecode(jsonEncode(<String, Object?>{
                    'schemaVersion': 'aifina.ui/v2',
                    'schemaId': 'primary_accountant',
                    'title': 'Бухгалтер по первичке',
                    'root': <String, Object?>{
                      'component': 'AfPage',
                      'id': 'page_root',
                      'children': const <Object?>[],
                    },
                  })),
                },
              },
              'sectionEndpoints': const <String, Object?>{
                'edo': '/api/v1/edo/history',
                'bank_statements': '/api/v2/bank/statements/capabilities',
                'parties': '/api/v1/org/parties',
                'recon': '/api/v1/bank/statements/movements',
              },
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/history') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{
                'orgId': _kOrgA,
                'documentId': 'doc_d_01',
                'recipient': '2BM-synth',
                'effectiveState': 'DELIVERED',
                'requiresReconciliation': false,
                'originalRef': 'orig_d_xml',
                'scanRef': 'scan_d_pdf',
                'printedViewRef': '/api/v1/docs/primary/doc_d_01/render-pdf',
                'ledgerEffectsFromNotifications': 0,
                'postingRequiresSeparateCommand': true,
                'titles': const <Object?>[],
                'receipts': historyEnvelopes,
                'deliveries': const <Object?>[],
              },
            },
          );
        }
        if (method == 'GET' && uri.path == '/api/v1/edo/deliveries') {
          return (statusCode: 200, body: const <String, Object?>{'data': <Object?>[]});
        }
        return (statusCode: 404, body: const <String, Object?>{});
      },
    );
    final persona = HttpPersonaTransport(host);
    expect(persona, isA<EdoHistoryApi>());
    expect(persona, isA<UkepSigningApi>());

    t.view.physicalSize = const Size(1366, 900);
    t.view.devicePixelRatio = 1;
    addTearDown(t.view.reset);

    // No edoHistorySource / ukepSigningSource overrides: shell derives both from HttpPersonaTransport.
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: persona,
          orgId: _kOrgA,
          initialSection: 'edo',
          account: const SizedBox.shrink(),
        ),
      ),
    );
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('edo_history_root')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_empty_mailbox')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_subsection_switcher')), findsNothing);
    expect(find.byKey(const ValueKey('edo_subsection_sign_btn')), findsNothing);
    expect(find.byKey(const ValueKey('ukep_signing_root')), findsNothing);
    expect(recorded, contains('GET /api/v1/edo/history'));
    expect(recorded, isNot(contains('GET /api/v1/edo/envelopes')));
    expect(recorded.where((r) => r.contains('prepare-sign') || r.contains('submit-signature')), isEmpty);

    // Populate one receipt and switch away -> back to edo via rail; still zero UkepSigningApi calls.
    historyEnvelopes = <Object?>[
      <String, Object?>{
        'envelopeId': 'env_d_125000',
        'operatorCode': 'DIADOC',
        'boxId': 'box_synth_01',
        'documentId': 'doc_d_01',
        'participant': '2BM-synth',
        'messageId': 'msg-1',
        'entityId': 'ev-1',
        'state': 'DELIVERED',
        'kind': 'accepted',
        'rank': 1,
        'custodyRefs': const <String>['orig_d_xml'],
      },
    ];
    await t.tap(find.byKey(const ValueKey('shell_nav_parties')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('shell_nav_edo')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_history_root')), findsOneWidget);
    expect(find.byKey(const ValueKey('edo_subsection_switcher')), findsNothing);
    expect(find.byKey(const ValueKey('edo_env_row_env_d_125000')), findsOneWidget);
    expect(find.textContaining('2BM-synth'), findsWidgets);
    expect(recorded, isNot(contains('GET /api/v1/edo/envelopes')));
    expect(recorded.where((r) => r.contains('prepare-sign') || r.contains('submit-signature')), isEmpty);

    // Revoke at p8 via lifecycle resume -> cached EDO state cleared.
    revokeAtP8 = true;
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    await t.pumpAndSettle();
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('edo_history_root')), findsNothing);
    expect(find.byKey(const ValueKey('edo_env_row_env_d_125000')), findsNothing);
  });
}
