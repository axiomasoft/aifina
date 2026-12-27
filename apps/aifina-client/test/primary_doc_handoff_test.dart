import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';

String _canonicalJcs(Object? value) {
  Object? order(Object? v) {
    if (v is List<Object?>) return v.map(order).toList();
    if (v is! Map<String, Object?>) return v;
    return <String, Object?>{
      for (final k in v.keys.toList()..sort()) k: order(v[k]),
    };
  }

  return jsonEncode(order(value));
}

String _independentRequestDigest(
  String commandType,
  String orgId,
  String idempotencyKey,
  Map<String, Object?> payload,
) {
  final bodyJcs = _canonicalJcs(payload);
  final tupleJcs = jsonEncode(<String>[commandType, orgId, idempotencyKey, bodyJcs]);
  return sha256.convert(utf8.encode(tupleJcs)).toString();
}

String _independentIntentDigest(Map<String, Object?> payload) {
  final bodyJcs = _canonicalJcs(payload);
  return 'sha256:${sha256.convert(utf8.encode(bodyJcs))}';
}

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
  String? price1,
  String? price2,
  String economicDate = '2026-04-15',
  String docSignedOn = '2026-04-15',
  String? edoReceivedOn,
  String? acceptedOn,
  String? buyerAcceptCode,
  String rounding = 'HALF_UP',
  List<Map<String, Object?>> traces1 = const <Map<String, Object?>>[],
  List<Map<String, Object?>> advanceInvoices = const <Map<String, Object?>>[],
}) {
  final m1 = BigInt.parse(line1Minor);
  final m2 = BigInt.parse(line2Minor);
  final total = (m1 + m2).toString();
  final q1 = BigInt.parse(qty1);
  final q2 = BigInt.parse(qty2);
  // Match `scaled_qty_price.rs:129`: unit price is non-negative; signed corrections use negative qty.
  final p1 = price1 ?? (m1.abs() * BigInt.from(1000000000) ~/ q1.abs()).toString();
  final p2 = price2 ?? (m2.abs() * BigInt.from(1000000000) ~/ q2.abs()).toString();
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
      'economic_date': economicDate,
      'doc_signed_on': docSignedOn,
      'edo_received_on': edoReceivedOn,
      'accepted_on': acceptedOn,
      'buyer_accept_code': buyerAcceptCode,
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
        'traces': traces1,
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
    'advance_invoices': advanceInvoices,
  };
}

Map<String, Object?> _createPayload(Map<String, Object?> doc) => <String, Object?>{
      'directionId': 'dir_00000000000000000000000006',
      'document': doc,
      'renderData': const <String, Object?>{},
    };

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
      payloadJcs: jsonEncode(_createPayload(doc)),
    );

void main() {
  const orgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8AA';
  const orgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8BB';
  const actorA = 'usr_01J9Z8K4M2N6P8Q0R2S4T6V801';
  const actorB = 'usr_01J9Z8K4M2N6P8Q0R2S4T6V802';
  const docAId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V80A';
  const docBId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V80B';
  const lineA1 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8A1';
  const lineA2 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8A2';
  const lineB1 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8B1';
  const lineB2 = 'lin_01J9Z8K4M2N6P8Q0R2S4T6V8B2';

  const scopeOrgAActorA = PrimaryDocHandoffScope(
    profile: 'cloud-pg',
    databaseId: 'db_main_01',
    orgId: orgA,
    actorId: actorA,
  );
  const scopeOrgBActorA = PrimaryDocHandoffScope(
    profile: 'cloud-pg',
    databaseId: 'db_main_01',
    orgId: orgB,
    actorId: actorA,
  );
  const scopeOrgAActorB = PrimaryDocHandoffScope(
    profile: 'cloud-pg',
    databaseId: 'db_main_01',
    orgId: orgA,
    actorId: actorB,
  );
  const scopeOrgADb2 = PrimaryDocHandoffScope(
    profile: 'cloud-pg',
    databaseId: 'db_main_02',
    orgId: orgA,
    actorId: actorA,
  );

  test('T15-01: direct dispatchCommand and persona postDraft obey halt and pending guards', () async {
    int sends = 0;
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final tamperedDocA = Map<String, Object?>.from(docA)
      ..['lines'] = <Object?>[(docA['lines']! as List<Object?>).first];

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          sends++;
          final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
          final key = headers['Idempotency-Key']!;
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{
                'aggregateId': docAId,
                'orgId': orgA,
                'requestDigest': _independentRequestDigest('docs.create_primary', orgA, key, parsed),
              },
              'meta': <String, Object?>{
                'cmdReceiptId': 'cmd_rcpt_halt_1',
                'idempotencyReplayed': false,
              },
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': tamperedDocA});
      },
    );
    addTearDown(transport.dispose);

    // Separate guard instance simulates a caller that submits via PrimaryDocHandoffGuard
    // and then another component calls transport.dispatchCommand directly.
    final guard = PrimaryDocHandoffGuard(clientVersion: '1.0.0', scope: scopeOrgAActorA);
    final res = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_halt_1', key: 'idem_halt_000001', doc: docA),
    );
    expect(res.status, PrimaryDocHandoffStatus.mismatchHalted);
    expect(guard.writesHaltedForOrg(orgA), isTrue);
    expect(transport.handoffGuard.writesHaltedForOrg(orgA), isTrue);
    expect(sends, 1);

    // Direct HttpWsTransport.dispatchCommand MUST be blocked (0 additional sends).
    await expectLater(
      transport.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_direct_bypass', key: 'idem_direct_0002', doc: docA),
      ),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.client.primary_doc_write_halted'),
      ),
    );
    expect(sends, 1);

    // HttpPersonaTransport.postDraft MUST also be blocked (0 additional sends).
    final persona = HttpPersonaTransport(transport);
    await expectLater(
      persona.postDraft(<String, Object?>{
        'cmdId': 'cmd_persona_bypass',
        'orgId': orgA,
        'id': docAId,
        'revision': 1,
        'idempotencyKey': 'idem_persona_003',
        'resources': <String, Object?>{
          lineA1: <String, Object?>{'scopeKind': 'STOCK_SKU'},
        },
      }),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.client.primary_doc_write_halted'),
      ),
    );
    expect(sends, 1);

    // Same guard on FrbNativeTransport blocks direct dispatchCommand after mismatch or 503 pending.
    final fakeNative = _FakePrimaryInvoker();
    final nativeTransport = FrbNativeTransport(fakeNative, scope: scopeOrgAActorA);
    fakeNative.nextError = const ProblemDetails(
      type: 'urn:aifina:problem:busy',
      code: 'axioma.storage.busy',
      status: 503,
      title: 'Busy',
      detail: 'timeout after commit',
      retryable: true,
    );
    await expectLater(
      nativeTransport.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_nat_503', key: 'idem_nat_503_001', doc: docA),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    expect(fakeNative.dispatchCalls, 1);
    expect(nativeTransport.handoffGuard.hasPending(orgA, docAId), isTrue);

    await expectLater(
      nativeTransport.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_nat_retry', key: 'idem_nat_503_002', doc: docA),
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_pending_outcome'),
      ),
    );
    expect(fakeNative.dispatchCalls, 1);
  });

  test('T15-02: reconcile refuses unproven GET, 422, bare CREATE 201, wrong version, and date drift', () async {
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
      economicDate: '2026-04-15',
    );
    final driftedDateDoc = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
      economicDate: '2026-04-16',
    );

    // 1. Altered economic_date MUST be detected by compareWithReadBack.
    final snap = PrimaryDocSnapshot.fromCreateEnvelope(
      _createEnv(orgId: orgA, cmdId: 'cmd_date', key: 'idem_date_000001', doc: docA),
    );
    expect(
      snap.compareWithReadBack(driftedDateDoc),
      contains(contains('header.economic_date mismatch')),
    );

    // 2. 503 + restored state + matching bare GET MUST stay pendingUnknown (never confirmed).
    int postCalls = 0;
    final store503 = InMemoryPrimaryDocHandoffStore();
    final t503 = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      handoffGuard: PrimaryDocHandoffGuard(
        clientVersion: '1.0.0',
        scope: scopeOrgAActorA,
        store: store503,
      ),
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          postCalls++;
          return (
            statusCode: 503,
            body: <String, Object?>{'code': 'axioma.storage.busy', 'retryable': true, 'detail': 'lost'},
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': docA});
      },
    );
    addTearDown(t503.dispose);
    await expectLater(
      t503.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_503_unproven', key: 'idem_503_0000001', doc: docA),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    final restored = PrimaryDocHandoffGuard(
      clientVersion: '1.1.0',
      scope: scopeOrgAActorA,
      store: store503,
    );
    final unproven = await restored.reconcile(transport: t503, orgId: orgA, docId: docAId);
    expect(unproven.status, PrimaryDocHandoffStatus.pendingUnknown);
    expect(unproven.cmdReceiptId, isNull);
    expect(unproven.confirmedVersion, isNull);
    expect(unproven.lastErrorCode, 'aifina.client.primary_doc_unproven_outcome');
    expect(postCalls, 1);

    // 3. Definitive 422 + matching GET MUST NEVER become confirmed.
    final t422 = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          return (
            statusCode: 422,
            body: <String, Object?>{
              'code': 'aifina.validation.invalid_payload',
              'retryable': false,
              'detail': 'bad period',
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': docA});
      },
    );
    addTearDown(t422.dispose);
    await expectLater(
      t422.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_422_no_confirm', key: 'idem_422_0000001', doc: docA),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 422)),
    );
    await expectLater(
      t422.handoffGuard.reconcile(transport: t422, orgId: orgA, docId: docAId),
      throwsA(
        isA<ProblemDetails>().having((p) => p.code, 'code', 'aifina.client.primary_doc_rejected'),
      ),
    );
    expect(
      t422.handoffGuard.recordFor(orgA, docAId)?.status,
      PrimaryDocHandoffStatus.definitivelyRejected,
    );

    // 4. Current bare HTTP CREATE 201 (`{ data: { aggregateId }, meta: { cmdReceiptId } }`)
    // has no version/orgId/requestDigest -> keeps pendingUnknown with cmdReceiptId, no fake version.
    final tBareCreate = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': docAId},
              'meta': <String, Object?>{
                'requestId': 'req_01',
                'cmdReceiptId': 'cmd_bare_create_1',
                'idempotencyReplayed': false,
                'policyEpoch': 1,
                'nextCursor': null,
              },
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': docA});
      },
    );
    addTearDown(tBareCreate.dispose);
    final bareRec = await tBareCreate.handoffGuard.submitAndVerify(
      transport: tBareCreate,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_bare_1', key: 'idem_bare_000001', doc: docA),
    );
    expect(bareRec.status, PrimaryDocHandoffStatus.pendingUnknown);
    expect(bareRec.cmdReceiptId, 'cmd_bare_create_1');
    expect(bareRec.confirmedVersion, isNull);
    expect(bareRec.lastErrorCode, 'aifina.client.primary_doc_binding_incomplete');

    // 5. Legacy flat receipt returning version 1 when expectedVersion is 7 -> mismatchHalted.
    final tWrongVer = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'cmdReceiptId': 'cmd_ver_1',
              'aggregateId': docAId,
              'newVersion': 1,
              'idempotencyReplayed': false,
              'committedAtUtcMs': 1796550000000,
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': docA});
      },
    );
    addTearDown(tWrongVer.dispose);
    final wrongVerRec = await tWrongVer.handoffGuard.submitAndVerify(
      transport: tWrongVer,
      envelope: _createEnv(
        orgId: orgA,
        cmdId: 'cmd_ver7',
        key: 'idem_ver7_000001',
        doc: docA,
        expectedVersion: 7,
      ),
    );
    expect(wrongVerRec.status, PrimaryDocHandoffStatus.mismatchHalted);
    expect(wrongVerRec.mismatches, contains(contains('newVersion 1 != 7')));
    expect(tWrongVer.handoffGuard.writesHaltedForOrg(orgA), isTrue);
  });

  test('T15-03: late async GET (success and failure) never clears newer pending attempt', () async {
    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final docB = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24100',
    );
    int writes = 0;
    final delayedSuccessGet = Completer<({int statusCode, Map<String, Object?> body})>();
    final delayedFailGet = Completer<({int statusCode, Map<String, Object?> body})>();
    int getCall = 0;

    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        if (method == 'POST') {
          writes++;
          final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
          final key = headers['Idempotency-Key']!;
          if (writes == 1) {
            return (
              statusCode: 201,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'aggregateId': docAId,
                  'orgId': orgA,
                  'requestDigest': _independentRequestDigest('docs.create_primary', orgA, key, parsed),
                },
                'meta': <String, Object?>{'cmdReceiptId': 'cmd_first_ok', 'idempotencyReplayed': false},
              },
            );
          }
          return (
            statusCode: 503,
            body: <String, Object?>{'code': 'axioma.storage.busy', 'retryable': true, 'detail': 'lost'},
          );
        }
        getCall++;
        if (getCall == 1) return (statusCode: 200, body: <String, Object?>{'data': docA});
        if (getCall == 2) return delayedSuccessGet.future;
        return delayedFailGet.future;
      },
    );
    addTearDown(transport.dispose);

    final guard = transport.handoffGuard;
    final first = await guard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_1', key: 'idem_stale_00001', doc: docA),
    );
    expect(first.status, PrimaryDocHandoffStatus.confirmed);

    // Start two slow GETs for attempt #1.
    final staleOkFuture = guard.reconcile(transport: transport, orgId: orgA, docId: docAId);
    final staleFailFuture = guard.reconcile(transport: transport, orgId: orgA, docId: docAId);

    // Attempt #2 starts and fails with 503 -> pendingUnknown.
    await expectLater(
      guard.submitAndVerify(
        transport: transport,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_2', key: 'idem_stale_00002', doc: docB),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    expect(writes, 2);
    expect(guard.hasPending(orgA, docAId), isTrue);

    // Late success GET from attempt #1 finishes.
    delayedSuccessGet.complete((statusCode: 200, body: <String, Object?>{'data': docA}));
    await staleOkFuture;
    expect(guard.hasPending(orgA, docAId), isTrue);
    expect(guard.recordFor(orgA, docAId)?.cmdId, 'cmd_2');

    // Late failure GET from attempt #1 finishes.
    delayedFailGet.complete((
      statusCode: 403,
      body: <String, Object?>{'code': 'aifina.auth.permission_denied', 'detail': 'stale 403'},
    ));
    await expectLater(staleFailFuture, throwsA(isA<ProblemDetails>()));
    expect(guard.hasPending(orgA, docAId), isTrue);
    expect(guard.recordFor(orgA, docAId)?.cmdId, 'cmd_2');
    expect(guard.recordFor(orgA, docAId)?.lastErrorCode, 'axioma.storage.busy');

    // Retry of attempt #2 MUST be blocked (no 3rd send).
    await expectLater(
      transport.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_2_retry', key: 'idem_stale_00003', doc: docB),
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_pending_outcome'),
      ),
    );
    expect(writes, 2);
  });

  test('T15-04: O2 uses Rust-compliant negative qty correction and accepts Unicode minus in TSV paste', () async {
    // 1. TSV paste accepts 100, 100,00, Unicode minus −1,25, ASCII -1,25, and 0; rejects empty & 1,005.
    final ok = validatePasteRange(
      '100\n100,00\n\u22121,25\n0',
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
    expect(
      validatePasteRange('1,005', const <String>['r1'], const <String>['amount'], 'RUB').ok,
      isFalse,
    );
    expect(
      validatePasteRange('', const <String>['r1'], const <String>['amount'], 'RUB').ok,
      isFalse,
    );
    expect(formatMoneyMinor('100', 'RUB'), '1,00 RUB');
    expect(formatMoneyMinor('10000', 'RUB'), '100,00 RUB');
    expect(formatMoneyMinor('-125', 'RUB'), '\u22121,25 RUB');

    // 2. Client rejects negative unit price (matching `scaled_qty_price.rs:129`).
    final negPriceDoc = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '-125',
      qty2: '100000000000',
      price2: '-125000000000',
    );
    final store = <String, Map<String, Object?>>{};
    int sends = 0;
    final transport = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      scope: scopeOrgAActorA,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        sends++;
        if (method == 'POST') {
          final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
          final key = headers['Idempotency-Key']!;
          final doc = parsed['document']! as Map<String, Object?>;
          store[docAId] = doc;
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{
                'aggregateId': docAId,
                'orgId': orgA,
                'requestDigest': _independentRequestDigest('docs.create_primary', orgA, key, parsed),
              },
              'meta': <String, Object?>{'cmdReceiptId': 'cmd_o2_rcpt_1', 'idempotencyReplayed': false},
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'data': store[docAId]!});
      },
    );
    addTearDown(transport.dispose);

    await expectLater(
      transport.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_neg_price', key: 'idem_neg_price_1', doc: negPriceDoc),
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.status, 'status', 422)
            .having((p) => p.detail, 'detail', contains('price_scaled_11')),
      ),
    );
    expect(sends, 0);

    // 3. Valid correction uses qty_scaled_11 = -100000000000, price_scaled_11 = 125000000000 -> -125 minor.
    final validO2Doc = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      qty1: '100000000000',
      price1: '10000000000000',
      line2Id: lineA2,
      line2Minor: '-125',
      qty2: '-100000000000',
      price2: '125000000000',
    );
    final confirmed = await transport.handoffGuard.submitAndVerify(
      transport: transport,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_o2_ok', key: 'idem_o2_ok_00001', doc: validO2Doc),
    );
    expect(confirmed.status, PrimaryDocHandoffStatus.confirmed);
    expect(confirmed.snapshot?.lines[lineA1]?.gross.minorString, '10000');
    expect(confirmed.snapshot?.lines[lineA2]?.qtyScaled11, '-100000000000');
    expect(confirmed.snapshot?.lines[lineA2]?.priceScaled11, '125000000000');
    expect(confirmed.snapshot?.lines[lineA2]?.gross.minorString, '-125');
    expect(confirmed.snapshot?.gross.minorString, '9875');
    expect(sends, 2);
  });

  test('T15-05: PostBinding verifies aggregateId, orgId, revision, and requestDigest', () async {
    const resources = <String, Object?>{
      lineA1: <String, Object?>{
        'scopeKind': 'STOCK_SKU',
        'warehouseId': 'whs_01',
        'itemVariantId': 'sku_01',
      },
    };
    const postKey = 'idem_post_binding_1';
    final postBody = <String, Object?>{
      'docId': docAId,
      'expectedDraftRevision': 1,
      'resources': resources,
    };
    final validDigest = _independentRequestDigest('docs.post_primary', orgA, postKey, postBody);

    Map<String, Object?> nextPostData = <String, Object?>{
      'aggregateId': docAId,
      'orgId': orgA,
      'revision': 1,
      'requestDigest': validDigest,
    };

    HttpWsTransport makeTransport() => HttpWsTransport(
          baseUri: Uri.parse('https://cloud.aifina.local'),
          scope: scopeOrgAActorA,
          httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
            final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
            expect(parsed.containsKey('docId'), isFalse);
            expect(parsed['expectedDraftRevision'], 1);
            return (
              statusCode: 200,
              body: <String, Object?>{
                'data': nextPostData,
                'meta': <String, Object?>{
                  'cmdReceiptId': 'cmd_post_rcpt_1',
                  'idempotencyReplayed': false,
                },
              },
            );
          },
        );

    final postEnv = CommandEnvelope(
      cmdId: 'cmd_post_1',
      idempotencyKey: postKey,
      orgId: orgA,
      commandType: 'docs.post_primary',
      payloadJcs: jsonEncode(postBody),
    );

    // Valid PostBinding preserves revision=1 (never collapsed to 0).
    final tOk = makeTransport();
    addTearDown(tOk.dispose);
    final receipt = await tOk.dispatchCommand(postEnv);
    expect(receipt.aggregateId, docAId);
    expect(receipt.newVersion, 1);
    expect(tOk.handoffGuard.recordFor(orgA, docAId)?.status, PrimaryDocHandoffStatus.confirmed);
    expect(tOk.handoffGuard.recordFor(orgA, docAId)?.confirmedVersion, 1);

    // Foreign orgId in PostBinding halts writes.
    nextPostData = <String, Object?>{
      'aggregateId': docAId,
      'orgId': orgB,
      'revision': 1,
      'requestDigest': validDigest,
    };
    final tForeignOrg = makeTransport();
    addTearDown(tForeignOrg.dispose);
    await expectLater(
      tForeignOrg.dispatchCommand(postEnv),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_mismatch')
            .having((p) => p.detail, 'detail', contains('orgId')),
      ),
    );
    expect(tForeignOrg.handoffGuard.writesHaltedForOrg(orgA), isTrue);

    // Wrong revision in PostBinding halts writes.
    nextPostData = <String, Object?>{
      'aggregateId': docAId,
      'orgId': orgA,
      'revision': 2,
      'requestDigest': validDigest,
    };
    final tWrongRev = makeTransport();
    addTearDown(tWrongRev.dispose);
    await expectLater(
      tWrongRev.dispatchCommand(postEnv),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_mismatch')
            .having((p) => p.detail, 'detail', contains('revision')),
      ),
    );
    expect(tWrongRev.handoffGuard.writesHaltedForOrg(orgA), isTrue);

    // Wrong requestDigest in PostBinding halts writes.
    nextPostData = <String, Object?>{
      'aggregateId': docAId,
      'orgId': orgA,
      'revision': 1,
      'requestDigest': '0' * 64,
    };
    final tWrongDigest = makeTransport();
    addTearDown(tWrongDigest.dispose);
    await expectLater(
      tWrongDigest.dispatchCommand(postEnv),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_mismatch')
            .having((p) => p.detail, 'detail', contains('requestDigest')),
      ),
    );
    expect(tWrongDigest.handoffGuard.writesHaltedForOrg(orgA), isTrue);
  });

  test('T15-06: file persistence and (profile, database, org, actor) isolation across restart', () async {
    final tmpDir = Directory.systemTemp.createTempSync('aifina_t15_store_');
    addTearDown(() => tmpDir.deleteSync(recursive: true));
    final file = File('${tmpDir.path}/handoff.json');
    final store = FilePrimaryDocHandoffStore(file);

    final docA = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    int writes = 0;
    final guard1 = PrimaryDocHandoffGuard(
      clientVersion: '1.0.0',
      scope: scopeOrgAActorA,
      store: store,
    );
    final t1 = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      handoffGuard: guard1,
      httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
        writes++;
        return (
          statusCode: 503,
          body: <String, Object?>{'code': 'axioma.storage.busy', 'retryable': true, 'detail': 'lost'},
        );
      },
    );
    addTearDown(t1.dispose);

    // Cross-org command rejected before network when scope is bound to orgA.
    await expectLater(
      t1.dispatchCommand(
        _createEnv(orgId: orgB, cmdId: 'cmd_cross_org', key: 'idem_cross_org_1', doc: docA),
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.status, 'status', 403)
            .having((p) => p.code, 'code', 'aifina.auth.org_mismatch'),
      ),
    );
    expect(writes, 0);

    // Real 503 persists pending record atomically to disk before response loss.
    await expectLater(
      t1.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_persist_1', key: 'idem_persist_001', doc: docA),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    expect(writes, 1);
    expect(file.existsSync(), isTrue);

    // Reopen fresh instance on version 1.1.0 from disk.
    final reopened = PrimaryDocHandoffGuard(
      clientVersion: '1.1.0',
      scope: scopeOrgAActorA,
      store: FilePrimaryDocHandoffStore(file),
    );
    expect(reopened.hasPending(orgA, docAId), isTrue);
    expect(reopened.recordFor(orgA, docAId)?.originClientVersion, '1.0.0');

    // No leakage across org, actor, or databaseId.
    expect(reopened.recordFor(orgB, docAId, scope: scopeOrgBActorA), isNull);
    expect(reopened.recordFor(orgA, docAId, scope: scopeOrgAActorB), isNull);
    expect(reopened.recordFor(orgA, docAId, scope: scopeOrgADb2), isNull);

    // Incompatible future format throws FormatException and leaves persisted file intact.
    final savedBytes = file.readAsStringSync();
    expect(
      () => PrimaryDocHandoffGuard.fromJson(
        jsonEncode(<String, Object?>{'formatVersion': 'aifina.primary_handoff/v99'}),
        clientVersion: '1.1.0',
      ),
      throwsFormatException,
    );
    expect(file.readAsStringSync(), savedBytes);
  });

  test('T15-07: O7 -> O20 two docs, b2-in-A rejected, restart recovery via B38 proof, 1 effect, rollback', () async {
    final tmpDir = Directory.systemTemp.createTempSync('aifina_t15_o20_');
    addTearDown(() => tmpDir.deleteSync(recursive: true));
    final file = File('${tmpDir.path}/o20_handoff.json');

    final serverDocs = <String, Map<String, Object?>>{};
    final serverReceipts = <String, String>{};
    int businessEffectsA = 0;
    int writeCalls = 0;
    bool dropNextCreateResponse = false;

    final docAInitial = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24000',
    );
    final docBInitial = _primaryDoc(
      docId: docBId,
      line1Id: lineB1,
      line1Minor: '700',
      line2Id: lineB2,
      line2Minor: '800',
    );
    final docAUpdated = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineA2,
      line2Minor: '24050',
    );
    final docBUpdated = _primaryDoc(
      docId: docBId,
      line1Id: lineB1,
      line1Minor: '700',
      line2Id: lineB2,
      line2Minor: '900',
    );

    HttpWsTransport makeServerTransport(PrimaryDocHandoffGuard guard) => HttpWsTransport(
          baseUri: Uri.parse('https://cloud.aifina.local'),
          handoffGuard: guard,
          httpExecutor: ({required method, required uri, required headers, bodyJson}) async {
            if (method == 'POST' && uri.path == '/api/v1/docs/primary') {
              writeCalls++;
              final parsed = jsonDecode(bodyJson!) as Map<String, Object?>;
              final key = headers['Idempotency-Key']!;
              final doc = parsed['document']! as Map<String, Object?>;
              final id = (doc['header']! as Map<String, Object?>)['id']! as String;
              // Simulate server rejecting foreign line b2 inside doc A.
              final lineIds = (doc['lines']! as List<Object?>)
                  .map((l) => (l! as Map<String, Object?>)['id']! as String)
                  .toSet();
              if (id == docAId && lineIds.contains(lineB2)) {
                return (
                  statusCode: 422,
                  body: <String, Object?>{
                    'code': 'aifina.validation.invalid_payload',
                    'retryable': false,
                    'detail': 'line $lineB2 belongs to another document',
                  },
                );
              }
              if (!serverReceipts.containsKey(key)) {
                serverDocs[id] = doc;
                serverReceipts[key] = 'cmd_rcpt_$key';
                if (id == docAId) businessEffectsA++;
              }
              if (dropNextCreateResponse) {
                dropNextCreateResponse = false;
                return (
                  statusCode: 503,
                  body: <String, Object?>{
                    'code': 'axioma.storage.busy',
                    'retryable': true,
                    'detail': 'response lost after commit',
                  },
                );
              }
              return (
                statusCode: 201,
                body: <String, Object?>{
                  'data': <String, Object?>{
                    'aggregateId': id,
                    'orgId': orgA,
                    'requestDigest': _independentRequestDigest('docs.create_primary', orgA, key, parsed),
                  },
                  'meta': <String, Object?>{
                    'cmdReceiptId': serverReceipts[key],
                    'idempotencyReplayed': false,
                  },
                },
              );
            }
            if (method == 'GET' && uri.path.startsWith('/api/v1/docs/primary/')) {
              final id = Uri.decodeComponent(uri.pathSegments.last);
              final doc = serverDocs[id];
              if (doc == null) {
                return (statusCode: 404, body: <String, Object?>{'code': 'aifina.resource.not_found'});
              }
              return (statusCode: 200, body: <String, Object?>{'data': doc});
            }
            return (
              statusCode: 200,
              body: <String, Object?>{
                'cmdReceiptId': 'cmd_legacy_other',
                'aggregateId': 'doc_other',
                'newVersion': 1,
                'idempotencyReplayed': false,
                'committedAtUtcMs': 1796550000000,
              },
            );
          },
        );

    final g1 = PrimaryDocHandoffGuard(
      clientVersion: '1.0.0',
      scope: scopeOrgAActorA,
      store: FilePrimaryDocHandoffStore(file),
    );
    final t1 = makeServerTransport(g1);
    addTearDown(t1.dispose);

    // Initial O7 state: A=34000, B=1500.
    expect(
      (await g1.submitAndVerify(
        transport: t1,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_a0', key: 'idem_a_init_0001', doc: docAInitial),
      ))
          .snapshot
          ?.gross
          .minorString,
      '34000',
    );
    expect(
      (await g1.submitAndVerify(
        transport: t1,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_b0', key: 'idem_b_init_0001', doc: docBInitial),
      ))
          .snapshot
          ?.gross
          .minorString,
      '1500',
    );

    // Substituting b2 into A MUST be rejected without mutating A.
    final docAWithB2 = _primaryDoc(
      docId: docAId,
      line1Id: lineA1,
      line1Minor: '10000',
      line2Id: lineB2,
      line2Minor: '800',
    );
    await expectLater(
      g1.submitAndVerify(
        transport: t1,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_b2_in_a', key: 'idem_b2_in_a_001', doc: docAWithB2),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 422)),
    );
    expect(((serverDocs[docAId]!['header']! as Map<String, Object?>)['totals']!
            as Map<String, Object?>)['gross'],
        <String, Object?>{'minor': '34000', 'currency': 'RUB'});

    // Update B to 1600 normally.
    final bUpdatedRec = await g1.submitAndVerify(
      transport: t1,
      envelope: _createEnv(orgId: orgA, cmdId: 'cmd_b1', key: 'idem_b_upd_00001', doc: docBUpdated),
    );
    expect(bUpdatedRec.status, PrimaryDocHandoffStatus.confirmed);
    expect(bUpdatedRec.snapshot?.gross.minorString, '1600');

    // Update A to 34050 and lose response AFTER server commits!
    dropNextCreateResponse = true;
    const keyAUpdated = 'idem_a_upd_00001';
    final aUpdPayload = _createPayload(docAUpdated);
    final writesBeforeDrop = writeCalls;
    await expectLater(
      g1.submitAndVerify(
        transport: t1,
        envelope: _createEnv(orgId: orgA, cmdId: 'cmd_a1', key: keyAUpdated, doc: docAUpdated),
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 503)),
    );
    expect(writeCalls, writesBeforeDrop + 1);
    expect(businessEffectsA, 2); // initial A + updated A (exactly 1 effect for update!)

    // Close v1.0.0 client, reopen v1.1.0 client from persisted file.
    final g2 = PrimaryDocHandoffGuard(
      clientVersion: '1.1.0',
      scope: scopeOrgAActorA,
      store: FilePrimaryDocHandoffStore(file),
    );
    final t2 = makeServerTransport(g2);
    addTearDown(t2.dispose);

    // Before reconciliation: 0 second commands allowed!
    await expectLater(
      t2.dispatchCommand(
        _createEnv(orgId: orgA, cmdId: 'cmd_a1_dup', key: keyAUpdated, doc: docAUpdated),
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.code, 'code', 'aifina.client.primary_doc_pending_outcome'),
      ),
    );
    expect(writeCalls, writesBeforeDrop + 1);

    // Reconcile using B38 action-result proof + independent read-back.
    final reconciled = await g2.reconcile(
      transport: t2,
      orgId: orgA,
      docId: docAId,
      actionResultProof: <String, Object?>{
        'orgId': orgA,
        'attemptKey': keyAUpdated,
        'objectId': docAId,
        'receiptId': serverReceipts[keyAUpdated],
        'result': 'committed',
        'effects': 1,
        'intentDigest': _independentIntentDigest(aUpdPayload),
      },
    );
    expect(reconciled.status, PrimaryDocHandoffStatus.confirmed);
    expect(reconciled.originClientVersion, '1.0.0');
    expect(reconciled.reconciledByClientVersion, '1.1.0');
    expect(reconciled.cmdReceiptId, serverReceipts[keyAUpdated]);
    expect(reconciled.snapshot?.gross.minorString, '34050');
    expect(reconciled.snapshot?.lines.keys, unorderedEquals(<String>[lineA1, lineA2]));

    // Independent read-back confirms both documents' final state and 1 effect for A update.
    expect(
      ((await t2.readPrimaryDoc(docAId))['header']! as Map<String, Object?>)['totals'],
      <String, Object?>{
        'net': <String, Object?>{'minor': '34050', 'currency': 'RUB'},
        'vat': <String, Object?>{'minor': '0', 'currency': 'RUB'},
        'gross': <String, Object?>{'minor': '34050', 'currency': 'RUB'},
      },
    );
    expect(
      ((await t2.readPrimaryDoc(docBId))['header']! as Map<String, Object?>)['totals'],
      <String, Object?>{
        'net': <String, Object?>{'minor': '1600', 'currency': 'RUB'},
        'vat': <String, Object?>{'minor': '0', 'currency': 'RUB'},
        'gross': <String, Object?>{'minor': '1600', 'currency': 'RUB'},
      },
    );
    expect(businessEffectsA, 2);
    expect(writeCalls, writesBeforeDrop + 1);

    // Rollback check: legacy v1 persisted payload loads as requiring reconciliation (no silent confirm).
    final legacyV1 = jsonEncode(<String, Object?>{
      'formatVersion': 'aifina.primary_handoff/v1',
      'haltedOrgs': const <String>[],
      'records': <Object?>[
        <String, Object?>{
          'orgId': orgA,
          'documentId': docAId,
          'cmdId': 'cmd_legacy_v1',
          'idempotencyKey': 'idem_legacy_v1_1',
          'status': 'pendingUnknown',
          'snapshot': reconciled.snapshot!.toJson(),
          'originClientVersion': '0.9.0',
        },
      ],
    });
    final rolled = PrimaryDocHandoffGuard.fromJson(legacyV1, clientVersion: '1.0.0');
    final rolledRec = rolled.recordFor(orgA, docAId);
    expect(rolledRec?.requiresReconciliation, isTrue);
    expect(rolledRec?.verifiedBinding, isFalse);

    // Non-primary commands keep legacy path on the same client.
    final otherReceipt = await t2.dispatchCommand(
      const CommandEnvelope(
        cmdId: 'cmd_other',
        idempotencyKey: 'idem_other_00001',
        orgId: orgA,
        commandType: 'ledger.post_manual_memo',
        payloadJcs: '{}',
      ),
    );
    expect(otherReceipt.cmdReceiptId, 'cmd_legacy_other');
  });
}

final class _FakePrimaryInvoker implements NativeRustBridgeInvoker {
  int dispatchCalls = 0;
  ProblemDetails? nextError;

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async {
    dispatchCalls++;
    final err = nextError;
    if (err != null) {
      nextError = null;
      throw err;
    }
    return <String, Object?>{
      'cmdReceiptId': 'cmd_native_rcpt',
      'aggregateId': '',
      'newVersion': 1,
      'idempotencyReplayed': false,
      'committedAtUtcMs': 1796550000000,
    };
  }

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
