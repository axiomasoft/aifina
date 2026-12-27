import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/partner_handover_controller.dart';
import 'package:aifina_client/src/shell/partner_handover_http_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgO = 'org_01J0000000000000000000000O';
const _orgB = 'org_01J0000000000000000000000B';
const _firmC = 'prt_01J0000000000000000000000C';
const _grant4 = 'grt_01J00000000000000000000004';
const _nowSecs = 1796600000;

PersonaJson _shellPayload(
  String orgId, {
  String role = 'owner',
  String title = 'Владелец',
  String permissionsVersion = 'p1',
  List<String> navSections = const <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
}) {
  final active = <String, Object?>{
    'role': role,
    'screenKey': role,
    'title': title,
    'navSections': navSections,
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgO ? 'ООО «О»' : 'ООО «Б»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': active,
    'destinations': <PersonaJson>[active],
    'help': <String>['Помощь по передаче обслуживания.'],
  };
}

PersonaJson _screenPayload(
  String orgId, {
  String role = 'owner',
  String permissionsVersion = 'p1',
}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgO ? 'ООО «О»' : 'ООО «Б»',
  'role': role,
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': role,
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': role,
        'title': role,
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
    'bindings': <String, Object?>{},
  },
};

HttpPersonaTransport _makeTransport(
  Future<({int statusCode, Map<String, Object?> body})> Function({
    required String method,
    required Uri uri,
    required Map<String, String> headers,
    String? bodyJson,
  }) handler,
) => HttpPersonaTransport(
  HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:18080'), httpExecutor: handler),
);

HandoverStatusResponse _activeStatus({
  String orgId = _orgO,
  String firmId = _firmC,
  String grantId = _grant4,
  int epoch = 4,
  List<UnavailableStepView> unavailableSteps = const <UnavailableStepView>[],
  String? supportChannel,
  String serviceNotice = 'support_unavailable_no_sla',
}) => HandoverStatusResponse(
  schema: kPartnerHandoverStatusSchema,
  orgId: orgId,
  state: 'ACTIVE_ENGAGEMENT',
  activeEngagement: ActiveEngagementView(
    partnerFirmId: firmId,
    grantId: grantId,
    engagementEpoch: epoch,
    partnerTitle: 'Фирма С',
    scopeSummary: 'Бухгалтерия (полное сопровождение)',
    payerLabel: 'Фирма С',
  ),
  steps: const <HandoverStepView>[],
  unavailableSteps: unavailableSteps,
  externalPending: false,
  nextSafeAction: unavailableSteps.isEmpty ? 'REVIEW_AND_CONFIRM' : 'CONTACT_SUPPORT',
  supportChannel: supportChannel,
  serviceNotice: serviceNotice,
  archiveAccessSeparate: true,
  archivePath: kPartnerHandoverArchivePath,
  checkedAtSecs: _nowSecs,
);

HandoverStatusResponse _handoverFoundStatus({
  required String handoverId,
  required String idempotencyKey,
  String orgId = _orgO,
  bool isHistoricalOnly = false,
  bool grantGraceMismatch = false,
  bool mchdConfirmed = false,
  bool kekReceiptConfirmed = false,
  String? legacyStatusNote = 'COMPLETED_WITH_PENDING_EXTERNAL_STEPS',
  String? supportChannel,
}) => HandoverStatusResponse(
  schema: kPartnerHandoverStatusSchema,
  orgId: orgId,
  state: 'HANDOVER_FOUND',
  handover: HandoverProgressView(
    handoverId: handoverId,
    idempotencyKey: idempotencyKey,
    intent: kPartnerHandoverIntent,
    partnerFirmId: _firmC,
    revokedGrantId: _grant4,
    oldEngagementEpoch: 4,
    newEngagementEpoch: 5,
    status: 'COMPLETED',
    legacyStatusNote: legacyStatusNote,
    isHistoricalOnly: isHistoricalOnly,
    podRevoked: true,
    kekRewrappedFlag: true,
    directAxlicId: 'axl_direct_1',
  ),
  commandReceipt: HandoverCommandReceiptView(
    receiptId: 'rcp_1',
    idempotencyKey: '$idempotencyKey:cmd',
    commandType: 'partner.client.handover',
    status: 'IN_PROGRESS',
    statusCode: null,
  ),
  steps: <HandoverStepView>[
    const HandoverStepView(
      stepName: 'POD_REVOKE',
      dbStatus: 'COMPLETED',
      effectiveStatus: 'CONFIRMED',
      receiptConfirmed: true,
      externalReceiptRequired: false,
      attemptCount: 1,
    ),
    HandoverStepView(
      stepName: 'KEK_REWRAP',
      dbStatus: 'COMPLETED',
      effectiveStatus: kekReceiptConfirmed ? 'CONFIRMED' : 'AWAITING_EXECUTOR_RECEIPT',
      receiptConfirmed: kekReceiptConfirmed,
      externalReceiptRequired: true,
      attemptCount: 1,
      detail: kekReceiptConfirmed
          ? null
          : 'Отметка в базе без внешней квитанции KMS и проверки читаемости владельцем.',
    ),
    HandoverStepView(
      stepName: 'DIRECT_AXLIC_ISSUE',
      dbStatus: 'COMPLETED',
      effectiveStatus: grantGraceMismatch ? 'HOLD_VERIFY_TERM' : 'CONFIRMED',
      receiptConfirmed: !grantGraceMismatch,
      externalReceiptRequired: false,
      attemptCount: 1,
    ),
    HandoverStepView(
      stepName: 'MCHD_REVOKE',
      dbStatus: mchdConfirmed ? 'MCHD_REVOKED' : 'MCHD_REVOKE_PENDING',
      effectiveStatus: mchdConfirmed ? 'CONFIRMED' : 'AWAITING_EXTERNAL_CONFIRMATION',
      receiptConfirmed: mchdConfirmed,
      externalReceiptRequired: true,
      attemptCount: 0,
    ),
  ],
  unavailableSteps: const <UnavailableStepView>[],
  licenseBasis: HandoverLicenseBasisView(
    graceBasisStatus: grantGraceMismatch ? 'HOLD_VERIFY_TERM' : 'GRANTED',
    basisStartedAtSecs: _nowSecs,
    graceUntilSecs: _nowSecs + 14 * 86400,
    grantGraceSecs: grantGraceMismatch ? _nowSecs + 15 * 86400 : _nowSecs + 14 * 86400,
    paidThroughSecs: _nowSecs + 30 * 86400,
    grantGraceMismatch: grantGraceMismatch,
    directAxlicId: 'axl_direct_1',
    termVerified: !grantGraceMismatch,
  ),
  mchdRevocation: MchdRevocationView(
    taskId: 'mchd_t1',
    status: mchdConfirmed ? 'MCHD_REVOKED' : 'MCHD_REVOKE_PENDING',
    externalConfirmed: mchdConfirmed,
  ),
  externalPending: !mchdConfirmed || !kekReceiptConfirmed,
  lastConfirmedStep: 'DIRECT_AXLIC_ISSUE',
  lastConfirmedOperation: '$handoverId:DIRECT_AXLIC_ISSUE',
  nextSafeAction: !kekReceiptConfirmed
      ? 'VERIFY_KEK_REWRAP_RECEIPT'
      : (!mchdConfirmed ? 'WAIT_EXTERNAL_MCHD_RECEIPT' : 'NO_ACTION'),
  supportChannel: supportChannel,
  serviceNotice: supportChannel != null ? 'support_channel_available' : 'support_unavailable_no_sla',
  archiveAccessSeparate: true,
  archivePath: kPartnerHandoverArchivePath,
  checkedAtSecs: _nowSecs,
);

final class _StubHandoverSource implements PartnerHandoverDataSource {
  _StubHandoverSource({required this.onGetStatus, required this.onExecute});

  final Future<HandoverStatusResponse> Function(
    String orgId,
    String? idempotencyKey,
    String? handoverId,
  ) onGetStatus;
  final Future<HandoverExecuteResult> Function(String orgId, HandoverConfirmInput input) onExecute;

  final List<({String orgId, String? idempotencyKey, String? handoverId})> statusCalls = [];
  final List<({String orgId, HandoverConfirmInput input})> executeCalls = [];

  @override
  Future<HandoverStatusResponse> getStatus({
    required String orgId,
    String? idempotencyKey,
    String? handoverId,
  }) {
    statusCalls.add((orgId: orgId, idempotencyKey: idempotencyKey, handoverId: handoverId));
    return onGetStatus(orgId, idempotencyKey, handoverId);
  }

  @override
  Future<HandoverExecuteResult> executeHandover({
    required String orgId,
    required HandoverConfirmInput input,
  }) {
    executeCalls.add((orgId: orgId, input: input));
    return onExecute(orgId, input);
  }
}

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 960);
  await t.pumpAndSettle();
}

Future<void> _tapVisible(WidgetTester t, Finder finder) async {
  await t.ensureVisible(finder);
  await t.pumpAndSettle();
  await t.tap(finder);
  await t.pumpAndSettle();
}

Future<void> _openHandoverFromNestedMenu(WidgetTester t) async {
  await _tapVisible(t, find.byKey(const ValueKey('shell_org_data_menu_btn')));
  expect(find.byKey(const ValueKey('shell_partner_handover_open_btn')), findsOneWidget);
  await _tapVisible(t, find.byKey(const ValueKey('shell_partner_handover_open_btn')));
}

void main() {
  test('HttpPartnerHandoverDataSource matches handover.rs/handover_status.rs wire contract and omits isVerifiedEio', () async {
    final seen = <({String method, Uri uri, Map<String, String> headers, String? body})>[];
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      seen.add((method: method, uri: uri, headers: headers, body: bodyJson));
      if (method == 'GET') {
        return (
          statusCode: 200,
          body: <String, Object?>{
            'schema': kPartnerHandoverStatusSchema,
            'orgId': _orgO,
            'state': 'HANDOVER_FOUND',
            'commandReceipt': <String, Object?>{
              'receiptId': 'rcp_1',
              'idempotencyKey': 'handover-key-0001:cmd',
              'commandType': 'partner.client.handover',
              'status': 'IN_PROGRESS',
              'statusCode': null,
            },
            'steps': const <Object?>[],
            'unavailableSteps': const <Object?>[],
            'externalPending': true,
            'nextSafeAction': 'WAIT_EXTERNAL_MCHD_RECEIPT',
            'serviceNotice': 'support_unavailable_no_sla',
            'archiveAccessSeparate': true,
            'archivePath': kPartnerHandoverArchivePath,
            'checkedAtSecs': _nowSecs,
          },
        );
      }
      return (
        statusCode: 200,
        body: <String, Object?>{
          'handoverId': 'hnd_4',
          'orgId': _orgO,
          'partnerFirmId': _firmC,
          'newEngagementEpoch': 5,
          'mchdRevokeTaskId': 'mchd_t1',
          'mchdTaskStatus': 'MCHD_REVOKE_PENDING',
          'directAxlicId': 'axl_1',
          'directAxlicMode': 'GRACE_FULL',
          'graceUntilSecs': _nowSecs + 14 * 86400,
          'podRevoked': true,
          'kekRewrapped': false,
          'status': 'COMPLETED',
        },
      );
    });

    final source = HttpPartnerHandoverDataSource(api);
    final status = await source.getStatus(
      orgId: _orgO,
      idempotencyKey: 'handover-key-0001',
      handoverId: 'hnd_4',
    );
    expect(status.schema, kPartnerHandoverStatusSchema);
    expect(status.commandReceipt?.statusCode, isNull);
    expect(seen.first.uri.path, '/api/v1/partner/clients/$_orgO/handover/status');
    expect(seen.first.uri.queryParameters['idempotencyKey'], 'handover-key-0001');
    expect(seen.first.uri.queryParameters['handoverId'], 'hnd_4');

    final exec = await source.executeHandover(
      orgId: _orgO,
      input: const HandoverConfirmInput(
        idempotencyKey: 'short',
        expectedPartnerFirmId: _firmC,
        expectedGrantId: _grant4,
        expectedEngagementEpoch: 4,
      ),
    );
    expect(exec.handoverId, 'hnd_4');
    final idem = seen.last.headers['Idempotency-Key']!;
    expect(idem.length, greaterThanOrEqualTo(16));
    expect(idem.length, lessThanOrEqualTo(128));
    expect(seen.last.uri.path, '/api/v1/partner/clients/$_orgO/handover');
    expect(seen.last.body, contains('"confirmedByOwner":true'));
    expect(seen.last.body, contains('"intent":"$kPartnerHandoverIntent"'));
    expect(seen.last.body, isNot(contains('isVerifiedEio')));
  });

  testWidgets('Z96: role denial for non-owner, stale 409 clears rejected attempt and restores refresh, org mismatch hidden', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final store = InMemoryPartnerHandoverAttemptStore();
    var statusMode = 'active';
    final execMode = 'stale';
    final source = _StubHandoverSource(
      onGetStatus: (orgId, key, hid) async {
        if (statusMode == 'mismatch') return _activeStatus(orgId: _orgB);
        if (statusMode == 'forbidden') {
          throw const HandoverProblemException(
            status: 403,
            code: 'aifina.partner.handover_rejected',
            detail: 'Только владелец организации.',
            lastConfirmedStep: 'CP_INITIATED',
            serviceNotice: 'support_unavailable_no_sla',
          );
        }
        return _activeStatus(orgId: orgId);
      },
      onExecute: (orgId, input) async {
        if (execMode == 'stale') {
          throw const HandoverProblemException(
            status: 409,
            code: 'aifina.partner.handover_binding_stale',
            detail: 'Фирма изменилась между показом и подтверждением.',
            phase: 'before_dispatch',
            commandDispatched: false,
          );
        }
        return const HandoverExecuteResult(
          handoverId: 'hnd_4',
          orgId: _orgO,
          partnerFirmId: _firmC,
          newEngagementEpoch: 5,
          mchdRevokeTaskId: 'mchd_t1',
          mchdTaskStatus: 'MCHD_REVOKE_PENDING',
          directAxlicId: 'axl_direct_1',
          directAxlicMode: 'GRACE_FULL',
          graceUntilSecs: _nowSecs + 14 * 86400,
          podRevoked: true,
          kekRewrapped: true,
          status: 'COMPLETED',
        );
      },
    );

    // Non-owner accountant cannot confirm handover.
    final staffApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellPayload(_orgO, role: 'accountant', title: 'Бухгалтер'));
      }
      return (statusCode: 200, body: _screenPayload(_orgO, role: 'accountant'));
    });
    await t.pumpWidget(
      AfDualPersonaShell(
        api: staffApi,
        orgId: _orgO,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);
    expect(find.byKey(const ValueKey('partner_handover_role_denied')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_confirm_box')), findsNothing);

    // Owner O hits stale 409 on submit -> clears rejected attempt so refresh queries without key (I43B-B1).
    final ownerApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgO));
      return (statusCode: 200, body: _screenPayload(_orgO));
    });
    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('owner_shell'),
        api: ownerApi,
        orgId: _orgO,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);
    expect(find.byKey(const ValueKey('partner_handover_active')), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_confirm_check')));
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_submit_btn')));
    expect(find.byKey(const ValueKey('partner_handover_stale')), findsOneWidget);
    expect(store.read(_orgO), isNull);

    // Refresh after stale 409 sends empty idempotencyKey (does not deadlock on 404).
    final callsBeforeRefresh = source.statusCalls.length;
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_refresh_btn')));
    expect(source.statusCalls.length, callsBeforeRefresh + 1);
    expect(source.statusCalls.last.idempotencyKey, isNull);

    // Org mismatch response is hidden cleanly.
    statusMode = 'mismatch';
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_refresh_btn')));
    expect(find.byKey(const ValueKey('partner_handover_active')), findsNothing);
    expect(find.textContaining('aifina.partner.org_mismatch'), findsOneWidget);

    // 403 error hides active engagement and retains last confirmed step + no-SLA notice.
    statusMode = 'forbidden';
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_refresh_btn')));
    expect(find.byKey(const ValueKey('partner_handover_active')), findsNothing);
    expect(find.byKey(const ValueKey('partner_handover_last_op')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_support')), findsOneWidget);
  });

  testWidgets('Z97: unavailable dependency hides command, shows no-SLA, clears 503 before_dispatch attempt, restores on refresh', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final store = InMemoryPartnerHandoverAttemptStore();
    var phase = 'missing_issuer';
    final source = _StubHandoverSource(
      onGetStatus: (orgId, key, hid) async {
        if (phase == 'missing_issuer') {
          return _activeStatus(
            unavailableSteps: const <UnavailableStepView>[
              UnavailableStepView(
                step: 'axlic_issuer',
                reasonCode: 'aifina.partner.service_unavailable',
                detail: 'AxlicIssuerService не настроен',
              ),
            ],
            supportChannel: null,
            serviceNotice: 'support_unavailable_no_sla',
          );
        }
        return _activeStatus(
          supportChannel: 'support@aifina.example',
          serviceNotice: 'support_channel_available',
        );
      },
      onExecute: (orgId, input) async {
        throw const HandoverProblemException(
          status: 503,
          code: 'aifina.partner.service_unavailable',
          detail: 'Сервис временно недоступен до отправки.',
          phase: 'before_dispatch',
          commandDispatched: false,
          unavailableStep: 'axlic_issuer',
          serviceNotice: 'support_unavailable_no_sla',
        );
      },
    );
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgO));
      return (statusCode: 200, body: _screenPayload(_orgO));
    });

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgO,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);
    expect(find.byKey(const ValueKey('partner_handover_unavailable')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_no_sla')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_command_hidden')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_submit_btn')), findsNothing);
    expect(find.byKey(const ValueKey('partner_handover_refresh_btn')), findsOneWidget);

    // Restore service -> refresh reveals support channel and confirm box.
    phase = 'restored';
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_refresh_btn')));
    expect(find.byKey(const ValueKey('partner_handover_submit_btn')), findsOneWidget);

    // 503 before_dispatch clears attempt so next refresh does not send rejected key.
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_confirm_check')));
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_submit_btn')));
    expect(find.byKey(const ValueKey('partner_handover_error')), findsOneWidget);
    expect(store.read(_orgO), isNull);
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_refresh_btn')));
    expect(source.statusCalls.last.idempotencyKey, isNull);
  });

  testWidgets('Z98 & Z100: survives client restart with unknown_outcome, flags historical/legacy/KEK/MChD/term mismatch, opens separate archive', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final store = InMemoryPartnerHandoverAttemptStore();
    var lostOnce = true;
    String? capturedKey;
    final source = _StubHandoverSource(
      onGetStatus: (orgId, key, hid) async {
        if (key != null && key == capturedKey) {
          return _handoverFoundStatus(
            handoverId: 'hnd_4',
            idempotencyKey: key,
            isHistoricalOnly: true,
            grantGraceMismatch: true,
            mchdConfirmed: false,
            kekReceiptConfirmed: false,
            supportChannel: 'support@aifina.example',
          );
        }
        return _activeStatus(orgId: orgId);
      },
      onExecute: (orgId, input) async {
        capturedKey = input.idempotencyKey;
        if (lostOnce) {
          lostOnce = false;
          throw TimeoutException('response lost after commit');
        }
        throw StateError('should not resubmit while unknown_outcome');
      },
    );
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      final org = uri.queryParameters['orgId'] ?? _orgO;
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(org));
      return (statusCode: 200, body: _screenPayload(org));
    });

    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('session_1'),
        api: api,
        orgId: _orgO,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_confirm_check')));

    // Resize 1365 -> 1366 -> 1367 preserves draft state without overflow.
    await _setWidth(t, 1365);
    await _setWidth(t, 1367);
    await _setWidth(t, 1366);
    expect(find.byKey(const ValueKey('partner_handover_confirm_box')), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_submit_btn')));
    expect(find.byKey(const ValueKey('partner_handover_unknown')), findsOneWidget);
    expect(store.read(_orgO)?.phase, HandoverAttemptPhase.unknownOutcome);
    expect(store.read(_orgO)?.idempotencyKey, capturedKey);

    // Simulate closing and reopening the client with the same attemptStore.
    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('session_2'),
        api: api,
        orgId: _orgO,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);

    expect(source.statusCalls.last.idempotencyKey, capturedKey);
    expect(find.byKey(const ValueKey('partner_handover_progress')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_historical')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_legacy_pending')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_step_KEK_REWRAP')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_mchd')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_term_mismatch')), findsOneWidget);
    expect(find.byKey(const ValueKey('partner_handover_archive')), findsOneWidget);

    // Navigate directly to separate org archive flow (I36c).
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_open_archive_btn')));
    expect(find.byKey(const ValueKey('org_archive_panel')), findsOneWidget);

    // Reopen handover and close panel -> focus returns to trigger menu button.
    await _openHandoverFromNestedMenu(t);
    await _tapVisible(t, find.byKey(const ValueKey('partner_handover_close_btn')));
    expect(find.byKey(const ValueKey('partner_handover_panel')), findsNothing);
    final triggerNode = t.widget<AfButton>(find.byKey(const ValueKey('shell_org_data_menu_btn'))).focusNode;
    expect(triggerNode?.hasFocus, isTrue);

    // Switch to Org B -> Org O saved attempt does NOT leak into Org B.
    final orgBApi = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgB));
      return (statusCode: 200, body: _screenPayload(_orgB));
    });
    await t.pumpWidget(
      AfDualPersonaShell(
        key: const ValueKey('session_org_b'),
        api: orgBApi,
        orgId: _orgB,
        partnerHandoverSource: source,
        partnerHandoverAttemptStore: store,
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openHandoverFromNestedMenu(t);
    expect(source.statusCalls.last.orgId, _orgB);
    expect(source.statusCalls.last.idempotencyKey, isNull);
    expect(find.byKey(const ValueKey('partner_handover_saved_badge')), findsNothing);
  });

  test('PartnerHandoverController ignores and clears legacy rejected session attempt on live status', () async {
    final store = InMemoryPartnerHandoverAttemptStore()
      ..write(
        _orgO,
        const SavedHandoverAttempt(
          idempotencyKey: 'legacy-rejected-0001',
          handoverId: '',
          expectedPartnerFirmId: _firmC,
          expectedGrantId: _grant4,
          expectedEngagementEpoch: 4,
          phase: HandoverAttemptPhase.rejected,
        ),
      );
    final source = _StubHandoverSource(
      onGetStatus: (orgId, key, hid) async => _activeStatus(orgId: orgId),
      onExecute: (orgId, input) async => throw UnimplementedError(),
    );
    final controller = PartnerHandoverController(attemptStore: store)
      ..syncContext(orgId: _orgO, role: 'owner', permissionsVersion: 'p1');
    await controller.fetchStatus(source, onChanged: () {});
    expect(source.statusCalls.single.idempotencyKey, isNull);
    expect(controller.savedAttempt, isNull);
    expect(store.read(_orgO), isNull);
  });
}
