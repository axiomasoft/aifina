import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _reqQ1 = 'pay_01J000000000000000000000Q1';
const _reqQ2 = 'pay_01J000000000000000000000Q2';
const _reqEsc = 'pay_01J000000000000000000000E1';
const _reqBec = 'pay_01J000000000000000000000B1';
const _lim1 = 'lim_01J00000000000000000000001';
const _payee1 = 'pty_01J000000000000000000000P1';
const _acc1 = '40702810900000001001';
final _kPaymentIdRe = RegExp(r'^pay_[0-7][0-9A-HJKMNP-TV-Z]{25}$');

void main() {
  HttpOverrides? savedHttpOverrides;
  setUpAll(() {
    savedHttpOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
  });
  tearDownAll(() {
    HttpOverrides.global = savedHttpOverrides;
  });

  late HttpServer server;
  late List<({String method, String path, String query, Map<String, String> headers, String body})>
      requests;
  late bool failApproveWith503Once;
  late bool forbidNext;
  late bool conflictNext;

  setUp(() async {
    requests = [];
    failApproveWith503Once = false;
    forbidNext = false;
    conflictNext = false;
    server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    server.listen((HttpRequest req) async {
      final body = await utf8.decoder.bind(req).join();
      final hdrs = <String, String>{};
      req.headers.forEach((k, v) => hdrs[k.toLowerCase()] = v.join(','));
      requests.add((
        method: req.method,
        path: req.uri.path,
        query: req.uri.query,
        headers: hdrs,
        body: body,
      ));

      void sendJson(int status, Map<String, Object?> payload) {
        req.response.statusCode = status;
        req.response.headers.contentType = ContentType.json;
        req.response.write(jsonEncode(payload));
        req.response.close();
      }

      if (forbidNext) {
        forbidNext = false;
        return sendJson(403, <String, Object?>{
          'type': 'urn:aifina:problem:forbidden',
          'code': 'aifina.auth.permission_revoked',
          'status': 403,
          'title': 'Forbidden',
          'detail': 'Policy epoch revoked',
        });
      }
      if (conflictNext) {
        conflictNext = false;
        return sendJson(409, <String, Object?>{
          'type': 'urn:aifina:problem:conflict',
          'code': 'aifina.idempotency.payload_mismatch',
          'status': 409,
          'title': 'Conflict',
          'detail': 'Idempotency key reused with different body',
        });
      }

      switch ((req.method, req.uri.path)) {
        case ('GET', '/api/v1/ui/shell'):
          return sendJson(200, <String, Object?>{
            'active': <String, Object?>{
              'role': 'cfo',
              'screenKey': 'studio.cfo_workspace',
              'title': 'CFO',
              'navSections': <String>['treasury', 'bdds', 'approvals'],
            },
            'destinations': <Object?>[
              <String, Object?>{
                'role': 'cfo',
                'screenKey': 'studio.cfo_workspace',
                'title': 'CFO',
                'navSections': <String>['treasury', 'bdds', 'approvals'],
              },
            ],
          });
        case ('GET', '/api/v1/ui/screens/studio.cfo_workspace'):
          return sendJson(200, <String, Object?>{
            'permissionsVersion': 'p7',
            'initialSection': 'approvals',
            'screen': <String, Object?>{
              'document': <String, Object?>{
                'schemaJson': <String, Object?>{
                  'schemaVersion': 'aifina.ui/v2',
                  'schemaId': 'cfo.treasury',
                  'title': 'CFO Treasury',
                  'root': <String, Object?>{'id': 'root', 'component': 'AfPage'},
                },
              },
            },
          });
        case ('GET', '/api/v1/treasury/approval-queue'):
          return sendJson(200, <String, Object?>{
            'data': <String, Object?>{
              'orgId': _orgA,
              'policyEpoch': 7,
              'activeBudgetRevisionNo': null,
              'requests': <Object?>[
                <String, Object?>{
                  'requestId': _reqQ1,
                  'orgId': _orgA,
                  'dayIso': '2026-12-28',
                  'limitId': _lim1,
                  'payeeId': _payee1,
                  'payeeName': 'ООО Поставщик Альфа',
                  'payeeAccount': _acc1,
                  'payeeVerified': true,
                  'amount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
                  'limitAmount': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                  'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
                  'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'overrunAmount': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'policy': 'SIGNAL',
                  'budgetRevisionNo': null,
                  'requestRevisionNo': 1,
                  'state': 'DRAFT',
                  'initiatorId': 'usr_01J00000000000000000000001',
                  'nextApproverRole': '',
                  'holdReason': '',
                  'orderState': 'none',
                  'paymentState': 'unconfirmed',
                },
                <String, Object?>{
                  'requestId': _reqEsc,
                  'orgId': _orgA,
                  'dayIso': '2026-12-28',
                  'limitId': _lim1,
                  'payeeId': _payee1,
                  'payeeName': 'ООО Поставщик Альфа',
                  'payeeAccount': _acc1,
                  'payeeVerified': true,
                  'amount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
                  'limitAmount': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                  'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
                  'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'overrunAmount': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'policy': 'BLOCKING_ESCALATE',
                  'budgetRevisionNo': 2,
                  'requestRevisionNo': 1,
                  'state': 'ESCALATED_CFO',
                  'initiatorId': 'usr_01J00000000000000000000001',
                  'nextApproverRole': 'cfo',
                  'holdReason': 'BUDGET_LIMIT_EXCEEDED',
                  'orderState': 'none',
                  'paymentState': 'unconfirmed',
                },
                <String, Object?>{
                  'requestId': _reqBec,
                  'orgId': _orgA,
                  'dayIso': '2026-12-28',
                  'limitId': _lim1,
                  'payeeId': _payee1,
                  'payeeName': 'ООО Поставщик Альфа',
                  'payeeAccount': _acc1,
                  'payeeVerified': false,
                  'amount': <String, Object?>{'minor': '500000', 'currency': 'RUB'},
                  'limitAmount': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                  'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
                  'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'overrunAmount': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'policy': 'SIGNAL',
                  'budgetRevisionNo': 2,
                  'requestRevisionNo': 1,
                  'state': 'BEC_HOLD',
                  'initiatorId': 'usr_01J00000000000000000000001',
                  'nextApproverRole': '',
                  'holdReason': 'BEC_ACCOUNT_QUARANTINED',
                  'orderState': 'none',
                  'paymentState': 'unconfirmed',
                },
              ],
              'history': <Object?>[
                <String, Object?>{
                  'attemptKey': 'att_prev_1',
                  'requestId': _reqEsc,
                  'action': 'treasury.payment_request.reject_escalation',
                  'outcome': 'CANCELLED',
                  'budgetRevisionNo': 1,
                  'policyEpoch': 7,
                  'actorRole': 'cfo',
                  'overrun': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
                  'reservedDelta': <String, Object?>{'minor': '0', 'currency': 'RUB'},
                  'intentDigest': 'sha256:abc',
                  'orderState': 'none',
                  'paymentState': 'unconfirmed',
                  'reason': 'earlier escalation',
                },
              ],
            },
            'meta': <String, Object?>{'policyEpoch': 7},
          });
        case ('POST', '/api/v1/treasury/requests/$_reqQ1/approve'):
          if (failApproveWith503Once) {
            failApproveWith503Once = false;
            return sendJson(503, <String, Object?>{
              'type': 'urn:aifina:problem:unavailable',
              'code': 'aifina.infra.unavailable',
              'status': 503,
              'title': 'Unavailable',
              'detail': 'Response lost after commit',
              'retryable': true,
            });
          }
          return sendJson(200, <String, Object?>{
            'data': <String, Object?>{
              'aggregateId': _reqQ1,
              'status': 'APPROVED_IN_CALENDAR',
              'previousStatus': 'DRAFT',
              'budgetRevisionNo': 1,
              'overBudget': true,
              'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
              'overAmount': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
              'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
              'reservedAfter': <String, Object?>{'minor': '11000000', 'currency': 'RUB'},
              'warning': 'budget_overrun_signalled',
              'order': 'draft',
              'payment': 'unconfirmed',
            },
            'meta': <String, Object?>{
              'cmdReceiptId': 'rcp_01J00000000000000000000001',
              'idempotencyReplayed': false,
            },
          });
        case ('POST', '/api/v1/metadata/commands/treasury.payment_request.reject_escalation'):
          return sendJson(201, <String, Object?>{
            'data': <String, Object?>{
              'aggregateId': _reqQ1,
              'status': 'CANCELLED',
              'reason': 'limit exceeded',
              'reservedDelta': <String, Object?>{'minor': '0', 'currency': 'RUB'},
              'reservedAfter': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
              'budgetRevisionNo': 1,
              'order': null,
              'payment': 'unconfirmed',
            },
            'meta': <String, Object?>{'cmdReceiptId': 'rcp_01J00000000000000000000002'},
          });
        case ('POST', '/api/v1/metadata/commands/treasury.payment_request.re_review'):
          return sendJson(201, <String, Object?>{
            'data': <String, Object?>{
              'aggregateId': _reqQ1,
              'status': 'APPROVED_IN_CALENDAR',
              'previousStatus': 'ESCALATED_CFO',
              'budgetRevisionNo': 2,
              'overAmount': <String, Object?>{'minor': '0', 'currency': 'RUB'},
              'reservedAfter': <String, Object?>{'minor': '11000000', 'currency': 'RUB'},
              'order': 'draft',
              'payment': 'unconfirmed',
            },
            'meta': <String, Object?>{'cmdReceiptId': 'rcp_01J00000000000000000000003'},
          });
        case ('POST', '/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace'):
          return sendJson(201, <String, Object?>{
            'data': <String, Object?>{
              'aggregateId': _reqQ1,
              'newRequestId': _reqQ2,
              'status': 'CANCELLED',
              'newStatus': 'BEC_HOLD',
              'releasedAmount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
              'reservedAfter': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
              'order': null,
              'payment': 'unconfirmed',
            },
            'meta': <String, Object?>{'cmdReceiptId': 'rcp_01J00000000000000000000004'},
          });
        case ('GET', '/api/v1/actions/att_live_z130/result'):
          return sendJson(200, <String, Object?>{
            'contractVersion': '1',
            'orgId': _orgA,
            'role': 'cfo',
            'policyEpoch': 7,
            'attemptKey': 'att_live_z130',
            'objectId': _reqQ1,
            'sourceRevision': 'v1',
            'result': 'reserved',
            'orderState': 'draft',
            'paymentState': 'unconfirmed',
            'effects': 1,
            'cancelAllowed': true,
            'retryAllowed': false,
            'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
            'over': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
            'reservedAfter': <String, Object?>{'minor': '11000000', 'currency': 'RUB'},
          });
        default:
          return sendJson(404, <String, Object?>{
            'code': 'aifina.http.not_found',
            'status': 404,
            'detail': 'unexpected route ${req.method} ${req.uri.path}',
          });
      }
    });
  });

  tearDown(() async {
    await server.close(force: true);
  });

  HttpPersonaTransport makeHttp() => HttpPersonaTransport(
    HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}')),
  );

  test('Live HttpPaymentApprovalTransport drives real loopback routes, BigInt math, and B46b recovery', () async {
    final http = makeHttp();
    final transport = tryCreateLivePaymentApprovalTransport(http);
    expect(transport, isA<HttpPaymentApprovalTransport>());

    final ctrl = PaymentApprovalController()
      ..bindContext(orgId: _orgA, role: 'cfo', policyEpoch: 7);

    await ctrl.loadQueue(transport!);
    expect(ctrl.requests, hasLength(3));
    expect(ctrl.requests.map((r) => r.state), <PaymentApprovalState>[
      PaymentApprovalState.draft,
      PaymentApprovalState.escalatedCfo,
      PaymentApprovalState.becHold,
    ]);
    expect(ctrl.history, hasLength(1));
    final q1 = ctrl.requests.first;
    expect(q1.payeeId, _payee1);
    expect(q1.payeeName, 'ООО Поставщик Альфа');
    expect(q1.payeeAccount, _acc1);
    expect(q1.budgetRevisionNo, 0);
    expect(q1.availableBefore.minorString, '1000000');
    expect(q1.overrunAmount.minorString, '1000000');
    ctrl.selectRequest(_reqQ1);

    // Z130: 503 after commit -> unknown_outcome lock -> B46b GET /api/v1/actions/{key}/result
    failApproveWith503Once = true;
    expect(await ctrl.approveSelected(transport, explicitAttemptKey: 'att_live_z130'), isFalse);
    expect(ctrl.pendingUnknownOutcome, isTrue);
    final t0 = DateTime.now();
    expect(await ctrl.recoverByAttemptKey(transport), isTrue);
    final recSecs = DateTime.now().difference(t0).inMicroseconds / 1000000.0;
    // ignore: avoid_print
    print('B48A_LIVE_HTTP_Z130_RECOVERY_SECS=${recSecs.toStringAsFixed(6)}');
    expect(ctrl.pendingUnknownOutcome, isFalse);
    expect(ctrl.lastRecovery?.result, 'reserved');
    expect(ctrl.lastRecovery?.effects, 1);
    expect(ctrl.lastRecovery?.orderState, 'draft');
    expect(ctrl.lastRecovery?.paymentState, 'unconfirmed');
    expect(ctrl.lastRecovery?.reservedAfter?.minorString, '11000000');

    // Z131: reject escalation via real metadata command path
    ctrl.updateDraftRejectionReason('limit exceeded');
    expect(await ctrl.rejectSelected(transport, explicitAttemptKey: 'att_live_z131'), isTrue);
    expect(ctrl.history.first.outcome, PaymentApprovalState.rejectedWithReason);

    // Z132: re-review on v2
    expect(
      await ctrl.reReviewSelected(
        transport,
        expectedBudgetRevisionNo: 2,
        explicitAttemptKey: 'att_live_z132',
      ),
      isTrue,
    );
    expect(ctrl.lastApproveResult?.budgetRevisionNo, 2);

    // Z136: cancel_and_replace -> BEC_HOLD
    ctrl.updateDraftReplacement(
      amountMinor: '2100000',
      payeeId: _payee1,
      payeeAccount: _acc1,
      reason: 'changed amount',
      payeeVerified: false,
    );
    expect(
      await ctrl.submitReplacement(
        transport,
        newRequestId: _reqQ2,
        explicitAttemptKey: 'att_live_z136',
      ),
      isTrue,
    );
    expect(ctrl.lastReplacement?.newState, PaymentApprovalState.becHold);
    expect(ctrl.lastReplacement?.releasedAmount.minorString, '2000000');

    // Verify Idempotency-Key, canonical string-minor MoneyDto, non-empty bankAccount,
    // and omitted budgetRevisionNo when unversioned (0).
    final approveReq = requests.firstWhere(
      (r) => r.path == '/api/v1/treasury/requests/$_reqQ1/approve',
    );
    expect(approveReq.headers['idempotency-key'], 'att_live_z130');
    final decoded = jsonDecode(approveReq.body) as Map<String, Object?>;
    expect((decoded['amount'] as Map<String, Object?>)['minor'], '2000000');
    expect((decoded['amount'] as Map<String, Object?>)['currency'], 'RUB');
    expect(decoded['bankAccount'], _acc1);
    expect(decoded.containsKey('budgetRevisionNo'), isFalse);

    // Direct transport guard: empty bankAccount and empty newPayeeId must be omitted on wire
    await transport.approveRequest(
      orgId: _orgA,
      requestId: _reqQ1,
      attemptKey: 'att_live_empty_acc',
      amount: q1.amount,
      payeeAccount: '   ',
      expectedBudgetRevisionNo: 0,
      policyEpoch: 7,
      role: 'cfo',
    );
    final emptyAccReq = requests.last;
    final emptyAccBody = jsonDecode(emptyAccReq.body) as Map<String, Object?>;
    expect(emptyAccBody.containsKey('bankAccount'), isFalse);
    expect(emptyAccBody.containsKey('budgetRevisionNo'), isFalse);

    await transport.cancelAndReplace(
      orgId: _orgA,
      sourceRequestId: _reqQ1,
      newRequestId: _reqQ2,
      attemptKey: 'att_live_empty_payee',
      priorAttemptKey: 'att_live_z130',
      expectedRevision: 1,
      newAmount: q1.amount,
      newPayeeId: '  ',
      newPayeeAccount: _acc1,
      payeeVerified: false,
      reason: 'keep prior payee',
      policyEpoch: 7,
      role: 'cfo',
    );
    final emptyPayeeBody = jsonDecode(requests.last.body) as Map<String, Object?>;
    expect(emptyPayeeBody.containsKey('newPayeeId'), isFalse);

    expect(
      requests.any((r) => r.path == '/api/v1/actions/att_live_z130/result' && r.query.contains('expectedPolicyEpoch=7')),
      isTrue,
    );

    // Negative: 409 mismatch and 403 revocation over real HTTP
    conflictNext = true;
    expect(await ctrl.approveSelected(transport, explicitAttemptKey: 'att_live_z130'), isFalse);
    expect(ctrl.errorCode, 'aifina.idempotency.payload_mismatch');
    forbidNext = true;
    await ctrl.loadQueue(transport);
    expect(ctrl.protectedViewLocked, isTrue);
    expect(ctrl.requests, isEmpty);
  });

  testWidgets(
      'AfDualPersonaShell auto-wires HttpPaymentApprovalTransport, auto-loads queue, and submits valid PaymentId',
      (t) async {
    final http = makeHttp();
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: http,
          orgId: _orgA,
          initialSection: 'approvals',
          account: const SizedBox.shrink(),
        ),
      ),
    );
    for (var i = 0; i < 30; i++) {
      await t.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 30)));
      await t.pump();
      if (find.byKey(const ValueKey('pay_approval_row_$_reqQ1')).evaluate().isNotEmpty) {
        break;
      }
    }
    expect(find.byKey(const ValueKey('pay_approval_panel')), findsOneWidget);
    // B48A-05: initial approval queue loaded automatically without tapping Refresh
    expect(
      requests.where((r) => r.path == '/api/v1/treasury/approval-queue'),
      hasLength(1),
    );
    expect(find.byKey(const ValueKey('pay_approval_row_$_reqQ1')), findsOneWidget);
    expect(find.byKey(const ValueKey('pay_approval_row_$_reqEsc')), findsOneWidget);
    expect(find.byKey(const ValueKey('pay_approval_row_$_reqBec')), findsOneWidget);

    // B48A-05: navigate to replacement comparison and emit a valid Prefixed ULID PaymentId
    await t.ensureVisible(find.byKey(const ValueKey('pay_approval_row_$_reqQ1')));
    await t.tap(find.byKey(const ValueKey('pay_approval_row_$_reqQ1')));
    await t.pumpAndSettle();
    await t.ensureVisible(find.byKey(const ValueKey('pay_approval_open_replace_btn')));
    await t.tap(find.byKey(const ValueKey('pay_approval_open_replace_btn')));
    await t.pumpAndSettle();
    await t.ensureVisible(find.byKey(const ValueKey('pay_approval_replace_reason_input')));
    await t.enterText(
      find.byKey(const ValueKey('pay_approval_replace_reason_input')),
      'amount adjusted',
    );
    await t.pump();
    await t.ensureVisible(find.byKey(const ValueKey('pay_approval_replace_submit_btn')));
    await t.tap(find.byKey(const ValueKey('pay_approval_replace_submit_btn')));
    for (var i = 0; i < 20; i++) {
      await t.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 30)));
      await t.pump();
      if (requests.any((r) => r.path == '/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace')) {
        break;
      }
    }
    final replaceReq = requests.firstWhere(
      (r) => r.path == '/api/v1/metadata/commands/treasury.payment_request.cancel_and_replace',
    );
    final replaceBody = jsonDecode(replaceReq.body) as Map<String, Object?>;
    expect(_kPaymentIdRe.hasMatch(replaceBody['newRequestId']! as String), isTrue);
    expect(replaceBody['newRequestId'], isNot(contains('_r')));
    expect(t.takeException(), isNull);
    await t.pumpWidget(const SizedBox.shrink());
    await t.runAsync(http.host.dispose);
  });

  test('NativePaymentApprovalTransport uses treasury.approval_queue and omits empty bankAccount/newPayeeId', () async {
    final invoker = _FakeNativeInvoker();
    final native = _FakeNativePersonaTransport(FrbNativeTransport(invoker));
    final transport = NativePaymentApprovalTransport(native);

    final snap = await transport.loadQueue(orgId: _orgA, role: 'cfo', expectedPolicyEpoch: 3);
    expect(native.lastReadView, 'treasury.approval_queue');
    expect(snap.requests, hasLength(1));
    expect(snap.requests.single.state, PaymentApprovalState.escalatedCfo);
    expect(snap.requests.single.budgetRevisionNo, 0);

    await transport.approveRequest(
      orgId: _orgA,
      requestId: _reqQ1,
      attemptKey: 'att_nat_1',
      amount: snap.requests.single.amount,
      payeeAccount: '',
      expectedBudgetRevisionNo: 0,
      policyEpoch: 3,
      role: 'cfo',
    );
    final approvePayload = jsonDecode(
      invoker.dispatched.last['payloadJcs']! as String,
    ) as Map<String, Object?>;
    expect(approvePayload.containsKey('bankAccount'), isFalse);
    expect(approvePayload.containsKey('budgetRevisionNo'), isFalse);

    await transport.cancelAndReplace(
      orgId: _orgA,
      sourceRequestId: _reqQ1,
      newRequestId: _reqQ2,
      attemptKey: 'att_nat_2',
      priorAttemptKey: 'att_nat_1',
      expectedRevision: 1,
      newAmount: snap.requests.single.amount,
      newPayeeId: '',
      newPayeeAccount: _acc1,
      payeeVerified: false,
      reason: 'replace',
      policyEpoch: 3,
      role: 'cfo',
    );
    final replacePayload = jsonDecode(
      invoker.dispatched.last['payloadJcs']! as String,
    ) as Map<String, Object?>;
    expect(replacePayload.containsKey('newPayeeId'), isFalse);
  });
}

final class _FakeNativePersonaTransport extends NativePersonaTransport {
  _FakeNativePersonaTransport(super.host);

  String lastReadView = '';

  @override
  Future<PersonaJson> readMetadata(String viewKey, PersonaJson filters) async {
    lastReadView = viewKey;
    if (viewKey == 'treasury.approval_queue') {
      return <String, Object?>{
        'orgId': _orgA,
        'policyEpoch': 3,
        'activeBudgetRevisionNo': null,
        'requests': <Object?>[
          <String, Object?>{
            'requestId': _reqEsc,
            'orgId': _orgA,
            'dayIso': '2026-12-28',
            'limitId': _lim1,
            'payeeId': _payee1,
            'payeeName': 'Payee',
            'payeeAccount': _acc1,
            'payeeVerified': true,
            'amount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
            'limitAmount': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
            'reservedBefore': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
            'availableBefore': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
            'overrunAmount': <String, Object?>{'minor': '1000000', 'currency': 'RUB'},
            'policy': 'BLOCKING_ESCALATE',
            'budgetRevisionNo': null,
            'requestRevisionNo': 1,
            'state': 'ESCALATED_CFO',
            'initiatorId': 'usr_01J00000000000000000000001',
            'nextApproverRole': 'cfo',
            'holdReason': 'BUDGET_LIMIT_EXCEEDED',
            'orderState': 'none',
            'paymentState': 'unconfirmed',
          },
        ],
        'history': const <Object?>[],
      };
    }
    return <String, Object?>{
      'contractVersion': '1',
      'orgId': _orgA,
      'role': 'cfo',
      'policyEpoch': 3,
      'attemptKey': 'att_nat_1',
      'result': 'waiting_cfo',
      'orderState': 'none',
      'paymentState': 'unconfirmed',
      'effects': 0,
      'cancelAllowed': true,
      'retryAllowed': false,
      'status': 'CANCELLED',
      'newStatus': 'BEC_HOLD',
      'releasedAmount': <String, Object?>{'minor': '0', 'currency': 'RUB'},
    };
  }
}

final class _FakeNativeInvoker implements NativeRustBridgeInvoker {
  final List<Map<String, Object?>> dispatched = <Map<String, Object?>>[];

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async {
    dispatched.add(envelopeJson);
    return <String, Object?>{
      'data': <String, Object?>{
        'aggregateId': _reqQ1,
        'newVersion': 1,
        'committedAtUtcMs': 1767225600000,
      },
      'meta': <String, Object?>{
        'cmdReceiptId': 'rcp_01J00000000000000000000001',
        'idempotencyReplayed': false,
      },
    };
  }

  @override
  dynamic noSuchMethod(Invocation invocation) => super.noSuchMethod(invocation);
}
