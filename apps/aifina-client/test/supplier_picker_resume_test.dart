import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_client/src/workbench/supplier_picker.dart';
import 'package:aifina_ui/aifina_ui.dart';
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
}
