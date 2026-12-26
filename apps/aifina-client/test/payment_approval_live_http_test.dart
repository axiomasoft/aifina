import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _reqQ1 = 'pay_01J000000000000000000000Q1';
const _reqQ2 = 'pay_01J000000000000000000000Q2';
const _lim1 = 'lim_01J00000000000000000000001';
const _payee1 = 'pty_01J000000000000000000000P1';
const _acc1 = '40702810900000001001';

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
        case ('GET', '/api/v1/treasury/bdds-limits'):
          return sendJson(200, <String, Object?>{
            'data': <Object?>[
              <String, Object?>{
                'id': _lim1,
                'articleId': 'art_01J00000000000000000000001',
                'directionId': 'dir_01J00000000000000000000001',
                'periodMonth': '2026-12',
                'policy': 'SIGNAL',
                'limit': <String, Object?>{'minor': '10000000', 'currency': 'RUB'},
                'reserved': <String, Object?>{'minor': '9000000', 'currency': 'RUB'},
                'consumed': <String, Object?>{'minor': '0', 'currency': 'RUB'},
              },
            ],
            'meta': <String, Object?>{'policyEpoch': 7},
          });
        case ('GET', '/api/v1/treasury/calendar'):
          return sendJson(200, <String, Object?>{
            'data': <Object?>[
              <String, Object?>{
                'day': '2026-12-28',
                'orgId': _orgA,
                'accountId': 'bnk_01J00000000000000000000001',
                'outflow': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
                'requests': <Object?>[
                  <String, Object?>{
                    'id': _reqQ1,
                    'amount': <String, Object?>{'minor': '2000000', 'currency': 'RUB'},
                  },
                ],
              },
            ],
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
    expect(ctrl.requests, hasLength(1));
    final q1 = ctrl.requests.single;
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

    // Verify Idempotency-Key and canonical string-minor MoneyDto on approve wire body
    final approveReq = requests.firstWhere(
      (r) => r.path == '/api/v1/treasury/requests/$_reqQ1/approve',
    );
    expect(approveReq.headers['idempotency-key'], 'att_live_z130');
    final decoded = jsonDecode(approveReq.body) as Map<String, Object?>;
    expect((decoded['amount'] as Map<String, Object?>)['minor'], '2000000');
    expect((decoded['amount'] as Map<String, Object?>)['currency'], 'RUB');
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

  testWidgets('AfDualPersonaShell auto-wires HttpPaymentApprovalTransport without paymentApprovalSource', (t) async {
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
    for (var i = 0; i < 20; i++) {
      await t.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 30)));
      await t.pump();
      if (find.byKey(const ValueKey('pay_approval_panel')).evaluate().isNotEmpty) {
        break;
      }
    }
    expect(find.byKey(const ValueKey('pay_approval_panel')), findsOneWidget);
    expect(t.takeException(), isNull);
    await t.pumpWidget(const SizedBox.shrink());
    await t.runAsync(http.host.dispose);
  });
}
