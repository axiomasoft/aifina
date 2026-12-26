import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_client/src/workbench/supplier_picker.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _winnerId = 'pty_01J00000000000000000000010';
const _confirmedId = 'pty_01J00000000000000000000012';
const _lateId = 'pty_01J00000000000000000000055';
const _secretLeak = 'СЕКРЕТ_ПОСТАВЩИКА_7707083893';

PersonaJson _chiefScreen() {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  return Map<String, Object?>.from(fixture['chiefAccountant'] as PersonaJson);
}

PersonaJson _emptyPage(String orgId) => {
  'orgId': orgId,
  'screen': _chiefScreen(),
  'drafts': <PersonaJson>[],
  'queueCount': 0,
  'queueComplete': true,
  'queueEmptyConfirmed': true,
  'canCreateDraft': true,
  'asOf': '2026-12-24T01:30:00Z',
};

final class _SupplierCall {
  const _SupplierCall(this.payload, this.idempotencyKey);
  final PersonaJson payload;
  final String idempotencyKey;
}

class _StubSupplierTransport implements PersonaTransport, SupplierPartyApi {
  _StubSupplierTransport({required this.onUpsert});

  final Future<PersonaJson> Function(PersonaJson payload, String idempotencyKey) onUpsert;
  final List<_SupplierCall> calls = <_SupplierCall>[];

  int get writeCalls => calls.where((c) => c.payload['matchOnly'] != true).length;
  int get matchCalls => calls.where((c) => c.payload['matchOnly'] == true).length;

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async =>
      screen == 'studio.palette' ? {'items': <PersonaJson>[]} : _emptyPage(_orgA);

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => throw UnimplementedError();

  @override
  Future<PersonaJson> upsertSupplierParty(
    PersonaJson payload, {
    required String idempotencyKey,
  }) {
    calls.add(_SupplierCall(Map<String, Object?>.from(payload), idempotencyKey));
    return onUpsert(payload, idempotencyKey);
  }
}

Widget _wrap(Widget child, {Size size = const Size(1366, 768), double scale = 1.0}) =>
    MediaQuery(
      data: MediaQueryData(size: size, textScaler: TextScaler.linear(scale)),
      child: AfAppRoot(home: AfPage(body: child)),
    );

Future<void> _tap(WidgetTester t, String key, {bool settle = true}) async {
  final finder = find.byKey(ValueKey(key));
  await t.ensureVisible(finder);
  await t.pump();
  await t.tap(finder);
  if (settle) {
    await t.pumpAndSettle();
  } else {
    await t.pump();
  }
}

final class _RecordingNativeInvoker implements NativeRustBridgeInvoker {
  final List<Map<String, Object?>> dispatched = <Map<String, Object?>>[];

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async => _emptyPage(_orgA);

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelope) async {
    dispatched.add(Map<String, Object?>.from(envelope));
    return <String, Object?>{
      'cmdReceiptId': 'cmd_01J00000000000000000000999',
      'aggregateId': 'pty_01J00000000000000000000999',
      'newVersion': 1,
      'idempotencyReplayed': false,
      'committedAtUtcMs': 1766540000000,
    };
  }

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) => throw UnimplementedError();

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) =>
      throw UnimplementedError();

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => <String, Object?>{};

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async => <String, Object?>{};
}

class _StubSupplierWithActionResult extends _StubSupplierTransport implements ActionResultApi {
  _StubSupplierWithActionResult({
    required super.onUpsert,
    required this.onReadActionResult,
  });

  final Future<PersonaJson> Function(String attemptKey, String? commandKey) onReadActionResult;
  final List<String> actionResultCalls = <String>[];

  @override
  Future<PersonaJson> readActionResult(String attemptKey, {String? commandKey}) {
    actionResultCalls.add(attemptKey);
    return onReadActionResult(attemptKey, commandKey);
  }
}

void main() {
  test('Parses F02a matchOnly and RFC 9457 duplicate conflict candidates cleanly', () {
    final matched = parseSupplierCandidatesFromMatchResponse({
      'data': {
        'duplicateFound': true,
        'created': false,
        'matches': [
          {
            'partyId': _winnerId,
            'kind': 'org',
            'name': 'ООО «Север»',
            'dedupFingerprint': 'ru.inn:7707083893',
            'matchReason': 'dedup_fingerprint',
          },
        ],
      },
    });
    expect(matched, hasLength(1));
    expect(matched.first.partyId, _winnerId);
    expect(matched.first.matchReason, 'dedup_fingerprint');

    final fromProblem = parseSupplierCandidatesFromProblem(
      const ProblemDetails(
        type: 'urn:aifina:problem:party:duplicate_detected',
        code: 'aifina.party.duplicate_detected',
        status: 409,
        title: 'Supplier already registered',
        detail: 'Duplicate',
        traceId: 'req-dup-1',
        fieldErrors: [
          FieldViolationDto(
            fieldPointer: '/dedupFingerprint',
            code: 'dedup_fingerprint',
            message: '$_winnerId · ООО «Север»',
          ),
        ],
      ),
    );
    expect(fromProblem, hasLength(1));
    expect(fromProblem.first.partyId, _winnerId);
    expect(fromProblem.first.name, 'ООО «Север»');
  });

  testWidgets('K3 duplicate race stops second write, selects winning card, preserves receipt fields, and handles disputed confirmCreate', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var mode = 'exact_dup';
    final api = _StubSupplierTransport(
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          return {
            'data': {'matches': <PersonaJson>[], 'duplicateFound': false, 'created': false},
          };
        }
        if (mode == 'exact_dup') {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:party:duplicate_detected',
            code: 'aifina.party.duplicate_detected',
            status: 409,
            title: 'Supplier already registered',
            detail: 'Matching active party exists',
            traceId: 'req-k3-409',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: '/dedupFingerprint',
                code: 'dedup_fingerprint',
                message: '$_winnerId · ООО «Север»',
              ),
            ],
          );
        }
        if (mode == 'disputed' && payload['confirmCreate'] != true) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:party:duplicate_candidate',
            code: 'aifina.party.duplicate_candidate',
            status: 409,
            title: 'Potential duplicate supplier found',
            detail: 'Similar name',
            traceId: 'req-k3-cand',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: '/name',
                code: 'normalized_name',
                message: '$_winnerId · ООО «Север»',
              ),
            ],
          );
        }
        return {
          'data': {'partyId': _confirmedId, 'name': payload['name']},
        };
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: _emptyPage(_orgA),
          api: api,
          orgId: _orgA,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12',
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();

    // Open unsaved receipt and type lines/header fields.
    await _tap(t, 'chief_create_receipt_btn');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_number')), 'П-202');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_sum')), '340,50');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_note')), 'Первая поставка');
    await t.pumpAndSettle();

    // Open supplier picker, search absent supplier (0 writes).
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Север»');
    await t.enterText(find.byKey(const ValueKey('supplier_fingerprint_input')), 'ru.inn:7707083893');
    await t.pumpAndSettle();
    await _tap(t, 'supplier_match_btn');
    expect(api.matchCalls, 1);
    expect(api.writeCalls, 0);

    // Attempt to register -> concurrent winner returned (409 duplicate_detected, no confirm button).
    await _tap(t, 'supplier_create_btn');
    expect(find.byKey(const ValueKey('supplier_duplicate_warning')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_confirm_create_btn')), findsNothing);
    expect(find.byKey(const ValueKey('supplier_candidate_$_winnerId')), findsOneWidget);
    expect(api.writeCalls, 1);

    // Select winning supplier -> ONLY supplier fields updated; receipt fields preserved.
    await _tap(t, 'supplier_candidate_$_winnerId');
    expect(find.byKey(const ValueKey('supplier_picker_panel')), findsNothing);
    expect(find.byKey(const ValueKey('chief_unsaved_party_id')), findsOneWidget);
    expect(find.textContaining(_winnerId), findsWidgets);
    expect(find.text('П-202'), findsWidgets);
    expect(find.text('340,50'), findsWidgets);
    expect(find.text('Первая поставка'), findsWidgets);

    // Disputed normalized_name match: cancel preserves receipt, confirmCreate uses a NEW key.
    mode = 'disputed';
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_fingerprint_input')), '');
    await _tap(t, 'supplier_create_btn');
    expect(find.byKey(const ValueKey('supplier_confirm_create_btn')), findsOneWidget);
    final disputedKey = api.calls.last.idempotencyKey;

    await _tap(t, 'supplier_cancel_btn');
    expect(find.text('П-202'), findsWidgets);
    expect(find.text('340,50'), findsWidgets);

    await _tap(t, 'chief_pick_supplier_btn');
    await _tap(t, 'supplier_confirm_create_btn');
    expect(api.calls.last.payload['confirmCreate'], isTrue);
    expect(api.calls.last.idempotencyKey, isNot(disputedKey));
    expect(find.textContaining(_confirmedId), findsWidgets);
    expect(t.takeException(), isNull);
  });

  testWidgets('Closing picker during in-flight write + 504 resumes uncertain state, reconciles read-only without duplicate, and retries same key if absent', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final inflight = Completer<PersonaJson>();
    var reconcileFinds = true;
    var writeCount = 0;
    final api = _StubSupplierTransport(
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          return {
            'data': {
              'duplicateFound': reconcileFinds,
              'created': false,
              'matches': reconcileFinds
                  ? [
                      {
                        'partyId': _lateId,
                        'kind': 'org',
                        'name': 'ООО «Восток»',
                        'matchReason': 'dedup_fingerprint',
                      },
                    ]
                  : <PersonaJson>[],
            },
          };
        }
        writeCount++;
        if (writeCount == 1) return inflight.future;
        return {
          'data': {'partyId': _lateId, 'name': payload['name']},
        };
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: _emptyPage(_orgA),
          api: api,
          orgId: _orgA,
          orgTitle: 'ООО «Альфа»',
          period: '2026-12',
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();

    await _tap(t, 'chief_create_receipt_btn');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_number')), 'П-303');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_sum')), '240,50');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Восток»');
    await t.enterText(find.byKey(const ValueKey('supplier_fingerprint_input')), 'ru.inn:7701234567');
    await _tap(t, 'supplier_create_btn', settle: false);

    // Close picker while registration is STILL in flight!
    await _tap(t, 'supplier_cancel_btn');
    expect(find.text('Возобновить подбор поставщика'), findsOneWidget);
    expect(find.text('П-303'), findsWidgets);
    expect(find.text('240,50'), findsWidgets);
    final originalKey = api.calls.single.idempotencyKey;

    // Network interrupts the in-flight response.
    inflight.completeError(
      const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        status: 504,
        title: 'Timeout',
        detail: 'Gateway timeout',
        traceId: 'req-sup-504',
        retryable: true,
      ),
    );
    await t.pumpAndSettle();

    // Reopen picker -> uncertain state preserved, create button hidden, key intact.
    await _tap(t, 'chief_pick_supplier_btn');
    expect(find.byKey(const ValueKey('supplier_attempt_uncertain')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_create_btn')), findsNothing);
    expect(find.textContaining(originalKey), findsOneWidget);
    expect(find.textContaining('req-sup-504'), findsWidgets);

    // Reconcile read-only finds the committed supplier -> 0 extra writes.
    await _tap(t, 'supplier_reconcile_btn');
    expect(api.writeCalls, 1);
    expect(api.matchCalls, 1);
    await _tap(t, 'supplier_candidate_$_lateId');
    expect(find.textContaining(_lateId), findsWidgets);
    expect(find.text('П-303'), findsWidgets);
    expect(find.text('240,50'), findsWidgets);

    // Second scenario: reconcile finds nothing -> retry reuses exact preserved attempt key.
    reconcileFinds = false;
    final inflight2 = Completer<PersonaJson>();
    var retryKey = '';
    final api2 = _StubSupplierTransport(
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          return {
            'data': {'duplicateFound': false, 'created': false, 'matches': <PersonaJson>[]},
          };
        }
        if (!inflight2.isCompleted) return inflight2.future;
        retryKey = key;
        return {
          'data': {'partyId': _lateId, 'name': payload['name']},
        };
      },
    );
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('retry_same_key'),
          page: _emptyPage(_orgA),
          api: api2,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Юг»');
    await _tap(t, 'supplier_create_btn', settle: false);
    final key2 = api2.calls.single.idempotencyKey;
    inflight2.completeError(const SocketException('dropped'));
    await t.pumpAndSettle();
    await _tap(t, 'supplier_reconcile_btn');
    expect(find.byKey(const ValueKey('supplier_retry_same_key_btn')), findsOneWidget);
    await _tap(t, 'supplier_retry_same_key_btn');
    expect(retryKey, key2);
    expect(t.takeException(), isNull);
  });

  testWidgets('403 clears supplier data without leaking, org switch discards late response, and 320px/200% has no overflow', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final lateOrgA = Completer<PersonaJson>();
    var deny = false;
    final api = _StubSupplierTransport(
      onUpsert: (payload, key) async {
        if (deny) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:denied',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Forbidden',
            detail: _secretLeak,
            traceId: 'req-sup-403',
          );
        }
        return lateOrgA.future;
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('org_switch_supplier'),
          page: _emptyPage(_orgA),
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Старая»');
    await _tap(t, 'supplier_create_btn', settle: false);

    // Switch org to orgB BEFORE orgA registration resolves.
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('org_switch_supplier'),
          page: _emptyPage(_orgB),
          api: api,
          orgId: _orgB,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    lateOrgA.complete({
      'data': {'partyId': _lateId, 'name': _secretLeak},
    });
    await t.pumpAndSettle();
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.textContaining(_lateId), findsNothing);

    // Trigger 403 on orgB supplier lookup at narrow 320x568 @ 200%.
    deny = true;
    await t.binding.setSurfaceSize(const Size(320, 568));
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('org_switch_supplier'),
          page: _emptyPage(_orgB),
          api: api,
          orgId: _orgB,
          active: true,
          bookmark: (_) {},
        ),
        size: const Size(320, 568),
        scale: 2.0,
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.ensureVisible(find.byKey(const ValueKey('supplier_search_input')));
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Закрытая»');
    await t.pump();
    await _tap(t, 'supplier_match_btn');

    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('req-sup-403'), findsWidgets);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('supplier_picker_panel')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('C01: NativePersonaTransport separates cmdId from idempotencyKey, blocks matchOnly with 501, and disables picker UI with explanation', (t) async {
    final invoker = _RecordingNativeInvoker();
    final native = NativePersonaTransport(FrbNativeTransport(invoker));

    await expectLater(
      native.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Север»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000001',
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.status, 'status', 501)
            .having((p) => p.code, 'code', 'aifina.supplier.match_unsupported'),
      ),
    );
    expect(invoker.dispatched, isEmpty);

    await native.upsertSupplierParty(
      {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Север»'},
      idempotencyKey: 'idem_pty_01J00000000000000000000001',
    );
    expect(invoker.dispatched, hasLength(1));
    final cmdId = invoker.dispatched.single['cmdId'] as String;
    final idemKey = invoker.dispatched.single['idempotencyKey'] as String;
    expect(cmdId, matches(RegExp(r'^cmd_[0-7][0-9A-HJKMNP-TV-Z]{25}$')));
    expect(idemKey, 'idem_pty_01J00000000000000000000001');
    expect(cmdId, isNot(idemKey));

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: _emptyPage(_orgA),
          api: native,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    expect(find.byKey(const ValueKey('chief_supplier_unavailable_note')), findsOneWidget);
    final btn = t.widget<AfButton>(find.byKey(const ValueKey('chief_pick_supplier_btn')));
    expect(btn.onPressed, isNull);
    expect(t.takeException(), isNull);
  });

  testWidgets('C02: Uncertain confirmCreate locks search, ignores foreign same-name card, replays exact frozen payload, and supports ActionResultApi receipt', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final inflight = Completer<PersonaJson>();
    final seenWrites = <_SupplierCall>[];
    var writeNum = 0;
    final api = _StubSupplierWithActionResult(
      onReadActionResult: (key, cmdKey) async => throw const ProblemDetails(
        type: 'urn:aifina:problem:core:not_found',
        code: 'aifina.core.not_found',
        status: 404,
        title: 'Not found',
        detail: 'Missing',
      ),
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          return {
            'data': {
              'duplicateFound': true,
              'created': false,
              'matches': [
                {
                  'partyId': _winnerId,
                  'kind': 'org',
                  'name': 'ООО «Гранит»',
                  'matchReason': 'normalized_name',
                },
              ],
            },
          };
        }
        writeNum++;
        seenWrites.add(_SupplierCall(Map<String, Object?>.from(payload), key));
        if (writeNum == 1) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:party:duplicate_candidate',
            code: 'aifina.party.duplicate_candidate',
            status: 409,
            title: 'Potential duplicate',
            detail: 'Similar name',
            fieldErrors: [
              FieldViolationDto(
                fieldPointer: '/name',
                code: 'normalized_name',
                message: '$_winnerId · ООО «Гранит»',
              ),
            ],
          );
        }
        if (writeNum == 2) return inflight.future;
        return {
          'data': {'partyId': payload['partyId'], 'name': payload['name']},
        };
      },
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          page: _emptyPage(_orgA),
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Гранит»');
    await _tap(t, 'supplier_create_btn');
    expect(find.byKey(const ValueKey('supplier_confirm_create_btn')), findsOneWidget);

    await _tap(t, 'supplier_confirm_create_btn', settle: false);
    final original = seenWrites[1];
    expect(original.payload['confirmCreate'], isTrue);
    final originalPartyId = original.payload['partyId'] as String;
    expect(originalPartyId, startsWith('pty_'));

    inflight.completeError(
      const ProblemDetails(
        type: 'urn:aifina:problem:network:timeout',
        code: 'aifina.network.timeout',
        status: 504,
        title: 'Timeout',
        detail: 'Dropped',
        traceId: 'req-c02-504',
        retryable: true,
      ),
    );
    await t.pumpAndSettle();

    // Search button must be disabled while uncertain so user cannot exit uncertainty.
    final matchBtn = t.widget<AfButton>(find.byKey(const ValueKey('supplier_match_btn')));
    expect(matchBtn.onPressed, isNull);

    // Reconcile sees another employee's same-name card -> MUST stay uncertain!
    await _tap(t, 'supplier_reconcile_btn');
    expect(api.actionResultCalls, contains(original.idempotencyKey));
    expect(find.byKey(const ValueKey('supplier_attempt_uncertain')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_retry_same_key_btn')), findsOneWidget);

    // Retry sends EXACT same Idempotency-Key and frozen payload (confirmCreate=true & partyId).
    await _tap(t, 'supplier_retry_same_key_btn');
    final retried = seenWrites[2];
    expect(retried.idempotencyKey, original.idempotencyKey);
    expect(retried.payload['confirmCreate'], isTrue);
    expect(retried.payload['partyId'], originalPartyId);
    expect(retried.payload['name'], 'ООО «Гранит»');
    expect(find.textContaining(originalPartyId), findsWidgets);

    // ActionResultApi returning completed restores exact objectId with 0 extra writes.
    final arInflight = Completer<PersonaJson>();
    var arWrites = 0;
    final arApi = _StubSupplierWithActionResult(
      onReadActionResult: (key, cmdKey) async => {
        'data': {
          'attemptKey': key,
          'orgId': _orgA,
          'result': 'completed',
          'objectId': _lateId,
          'effects': 1,
        },
      },
      onUpsert: (payload, key) async {
        arWrites++;
        return arInflight.future;
      },
    );
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('c02_ar_restore'),
          page: _emptyPage(_orgA),
          api: arApi,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Квитанция»');
    await _tap(t, 'supplier_create_btn', settle: false);
    arInflight.completeError(const SocketException('lost'));
    await t.pumpAndSettle();
    await _tap(t, 'supplier_reconcile_btn');
    expect(arWrites, 1);
    expect(find.textContaining(_lateId), findsWidgets);
    expect(t.takeException(), isNull);
  });

  testWidgets('C03: Manual edit or draft reset during in-flight registration never overwrites draft and keeps uncertain attempt', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    final inflight = Completer<PersonaJson>();
    final api = _StubSupplierTransport(
      onUpsert: (payload, key) async => inflight.future,
    );

    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('c03_edit_guard'),
          page: _emptyPage(_orgA),
          api: api,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_counterparty')), 'ООО «Старое»');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Поздний»');
    await _tap(t, 'supplier_create_btn', settle: false);

    // Close picker, reset draft (must preserve in-flight attempt!), and type a new counterparty manually.
    await _tap(t, 'supplier_cancel_btn');
    await _tap(t, 'chief_unsaved_reset_btn');
    expect(find.text('Возобновить подбор поставщика'), findsOneWidget);
    await t.enterText(find.byKey(const ValueKey('chief_unsaved_counterparty')), 'ООО «Ручной ввод»');
    await t.pumpAndSettle();

    // Late response arrives -> MUST NOT overwrite 'ООО «Ручной ввод»', shows pending explicit choice.
    inflight.complete({
      'data': {'partyId': _lateId, 'name': 'ООО «Поздний»'},
    });
    await t.pumpAndSettle();

    final field = t.widget<AfTextField>(find.byKey(const ValueKey('chief_unsaved_counterparty')));
    expect(field.controller!.text, 'ООО «Ручной ввод»');
    expect(find.byKey(const ValueKey('chief_unsaved_party_id')), findsNothing);

    await _tap(t, 'chief_pick_supplier_btn');
    expect(find.byKey(const ValueKey('supplier_late_result_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('supplier_candidate_$_lateId')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('C04: HttpPersonaTransport refuses unconfirmed matchOnly (0 POSTs), rejects legacy 201 without matches[], and handles 403 during reconcile', (t) async {
    var postCount = 0;
    var serverMode = 'legacy_201';
    final httpHost = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:1'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        postCount++;
        if (serverMode == 'legacy_201') {
          return (
            statusCode: 201,
            body: <String, Object?>{
              'data': <String, Object?>{'partyId': _lateId, 'name': 'Случайный дубль'},
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'data': <String, Object?>{
              'matches': <Object?>[],
              'duplicateFound': false,
              'created': false,
            },
          },
        );
      },
    );

    // 1. Unconfirmed client NEVER sends POST {matchOnly: true} to legacy server.
    final unconfirmed = HttpPersonaTransport(httpHost);
    await expectLater(
      unconfirmed.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Тест»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000002',
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.status, 'status', 501)
            .having((p) => p.code, 'code', 'aifina.supplier.match_unsupported'),
      ),
    );
    expect(postCount, 0);

    // 2. Confirmed client talking to legacy 201 response (missing matches[]/created=false) throws 501.
    final confirmed = HttpPersonaTransport(httpHost, supportsSupplierMatch: true);
    await expectLater(
      confirmed.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Тест»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000003',
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((p) => p.status, 'status', 501)
            .having((p) => p.code, 'code', 'aifina.supplier.match_unsupported'),
      ),
    );
    expect(postCount, 1);

    // 3. Same confirmed client talking to F02a 200 response succeeds cleanly.
    serverMode = 'f02a_200';
    final okResp = await confirmed.upsertSupplierParty(
      {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Тест»', 'matchOnly': true},
      idempotencyKey: 'idem_pm_01J00000000000000000000004',
    );
    expect(parseSupplierMatchResponseStrict(okResp), isEmpty);
    expect(postCount, 2);

    // 4. 403 directly during reconcile closes picker and hides secret data.
    final api403 = _StubSupplierTransport(
      onUpsert: (payload, key) async {
        if (payload['matchOnly'] == true) {
          throw const ProblemDetails(
            type: 'urn:aifina:problem:auth:denied',
            code: 'aifina.auth.permission_denied',
            status: 403,
            title: 'Forbidden',
            detail: _secretLeak,
            traceId: 'req-rec-403',
          );
        }
        throw const SocketException('lost');
      },
    );
    await t.pumpWidget(
      _wrap(
        DetailSplitDocWorkbench(
          key: const ValueKey('c04_rec_403'),
          page: _emptyPage(_orgA),
          api: api403,
          orgId: _orgA,
          active: true,
          bookmark: (_) {},
        ),
      ),
    );
    await t.pumpAndSettle();
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Сверка»');
    await _tap(t, 'supplier_create_btn');
    await _tap(t, 'supplier_reconcile_btn');
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('req-rec-403'), findsWidgets);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('supplier_picker_panel')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('C04 single-instance cloud path: main.dart constructor negotiates capability fail-closed, runs F02a matchOnly, resets on downgrade/role/legacy/403', (t) async {
    await t.binding.setSurfaceSize(const Size(1366, 768));
    addTearDown(() => t.binding.setSurfaceSize(null));

    var serverMode = 'legacy';
    var partyPostCount = 0;
    final recordedMatchBodies = <PersonaJson>[];
    final httpHost = HttpWsTransport(
      baseUri: Uri.parse('http://127.0.0.1:1'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        final path = uri.path;
        if (path == '/api/v1/ui/shell') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'orgId': _orgA,
              'active': null,
              'destinations': <Object?>[],
              if (serverMode == 'f02a_shell' ||
                  serverMode == 'f02a_legacy_party' ||
                  serverMode == 'f02a_reconcile_403')
                'capabilities': <String, Object?>{'supplierMatch': true},
            },
          );
        }
        if (path == '/api/v1/ui/screens/studio.chief_workbench') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              ..._emptyPage(_orgA),
              if (serverMode == 'f02a_page_only')
                'capabilities': <String, Object?>{'supplierMatch': true},
              if (serverMode == 'page_revoke')
                'capabilities': <String, Object?>{'supplierMatch': false},
            },
          );
        }
        if (path == '/api/v1/personas/activate') {
          return (
            statusCode: 200,
            body: <String, Object?>{'ok': true},
          );
        }
        if (path.startsWith('/api/v1/actions/') && path.endsWith('/result')) {
          return (
            statusCode: 404,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:not_found',
              'code': 'aifina.action.not_found',
              'status': 404,
              'title': 'Not found',
              'detail': 'no receipt',
            },
          );
        }
        if (path == '/api/v1/org/parties') {
          partyPostCount++;
          final body = bodyJson == null
              ? <String, Object?>{}
              : jsonDecode(bodyJson) as PersonaJson;
          final isMatchOnly = body['matchOnly'] == true;
          if (isMatchOnly) {
            recordedMatchBodies.add(body);
            if (serverMode == 'f02a_legacy_party') {
              return (
                statusCode: 201,
                body: <String, Object?>{
                  'data': <String, Object?>{
                    'partyId': _lateId,
                    'name': 'Случайный дубль',
                  },
                },
              );
            }
            if (serverMode == 'f02a_reconcile_403') {
              return (
                statusCode: 403,
                body: <String, Object?>{
                  'type': 'urn:aifina:problem:auth:denied',
                  'code': 'aifina.auth.permission_denied',
                  'status': 403,
                  'title': 'Forbidden',
                  'detail': _secretLeak,
                  'traceId': 'req-rec-403-single',
                },
              );
            }
            return (
              statusCode: 200,
              body: <String, Object?>{
                'data': <String, Object?>{
                  'matches': <Object?>[
                    <String, Object?>{
                      'partyId': _winnerId,
                      'kind': 'org',
                      'name': 'ООО «Кандидат F02a»',
                      'matchReason': 'normalized_name',
                    },
                  ],
                  'duplicateFound': true,
                  'created': false,
                },
              },
            );
          }
          // Write call in reconcile-403 step simulates lost response.
          throw const SocketException('lost');
        }
        throw StateError('Unexpected request: $method $path');
      },
    );

    // Constructed identically to main.dart:169 (no supportsSupplierMatch override).
    final api = HttpPersonaTransport(httpHost);

    Future<void> mountWithPage(PersonaJson page, String keyTag) async {
      await t.pumpWidget(
        _wrap(
          DetailSplitDocWorkbench(
            key: ValueKey('c04_single_$keyTag'),
            page: page,
            api: api,
            orgId: _orgA,
            active: true,
            bookmark: (_) {},
          ),
        ),
      );
      await t.pumpAndSettle();
    }

    // 1. Legacy server (no capabilities on shell or page) -> disabled, 0 POSTs.
    await api.load('studio.shell');
    final legacyPage = await api.load('studio.chief_workbench');
    expect(api.hasConfirmedSupplierMatch, isFalse);
    await mountWithPage(legacyPage, 'legacy_1');
    await _tap(t, 'chief_create_receipt_btn');
    final disabledBtn = t.widget<AfButton>(find.byKey(const ValueKey('chief_pick_supplier_btn')));
    expect(disabledBtn.onPressed, isNull);
    expect(find.byKey(const ValueKey('chief_supplier_unavailable_note')), findsOneWidget);
    await expectLater(
      api.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Кандидат»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000101',
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 501)),
    );
    expect(partyPostCount, 0);

    // 2. Same instance on F02a server (shell confirms, page omits capabilities) -> enabled & returns candidates.
    serverMode = 'f02a_shell';
    await api.load('studio.shell');
    final f02aPage = await api.load('studio.chief_workbench');
    expect(api.hasConfirmedSupplierMatch, isTrue);
    await mountWithPage(f02aPage, 'f02a_shell');
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Кандидат F02a»');
    await _tap(t, 'supplier_match_btn');
    expect(partyPostCount, 1);
    expect(recordedMatchBodies.last['matchOnly'], isTrue);
    expect(find.byKey(const ValueKey('supplier_candidate_$_winnerId')), findsOneWidget);

    // 3. Page explicitly revoking capability resets the shared state immediately.
    serverMode = 'page_revoke';
    final revokedPage = await api.load('studio.chief_workbench');
    expect(api.hasConfirmedSupplierMatch, isFalse);
    expect(supplierMatchingUnavailableReason(api, page: revokedPage), isNotNull);

    // 4. Page-only confirmation (without shell) updates BOTH UI and transport consistently.
    serverMode = 'f02a_page_only';
    final pageOnlyConfirm = await api.load('studio.chief_workbench');
    expect(api.hasConfirmedSupplierMatch, isTrue);
    expect(supplierMatchingUnavailableReason(api, page: pageOnlyConfirm), isNull);
    final pageOnlyResp = await api.upsertSupplierParty(
      {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Кандидат F02a»', 'matchOnly': true},
      idempotencyKey: 'idem_pm_01J00000000000000000000102',
    );
    expect(parseSupplierMatchResponseStrict(pageOnlyResp).single.partyId, _winnerId);
    expect(partyPostCount, 2);

    // 5. Downgrade back to legacy shell unconditionally resets capability -> 0 extra POSTs.
    serverMode = 'legacy';
    await api.load('studio.shell');
    expect(api.hasConfirmedSupplierMatch, isFalse);
    await expectLater(
      api.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Кандидат»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000103',
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 501)),
    );
    expect(partyPostCount, 2);

    // 6. Role switch clears negotiated capability before shell reload.
    serverMode = 'f02a_shell';
    await api.load('studio.shell');
    expect(api.hasConfirmedSupplierMatch, isTrue);
    await api.activate('owner');
    expect(api.hasConfirmedSupplierMatch, isFalse);

    // 7. Legacy 201 reply on matchOnly throws 501 and downgrades capability (0 follow-up POSTs).
    serverMode = 'f02a_legacy_party';
    await api.load('studio.shell');
    expect(api.hasConfirmedSupplierMatch, isTrue);
    await expectLater(
      api.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Кандидат»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000104',
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 501)),
    );
    expect(partyPostCount, 3);
    expect(api.hasConfirmedSupplierMatch, isFalse);
    await expectLater(
      api.upsertSupplierParty(
        {'orgId': _orgA, 'kind': 'org', 'name': 'ООО «Кандидат»', 'matchOnly': true},
        idempotencyKey: 'idem_pm_01J00000000000000000000105',
      ),
      throwsA(isA<ProblemDetails>().having((p) => p.status, 'status', 501)),
    );
    expect(partyPostCount, 3);

    // 8. 403 during reconcile clears capability, closes picker, hides secret, shows supportRef.
    serverMode = 'f02a_reconcile_403';
    await api.load('studio.shell');
    final recPage = await api.load('studio.chief_workbench');
    expect(api.hasConfirmedSupplierMatch, isTrue);
    await mountWithPage(recPage, 'reconcile_403');
    await _tap(t, 'chief_create_receipt_btn');
    await _tap(t, 'chief_pick_supplier_btn');
    await t.enterText(find.byKey(const ValueKey('supplier_search_input')), 'ООО «Сверка»');
    await _tap(t, 'supplier_create_btn');
    await _tap(t, 'supplier_reconcile_btn');
    expect(api.hasConfirmedSupplierMatch, isFalse);
    expect(find.byKey(const ValueKey('chief_error_banner')), findsOneWidget);
    expect(find.textContaining('req-rec-403-single'), findsWidgets);
    expect(find.textContaining(_secretLeak), findsNothing);
    expect(find.byKey(const ValueKey('supplier_picker_panel')), findsNothing);
    expect(t.takeException(), isNull);
  });
}
