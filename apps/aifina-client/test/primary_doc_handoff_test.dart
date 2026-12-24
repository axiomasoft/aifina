import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:flutter_test/flutter_test.dart';

Map<String, Object?> _primaryDoc({
  required String docId,
  required String line1Id,
  required String line1Minor,
  required String line2Id,
  required String line2Minor,
  String currency = 'RUB',
  int minorExponent = 2,
  String qty1 = '100000000000',
  String qty2 = '100000000000',
  String rounding = 'HALF_UP',
}) {
  final m1 = BigInt.parse(line1Minor);
  final m2 = BigInt.parse(line2Minor);
  final total = (m1 + m2).toString();
  final p1 = (m1 * BigInt.from(1000000000)).toString();
  final p2 = (m2 * BigInt.from(1000000000)).toString();
  Map<String, Object?> money(String minor) => <String, Object?>{
        'minor': minor,
        'currency': currency,
      };
  Map<String, Object?> zeroVatTotals(String minor) => <String, Object?>{
        'net': money(minor),
        'vat': money('0'),
        'gross': money(minor),
      };
  return <String, Object?>{
    'header': <String, Object?>{
      'id': docId,
      'kind': 'UPD_503',
      'economic_date': '2026-04-15',
      'doc_signed_on': '2026-04-15',
      'edo_received_on': null,
      'accepted_on': null,
      'buyer_accept_code': null,
      'minor_exponent': minorExponent,
      'totals': zeroVatTotals(total),
    },
    'lines': <Object?>[
      <String, Object?>{
        'id': line1Id,
        'qty_scaled_11': qty1,
        'price_scaled_11': p1,
        'accepted_qty_scaled_11': null,
        'vat_rate': <String, Object?>{'num': 0, 'den': 100},
        'rounding': rounding,
        'totals': zeroVatTotals(line1Minor),
        'traces': const <Object?>[],
      },
      <String, Object?>{
        'id': line2Id,
        'qty_scaled_11': qty2,
        'price_scaled_11': p2,
        'accepted_qty_scaled_11': null,
        'vat_rate': <String, Object?>{'num': 0, 'den': 100},
        'rounding': rounding,
        'totals': zeroVatTotals(line2Minor),
        'traces': const <Object?>[],
      },
    ],
    'advance_invoices': const <Object?>[],
  };
}

CommandEnvelope _createEnv({
  required String orgId,
  required String cmdId,
  required String key,
  required Map<String, Object?> doc,
  int expectedVersion = 0,
}) =>
    CommandEnvelope(
      cmdId: cmdId,
      idempotencyKey: key,
      orgId: orgId,
      commandType: 'docs.create_primary',
      expectedVersion: expectedVersion,
      payloadJcs: jsonEncode(<String, Object?>{
        'directionId': 'dir_00000000000000000000000006',
        'document': doc,
        'renderData': const <String, Object?>{},
      }),
    );

void main() {
  const orgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
  const orgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8BB';
  const docAId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V80A';
  const docBId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V80B';
  const lineA1 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8A1';
  const lineA2 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8A2';
  const lineB1 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8B1';
  const lineB2 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8B2';

  test('routes_two_primary_docs_to_n13_endpoints_and_verifies_lines_by_id', () async {
    final store = <String, Map<String, Object?>>{};
    final requests = <({String method, String path, String? key, String? body})>[];

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        requests.add((
          method: method,
          path: uri.path,
          key: headers['Idempotency-Key'],
          body: bodyJson,
        ));
        if (method == 'POST' && uri.path == '/api/v1/docs/primary') {
          final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
          final doc = parsed['document']! as Map<String, Object?>;
          final id = (doc['header']! as Map<String, Object?>)['id']! as String;
          store[id] = doc;
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': id},
              'meta': <String, Object?>{
                'requestId': 'req_01',
                'cmdReceiptId': 'cmd_rcpt_$id',
                'idempotencyReplayed': false,
                'policyEpoch': 1,
                'nextCursor': null,
              },
            },
          );
        }
        if (method == 'GET' && uri.path.startsWith('/api/v1/docs/primary/')) {
          final id = Uri.decodeComponent(uri.pathSegments.last);
          final doc = store[id];
          if (doc == null) {
            return (
              statusCode: 404,
              body: <String, Object?>{
                'code': 'aifina.resource.not_found',
                'title': 'Not found',
                'detail': 'missing',
              },
            );
          }
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': doc,
              'meta': <String, Object?>{
                'requestId': 'req_get_$id',
                'idempotencyReplayed': false,
                'policyEpoch': 1,
              },
            },
          );
        }
        if (method == 'POST' && uri.path.endsWith('/post')) {
          final id = Uri.decodeComponent(uri.pathSegments[uri.pathSegments.length - 2]);
          final body = jsonDecode(bodyJson!) as Map<String, Object?>;
          expect(body.containsKey('docId'), isFalse);
          expect(body['expectedDraftRevision'], 1);
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{'docId': id, 'aggregateId': id, 'newVersion': 2},
              'meta': <String, Object?>{
                'requestId': 'req_post_$id',
                'cmdReceiptId': 'cmd_post_$id',
                'idempotencyReplayed': false,
                'policyEpoch': 1,
              },
            },
          );
        }
        throw StateError('Unexpected request: $method ${uri.path}');
      },
    );
    addTearDown(transport.dispose);

    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final docB = _primaryDoc(
      docId: docBId,
      line1Id: lineB1,
      line1Minor: '700',
      line2Id: lineB2,
      line2Minor: '900',
    );

    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    final recA = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(
        orgId: orgA,
        cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V80A',
        key: 'idem_create_doc_a_0001',
        doc: docA,
      ),
    );
    final recB = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(
        orgId: orgA,
        cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V80B',
        key: 'idem_create_doc_b_0001',
        doc: docB,
      ),
    );

    expect(recA.status, PrimaryDocHandoffStatus.confirmed);
    expect(recA.snapshot.gross.minorString, '34050');
    expect(recA.snapshot.lines.keys, unorderedEquals(<String>[lineA1, lineA2]));
    expect(recA.cmdReceiptId, 'cmd_rcpt_$docAId');

    expect(recB.status, PrimaryDocHandoffStatus.confirmed);
    expect(recB.snapshot.gross.minorString, '1600');
    expect(recB.snapshot.lines.keys, unorderedEquals(<String>[lineB1, lineB2]));
    expect(recB.cmdReceiptId, 'cmd_rcpt_$docBId');

    // Post route uses path docId and matches N13 backend contract.
    final postReceipt = await transport.dispatchCommand(
      CommandEnvelope(
        cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V80P',
        idempotencyKey: 'idem_post_doc_a_0001',
        orgId: orgA,
        commandType: 'docs.post_primary',
        payloadJcs: jsonEncode(<String, Object?>{
          'docId': docAId,
          'expectedDraftRevision': 1,
          'resources': <String, Object?>{
            lineA1: <String, Object?>{
              'scopeKind': 'STOCK_SKU',
              'warehouseId': 'whs_01',
              'itemVariantId': 'sku_01',
            },
            lineA2: <String, Object?>{
              'scopeKind': 'STOCK_SKU',
              'warehouseId': 'whs_01',
              'itemVariantId': 'sku_02',
            },
          },
        }),
      ),
    );
    expect(postReceipt.aggregateId, docAId);
    expect(postReceipt.newVersion, 2);
    expect(
      requests.map((r) => '${r.method} ${r.path}').toList(),
      <String>[
        'POST /api/v1/docs/primary',
        'GET /api/v1/docs/primary/$docAId',
        'POST /api/v1/docs/primary',
        'GET /api/v1/docs/primary/$docBId',
        'POST /api/v1/docs/primary/$docAId/post',
      ],
    );
  });

  test('o2_exact_money_values_scales_and_pre_send_rejections', () async {
    // 1. Validate decimal paste parser for O2 entries (no double).
    // Note: `grid_edit_session.dart:validatePasteRange` accepts ASCII '-' (Unicode U+2212
    // is normalized in `AxDataGrid`/`AfFormRenderer`, tested in `grid_cell_edit_test.dart`).
    final ok = validatePasteRange(
      '100\n100,00\n-1,25\n0',
      const <String>['r1', 'r2', 'r3', 'r4'],
      const <String>['amount'],
      'RUB',
    );
    expect(ok.ok, isTrue);
    expect(ok.normalizedCells, <String, String>{
      '/rows/r1/amount': '100',
      '/rows/r2/amount': '100.00',
      '/rows/r3/amount': '-1.25',
      '/rows/r4/amount': '0',
    });

    // Document current paste behavior for raw U+2212 (outside T15 transport scope).
    final rawUnicodeMinusPaste = validatePasteRange(
      '−1,25',
      const <String>['r3'],
      const <String>['amount'],
      'RUB',
    );
    expect(rawUnicodeMinusPaste.ok, isFalse);

    final extraDigit = validatePasteRange(
      '1,005',
      const <String>['r1'],
      const <String>['amount'],
      'RUB',
    );
    expect(extraDigit.ok, isFalse);

    final emptyRequired = validatePasteRange(
      '',
      const <String>['r1'],
      const <String>['amount'],
      'RUB',
    );
    expect(emptyRequired.ok, isFalse);

    // 2. Service field minor units: 100 kopecks = 1,00 RUB.
    expect(formatMoneyMinor('100', 'RUB'), '1,00 RUB');
    expect(formatMoneyMinor('10000', 'RUB'), '100,00 RUB');
    expect(formatMoneyMinor('-125', 'RUB'), '−1,25 RUB');

    // 3. Round-trip O2 values (100,00 RUB + −1,25 RUB correction) through N13 boundary.
    final stored = <String, Map<String, Object?>>{};
    int calls = 0;
    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        calls++;
        if (method == 'POST') {
          final doc = (jsonDecode(bodyJson!) as Map<String, Object?>)['document']!
              as Map<String, Object?>;
          final id = (doc['header']! as Map<String, Object?>)['id']! as String;
          stored[id] = doc;
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': id},
              'meta': <String, Object?>{'cmdReceiptId': 'cmd_o2_ok', 'idempotencyReplayed': false},
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': stored[docAId]!});
      },
    );
    addTearDown(transport.dispose);

    final o2Doc = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '-125',
    );
    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    final verified = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(
        orgId: orgA,
        cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8O2',
        key: 'idem_o2_roundtrip_001',
        doc: o2Doc,
      ),
    );
    expect(verified.status, PrimaryDocHandoffStatus.confirmed);
    expect(verified.snapshot.lines[lineA1]!.gross.minorString, '10000');
    expect(verified.snapshot.lines[lineA2]!.gross.minorString, '-125');
    expect(verified.snapshot.gross.minorString, '9875');
    expect(calls, 2);

    // 4. Negative pre-send validations: 0 additional network calls!
    final beforeBad = calls;
    final badScale = _primaryDoc(
      docId: 'doc_bad_scale',
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '0',
      currency: 'RUB',
      minorExponent: 3,
    );
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_bad1', key: 'idem_bad_1', doc: badScale),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.validation.money_scale_invalid'),
      ),
    );

    final dupLine = _primaryDoc(
      docId: 'doc_dup_line',
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA1,
      line2Minor: '100',
    );
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_bad2', key: 'idem_bad_2', doc: dupLine),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.detail, 'detail', contains('duplicate line id')),
      ),
    );

    final floatMoney = _primaryDoc(
      docId: 'doc_float',
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '0',
    );
    (((floatMoney['header']! as Map<String, Object?>)['totals']! as Map<String, Object?>)['gross']!
        as Map<String, Object?>)['minor'] = 10000.0;
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_bad3', key: 'idem_bad_3', doc: floatMoney),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.status, 'status', 422),
      ),
    );

    final mismatchTotal = _primaryDoc(
      docId: 'doc_bad_total',
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '500',
    );
    (((mismatchTotal['header']! as Map<String, Object?>)['totals']!
        as Map<String, Object?>)['gross']! as Map<String, Object?>)['minor'] = '10499';
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_bad4', key: 'idem_bad_4', doc: mismatchTotal),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.validation.money_scale_invalid'),
      ),
    );

    await expectLater(
      transport.dispatchCommand(
        CommandEnvelope(
          cmdId: 'cmd_bad_post',
          idempotencyKey: 'idem_bad_post',
          orgId: orgA,
          commandType: 'docs.post_primary',
          payloadJcs: jsonEncode(<String, Object?>{
            'docId': docAId,
            'expectedDraftRevision': 0,
            'resources': <String, Object?>{lineA1: <String, Object?>{'scopeKind': 'STOCK_SKU'}},
          }),
        ),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 422)),
    );

    expect(calls, beforeBad);
  });

  test('o20_unknown_outcome_survives_client_version_switch_and_blocks_second_command', () async {
    int writeCalls = 0;
    int readCalls = 0;
    bool serverCommitted = false;
    bool readUnavailable = true;
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          writeCalls++;
          serverCommitted = true;
          return (
            statusCode: 503,
            body: <String, Object?>{
              'code': 'axioma.storage.busy',
              'retryable': true,
              'detail': 'timeout after commit',
            },
          );
        }
        readCalls++;
        if (readUnavailable) {
          return (
            statusCode: 404,
            body: <String, Object?>{'code': 'aifina.resource.not_found', 'detail': 'not visible yet'},
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{'data': serverCommitted ? docA : <String, Object?>{}},
        );
      },
    );
    addTearDown(transport.dispose);

    final env = _createEnv(
      orgId: orgA,
      cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8O20',
      key: 'idem_o20_doc_a_001',
      doc: docA,
    );

    final oldGuard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    await expectLater(
      oldGuard.submitAndVerify(transport: transport, envelope: env),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    expect(writeCalls, 1);
    expect(oldGuard.hasPending(orgA, docAId), isTrue);

    // Export state and simulate switching client version (1.0.0 -> 1.1.0).
    final persisted = oldGuard.exportJson();
    expect(
      () => PrimaryDocHandoffGuard.fromJson(
        jsonEncode(<String, Object?>{'formatVersion': 'aifina.primary_handoff/v99'}),
        clientVersion: '1.1.0',
      ),
      throwsFormatException,
    );

    final upgradedGuard = PrimaryDocHandoffGuard.fromJson(persisted, clientVersion: '1.1.0');
    expect(upgradedGuard.recordFor(orgB, docAId), isNull); // Org isolation!

    // Second write BEFORE reconciliation MUST be rejected without hitting transport.
    await expectLater(
      upgradedGuard.submitAndVerify(transport: transport, envelope: env),
      throwsA(
        isA<ProblemDetails>().having(
          (p) => p.code,
          'code',
          'aifina.client.primary_doc_pending_outcome',
        ),
      ),
    );
    expect(writeCalls, 1);

    // 404 during reconcile does NOT release lock or trigger a second write.
    await expectLater(
      upgradedGuard.reconcile(transport: transport, orgId: orgA, docId: docAId),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 404)),
    );
    expect(upgradedGuard.hasPending(orgA, docAId), isTrue);
    expect(writeCalls, 1);

    // Once primary doc becomes readable, reconcile confirms exact rows/currency/total with 0 writes.
    readUnavailable = false;
    final reconciled = await upgradedGuard.reconcile(
      transport: transport,
      orgId: orgA,
      docId: docAId,
    );
    expect(reconciled.status, PrimaryDocHandoffStatus.confirmed);
    expect(reconciled.originClientVersion, '1.0.0');
    expect(reconciled.reconciledByClientVersion, '1.1.0');
    expect(reconciled.snapshot.gross.minorString, '34050');
    expect(reconciled.snapshot.currency, 'RUB');
    expect(writeCalls, 1);
    expect(readCalls, 2);
  });

  test('mismatch_halts_new_writes_for_org_without_leaking_to_other_org', () async {
    int writeCalls = 0;
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final tamperedReadBack = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24000',
    );

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          writeCalls++;
          final doc = (jsonDecode(bodyJson!) as Map<String, Object?>)['document']!
              as Map<String, Object?>;
          final id = (doc['header']! as Map<String, Object?>)['id']! as String;
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': id},
              'meta': <String, Object?>{'cmdReceiptId': 'cmd_rcpt_mismatch', 'idempotencyReplayed': false},
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': tamperedReadBack});
      },
    );
    addTearDown(transport.dispose);

    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    final res = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(
        orgId: orgA,
        cmdId: 'cmd_mismatch_a',
        key: 'idem_mismatch_a',
        doc: docA,
      ),
    );
    expect(res.status, PrimaryDocHandoffStatus.mismatchHalted);
    expect(res.mismatches, isNotEmpty);
    expect(guard.writesHaltedForOrg(orgA), isTrue);
    expect(guard.writesHaltedForOrg(orgB), isFalse);

    // Further writes in orgA are halted (0 network calls).
    final before = writeCalls;
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(
          orgId: orgA,
          cmdId: 'cmd_blocked_after_mismatch',
          key: 'idem_blocked_after_mismatch',
          doc: _primaryDoc(
            docId: docBId,
            line1Id: lineB1,
            line1Minor: '700',
            line2Id: lineB2,
            line2Minor: '900',
          ),
        ),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.client.primary_doc_write_halted'),
      ),
    );
    expect(writeCalls, before);

    // orgB is isolated from orgA's halt state.
    expect(guard.isHaltedFor(orgB, docBId), isFalse);
  });

  test('definitive_422_releases_for_new_key_and_403_keeps_pending_without_leak', () async {
    int mode = 422;
    int writes = 0;
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final docAFixed = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24100',
    );

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          writes++;
          if (mode == 422) {
            return (
              statusCode: 422,
              body: <String, Object?>{
                'code': 'aifina.validation.invalid_payload',
                'retryable': false,
                'detail': 'bad period',
              },
            );
          }
          if (mode == 403) {
            return (
              statusCode: 403,
              body: <String, Object?>{
                'code': 'aifina.auth.permission_denied',
                'retryable': false,
                'detail': 'revoked',
              },
            );
          }
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': docAId},
              'meta': <String, Object?>{'cmdReceiptId': 'cmd_fixed_ok', 'idempotencyReplayed': false},
            },
          );
        }
        if (mode == 403) {
          return (
            statusCode: 403,
            body: <String, Object?>{'code': 'aifina.auth.permission_denied', 'detail': 'revoked'},
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': docAFixed});
      },
    );
    addTearDown(transport.dispose);

    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_422', key: 'idem_422', doc: docA),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 422)),
    );
    expect(guard.recordFor(orgA, docAId)?.status, PrimaryDocHandoffStatus.definitivelyRejected);

    // Reusing the SAME key with a DIFFERENT payload after 422 is rejected client-side.
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_422_reuse', key: 'idem_422', doc: docAFixed),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.idempotency.payload_mismatch'),
      ),
    );
    expect(writes, 1);

    // New key with fixed payload hits server; if 403 occurs, stays pendingUnknown.
    mode = 403;
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_403', key: 'idem_403', doc: docAFixed),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
    expect(guard.hasPending(orgA, docAId), isTrue);
    expect(guard.recordFor(orgB, docAId), isNull);

    // Reconcile under revoked role also fails 403 without clearing pending or writing.
    final writesBefore403Read = writes;
    await expectLater(
      guard.reconcile(transport: transport, orgId: orgA, docId: docAId),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 403)),
    );
    expect(guard.hasPending(orgA, docAId), isTrue);
    expect(writes, writesBefore403Read);

    // After role restored, read-only reconcile completes without a second write.
    mode = 200;
    final done = await guard.reconcile(transport: transport, orgId: orgA, docId: docAId);
    expect(done.status, PrimaryDocHandoffStatus.confirmed);
    expect(writes, writesBefore403Read);
  });

  test('compatibility_legacy_flat_receipt_and_raw_primary_doc_on_same_client', () async {
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final paths = <String>[];
    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        paths.add('$method ${uri.path}');
        if (uri.path == '/api/v1/docs/primary' && method == 'POST') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'cmdReceiptId': 'cmd_legacy_flat',
              'aggregateId': docAId,
              'newVersion': 1,
              'idempotencyReplayed': false,
              'committedAtUtcMs': 1796550000000,
            },
          );
        }
        if (uri.path == '/api/v1/docs/primary/$docAId' && method == 'GET') {
          return (statusCode: 200, body: docA);
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'cmdReceiptId': 'cmd_other',
            'aggregateId': 'doc_other',
            'newVersion': 1,
            'idempotencyReplayed': false,
            'committedAtUtcMs': 1796550000000,
          },
        );
      },
    );
    addTearDown(transport.dispose);

    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');
    final rec = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_legacy', key: 'idem_legacy', doc: docA),
    );
    expect(rec.status, PrimaryDocHandoffStatus.confirmed);
    expect(rec.cmdReceiptId, 'cmd_legacy_flat');
    expect(rec.confirmedVersion, 1);

    // Non-primary commands keep the existing legacy route unchanged.
    await transport.dispatchCommand(
      const CommandEnvelope(
        cmdId: 'cmd_other',
        idempotencyKey: 'idem_other',
        orgId: orgA,
        commandType: 'ledger.post_manual_memo',
        payloadJcs: '{}',
      ),
    );
    expect(paths, <String>[
      'POST /api/v1/docs/primary',
      'GET /api/v1/docs/primary/$docAId',
      'POST /api/v1/commands/ledger.post_manual_memo',
    ]);
  });

  test('frb_native_transport_validates_primary_doc_and_halts_on_wrong_aggregate_id', () async {
    final fake = _FakePrimaryInvoker();
    final transport = FrbNativeTransport(fake);
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0');

    // Wrong aggregateId from host MUST halt new writes immediately.
    fake.overrideAggregateId = docBId;
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_nat_bad', key: 'idem_nat_bad', doc: docA),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.client.primary_doc_mismatch'),
      ),
    );
    expect(guard.writesHaltedForOrg(orgA), isTrue);
    expect(guard.recordFor(orgA, docAId)?.status, PrimaryDocHandoffStatus.mismatchHalted);
  });
}

final class _FakePrimaryInvoker implements NativeRustBridgeInvoker {
  String overrideAggregateId = '';

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async =>
      <String, Object?>{
        'cmdReceiptId': 'cmd_native_rcpt',
        'aggregateId': overrideAggregateId,
        'newVersion': 1,
        'idempotencyReplayed': false,
        'committedAtUtcMs': 1796550000000,
      };

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async =>
      throw UnimplementedError();

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List(0);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async =>
      throw UnimplementedError();

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async =>
      <String, Object?>{'drainedCleanly': true, 'openSqliteConnections': 0};

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async =>
      <String, Object?>{'drainedCleanly': true, 'openSqliteConnections': 0};
}
