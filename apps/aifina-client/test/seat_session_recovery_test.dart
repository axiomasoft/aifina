import 'dart:async';
import 'dart:convert' show jsonDecode, jsonEncode;
import 'dart:io' show ContentType, HttpOverrides, HttpRequest, HttpServer, InternetAddress;

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_client/src/workbench/detail_split_doc_workbench.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const String _kOrgA = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const String _kOrgB = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W2';
const String _kDocId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const String _kOtherDocId = 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W2';
const String _kReceiptId = 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const String _kLease1 = 'lse_01J9Z8K4M2N6P8Q0R2S4T6V8W1';
const String _kLease2 = 'lse_01J9Z8K4M2N6P8Q0R2S4T6V8W2';
const String _kSecretToken = 'tok_secret_never_render_999';
const String _kSchemaId = 'docs.primary_queue';

SeatLeaseGrant _grant({
  String leaseId = _kLease1,
  String leaseToken = _kSecretToken,
  int fencingSeq = 1,
  int expiresAtSecs = 1_800_000_150,
  int heartbeatAfterSec = 30,
}) =>
    SeatLeaseGrant(
      leaseId: leaseId,
      leaseToken: leaseToken,
      fencingSeq: fencingSeq,
      poolEpoch: 1,
      placementEpoch: 1,
      heartbeatAfterSec: heartbeatAfterSec,
      expiresAtSecs: expiresAtSecs,
    );

ProblemDetails _problem(int status, String code, {String traceId = 'req-s08-1'}) => ProblemDetails(
      type: 'urn:aifina:problem:test:$code',
      code: code,
      status: status,
      title: code,
      detail: code,
      traceId: traceId,
    );

PersonaJson _draft({
  String id = _kDocId,
  String orgId = _kOrgA,
  int revision = 1,
  PersonaJson? resources,
  String idempotencyKey = 'idem_s08_doc_1',
}) =>
    <String, Object?>{
      'id': id,
      'orgId': orgId,
      'number': 'УПД-108',
      'date': '2026-12-27',
      'revision': revision,
      'cmdId': 'cmd_draft_1',
      'idempotencyKey': idempotencyKey,
      'lines': <Object?>[
        <String, Object?>{
          'id': 'line_1',
          'lineNo': 1,
          'title': 'Товар A',
          'amount': <String, Object?>{'minor': '100000', 'currency': 'RUB'},
        },
      ],
      'ocrBoxes': <Object?>[],
      'resources': resources ?? <String, Object?>{},
    };

PersonaJson _page({
  String orgId = _kOrgA,
  List<PersonaJson>? drafts,
}) =>
    <String, Object?>{
      'orgId': orgId,
      'dimensions': <Object?>[
        <String, Object?>{'warehouse': 'wh-1', 'variant': 'var-a'},
      ],
      'drafts': drafts ?? <PersonaJson>[_draft(orgId: orgId)],
      'screen': <String, Object?>{
        'document': <String, Object?>{
          'schemaJson': <String, Object?>{
            'schemaId': _kSchemaId,
            'title': 'Документы к проведению',
            'root': <String, Object?>{
              'id': 'page_root',
              'component': 'AfPage',
              'children': <Object?>[
                <String, Object?>{'id': 'posting_toolbar', 'component': 'AfSection'},
              ],
            },
          },
        },
        'bindings': <String, Object?>{
          'page_root': <String, Object?>{'sectionChords': <String, Object?>{}},
        },
      },
    };

final class _FakeSeatApi implements SeatLeaseApi {
  final List<String> calls = <String>[];
  final List<SeatClientKind> acquireKinds = <SeatClientKind>[];
  Future<List<SeatSummary>> Function()? onActive;
  Future<SeatLeaseGrant> Function(String ctxId, SeatClientKind kind)? onAcquire;
  Future<SeatLeaseGrant> Function(SeatLeaseGrant grant)? onHeartbeat;
  Future<void> Function(SeatLeaseGrant grant)? onRelease;

  @override
  Future<List<SeatSummary>> active() async {
    calls.add('active');
    if (onActive != null) return onActive!();
    return const <SeatSummary>[];
  }

  @override
  Future<SeatLeaseGrant> acquire(
    String executionContextId, {
    SeatClientKind clientKind = SeatClientKind.flutterDesktop,
  }) async {
    calls.add('acquire');
    acquireKinds.add(clientKind);
    if (onAcquire != null) return onAcquire!(executionContextId, clientKind);
    return _grant();
  }

  @override
  Future<SeatLeaseGrant> heartbeat(SeatLeaseGrant grant) async {
    calls.add('heartbeat:${grant.fencingSeq}');
    if (onHeartbeat != null) return onHeartbeat!(grant);
    return _grant(
      leaseId: grant.leaseId,
      leaseToken: grant.leaseToken,
      fencingSeq: grant.fencingSeq,
      expiresAtSecs: grant.expiresAtSecs + 150,
    );
  }

  @override
  Future<void> release(SeatLeaseGrant grant) async {
    calls.add('release:${grant.leaseId}');
    if (onRelease != null) return onRelease!(grant);
  }
}

final class _FakeCloudPersonaApi
    implements PersonaTransport, SeatLeaseProvider, SeatBoundDraftPoster {
  _FakeCloudPersonaApi(this.seats);

  @override
  final _FakeSeatApi seats;
  final List<String> callLog = <String>[];
  final List<({PersonaJson draft, SeatLeaseGrant? grant})> posted =
      <({PersonaJson draft, SeatLeaseGrant? grant})>[];

  Future<PersonaJson> Function(String screen, String term)? onLoad;
  Future<PersonaJson> Function(PersonaJson draft, SeatLeaseGrant? grant)? onPost;

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    callLog.add('load:$screen:$term');
    if (onLoad != null) return onLoad!(screen, term);
    if (screen == 'studio.shell') {
      return <String, Object?>{
        'destinations': <Object?>[
          <String, Object?>{'role': 'chief_accountant', 'screenKey': _kSchemaId},
        ],
      };
    }
    return _page();
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) => postDraftWithSeat(draft);

  @override
  Future<PersonaJson> postDraftWithSeat(PersonaJson draft, {SeatLeaseGrant? seatGrant}) async {
    callLog.add('post:${draft['id']}@r${draft['revision']}:seq=${seatGrant?.fencingSeq}');
    posted.add((draft: draft, grant: seatGrant));
    if (onPost != null) return onPost!(draft, seatGrant);
    return <String, Object?>{
      'cmdReceiptId': _kReceiptId,
      'aggregateId': draft['id'],
    };
  }
}

final class _FakeNativeInvoker implements NativeRustBridgeInvoker {
  final List<Map<String, Object?>> dispatched = <Map<String, Object?>>[];

  @override
  Future<Map<String, Object?>> dispatchCommand(Map<String, Object?> envelopeJson) async {
    dispatched.add(envelopeJson);
    return <String, Object?>{
      'cmdReceiptId': _kReceiptId,
      'aggregateId': _kDocId,
      'newVersion': 2,
      'idempotencyReplayed': false,
      'committedAtUtcMs': 1796550000000,
    };
  }

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async => _page();

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List(0);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async =>
      (
        meta: const BinaryDocumentMeta(
          mimeType: 'application/pdf',
          pdfStandard: 'a-2u+ua-1',
          sha256Hex: '00',
          pageCount: 1,
        ),
        bytes: Uint8List(0),
      );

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

Widget _wrap(Widget child) => AfAppRoot(home: AfPage(body: child));

void main() {
  test('seat_grant_validation_redacts_token_and_rejects_expired_grant', () {
    const int now = 1_800_000_000;
    final SeatLeaseGrant valid = SeatLeaseGrant.fromJson(
      <String, Object?>{
        'leaseId': _kLease1,
        'leaseToken': _kSecretToken,
        'fencingSeq': 3,
        'poolEpoch': 2,
        'placementEpoch': 1,
        'heartbeatAfterSec': 35,
        'expiresAtSecs': now + 150,
      },
      nowSecs: now,
    );
    expect(valid.toString(), isNot(contains(_kSecretToken)));
    final String jcs = canonicalSeatGrantJson(valid);
    final List<String> keys = (jsonDecode(jcs) as Map<String, Object?>).keys.toList();
    expect(keys, <String>[
      'expiresAtSecs',
      'fencingSeq',
      'heartbeatAfterSec',
      'leaseId',
      'leaseToken',
      'placementEpoch',
      'poolEpoch',
    ]);
    // Expired boundary (`expiresAtSecs == now` and `< now`) MUST be rejected.
    expect(
      () => SeatLeaseGrant.fromJson(
        <String, Object?>{
          'leaseId': _kLease1,
          'leaseToken': _kSecretToken,
          'fencingSeq': 1,
          'poolEpoch': 1,
          'placementEpoch': 1,
          'heartbeatAfterSec': 30,
          'expiresAtSecs': now,
        },
        nowSecs: now,
      ),
      throwsFormatException,
    );
    // Invalid lease ID prefix MUST be rejected.
    expect(
      () => SeatLeaseGrant.fromJson(
        <String, Object?>{
          'leaseId': 'bad_id',
          'leaseToken': _kSecretToken,
          'fencingSeq': 1,
          'poolEpoch': 1,
          'placementEpoch': 1,
          'heartbeatAfterSec': 30,
          'expiresAtSecs': now + 60,
        },
        nowSecs: now,
      ),
      throwsFormatException,
    );
    // SeatSummary whitelist drops bearer material.
    final List<SeatSummary> summaries = SeatSummary.parseList(<Object?>[
      <String, Object?>{
        'leaseId': _kLease1,
        'clientKind': 'flutter_desktop',
        'expiresAtSecs': now + 120,
        'leaseToken': _kSecretToken,
      },
    ]);
    expect(summaries, hasLength(1));
    expect(summaries.single.leaseId, _kLease1);
    expect(summaries.single.clientKind, 'flutter_desktop');
  });

  test('http_seat_lease_api_matches_backend_wire_and_native_has_no_seat_provider', () async {
    final List<({String method, String path, Map<String, String> headers, String? body})> reqs =
        <({String method, String path, Map<String, String> headers, String? body})>[];
    final int futureExpiry = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 150;
    final HttpWsTransport http = HttpWsTransport(
      baseUri: Uri.parse('https://api.aifina.local'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        reqs.add((method: method, path: uri.path, headers: headers, body: bodyJson));
        if (uri.path == '/api/v1/licensing/seats') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'items': <Object?>[
                <String, Object?>{
                  'leaseId': _kLease1,
                  'clientKind': 'flutter_desktop',
                  'expiresAtSecs': futureExpiry,
                },
              ],
            },
          );
        }
        if (uri.path == '/api/v1/licensing/seats/acquire' ||
            uri.path == '/api/v1/licensing/seats/heartbeat') {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'leaseId': _kLease1,
              'leaseToken': _kSecretToken,
              'fencingSeq': 2,
              'poolEpoch': 1,
              'placementEpoch': 1,
              'heartbeatAfterSec': 32,
              'expiresAtSecs': futureExpiry,
            },
          );
        }
        if (uri.path.endsWith('/post')) {
          return (
            statusCode: 200,
            body: <String, Object?>{
              'data': <String, Object?>{'aggregateId': _kDocId},
              'meta': <String, Object?>{'cmdReceiptId': _kReceiptId},
            },
          );
        }
        return (statusCode: 200, body: <String, Object?>{'released': true});
      },
    );
    final HttpPersonaTransport cloud = HttpPersonaTransport(http);
    final List<SeatSummary> active = await cloud.seats.active();
    expect(active, hasLength(1));
    final SeatLeaseGrant grant = await cloud.seats.acquire('ctx-1', clientKind: SeatClientKind.flutterMobile);
    expect(grant.fencingSeq, 2);
    final SeatLeaseGrant renewed = await cloud.seats.heartbeat(grant);
    expect(renewed.expiresAtSecs, futureExpiry);
    await cloud.postDraftWithSeat(_draft(), seatGrant: renewed);
    await cloud.seats.release(renewed);

    expect(reqs[0].path, '/api/v1/licensing/seats');
    expect(jsonDecode(reqs[1].body!), <String, Object?>{
      'clientKind': 'flutter_mobile',
      'executionContextId': 'ctx-1',
      'productCode': 'aifina',
    });
    expect(reqs[2].headers['X-Seat-Grant'], canonicalSeatGrantJson(grant));
    expect(reqs[3].headers['X-Seat-Grant'], canonicalSeatGrantJson(renewed));
    expect(reqs[3].headers['Idempotency-Key'], 'idem_s08_doc_1');
    expect(reqs[4].path, '/api/v1/licensing/seats/release');

    // Local SQLite / FRB transport MUST NOT expose cloud seat provider.
    final NativePersonaTransport native = NativePersonaTransport(FrbNativeTransport(_FakeNativeInvoker()));
    expect(native is SeatLeaseProvider, isFalse);
    expect(native is SeatBoundDraftPoster, isFalse);
    await http.dispose();
  });

  test('http_seat_active_parses_top_level_json_array_from_real_loopback_http', () async {
    final HttpOverrides? savedOverrides = HttpOverrides.current;
    HttpOverrides.global = null;
    final HttpServer server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
    final int port = server.port;
    final int futureExpiry = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 150;
    server.listen((HttpRequest req) async {
      req.response.headers.contentType = ContentType.json;
      req.response.write(jsonEncode(<Object?>[
        <String, Object?>{
          'leaseId': _kLease1,
          'clientKind': 'web_browser',
          'expiresAtSecs': futureExpiry,
        },
      ]));
      await req.response.close();
    });
    final HttpWsTransport http = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:$port'));
    try {
      final HttpPersonaTransport cloud = HttpPersonaTransport(http);
      final List<SeatSummary> list = await cloud.seats.active();
      expect(list, hasLength(1));
      expect(list.single.leaseId, _kLease1);
      expect(list.single.clientKind, 'web_browser');
    } finally {
      await http.dispose();
      await server.close(force: true);
      HttpOverrides.global = savedOverrides;
    }
  });

  test('seat_manager_distinguishes_pre_expiry_loss_from_expiry_and_checks_active_on_unknown_acquire', () async {
    int clock = 1_800_000_000;
    final _FakeSeatApi api = _FakeSeatApi();
    final List<SeatSnapshot> history = <SeatSnapshot>[];
    final SeatLeaseManager manager = SeatLeaseManager(
      api: api,
      executionContextId: 'flutter_ctx_1',
      nowSecs: () => clock,
      onChange: history.add,
    );
    addTearDown(manager.dispose);

    api.onAcquire = (_, __) async => _grant(expiresAtSecs: clock + 150, heartbeatAfterSec: 30);
    await manager.acquire();
    expect(manager.hasActiveGrant, isTrue);
    expect(manager.snapshot.status, SeatLeaseStatus.active);

    // 1. Lose connection BEFORE expiry (at +40s, expiry is +150s).
    clock += 40;
    api.onHeartbeat = (_) async => throw _problem(0, 'aifina.network.offline');
    await expectLater(manager.ensureForWrite(), throwsA(isA<ProblemDetails>()));
    expect(manager.snapshot.status, SeatLeaseStatus.error);
    expect(manager.snapshot.expiresAtSecs, 1_800_000_150);
    expect(isSeatBlockedStatus(manager.snapshot.status), isTrue);

    // 2. Advance past expiry -> transitions cleanly to revoked / SEAT_LEASE_EXPIRED.
    clock = 1_800_000_150;
    manager.checkExpiry();
    expect(manager.snapshot.status, SeatLeaseStatus.revoked);
    expect(manager.snapshot.errorCode, 'SEAT_LEASE_EXPIRED');
    expect(manager.currentGrant, isNull);

    // 3. Unknown acquire outcome -> active() MUST be called before retry.
    api.calls.clear();
    api.onAcquire = (_, __) async => throw TimeoutException('lost acquire response');
    api.onActive = () async => <SeatSummary>[
          SeatSummary(leaseId: _kLease1, clientKind: 'flutter_desktop', expiresAtSecs: clock + 90),
        ];
    await expectLater(manager.acquire(), throwsA(isA<TimeoutException>()));
    expect(manager.acquireUnknown, isTrue);
    expect(manager.snapshot.activeCheckedBeforeRetry, isTrue);
    expect(manager.snapshot.occupiedCount, 1);

    // If active() fails on retry, acquire() MUST NOT be called!
    api.calls.clear();
    api.onActive = () async => throw _problem(503, 'aifina.infra.upstream_unavailable');
    await expectLater(manager.acquire(), throwsA(isA<ProblemDetails>()));
    expect(api.calls, <String>['active']);
    expect(manager.acquireUnknown, isTrue);

    // Once active() succeeds, acquire() proceeds AFTER active()!
    api.calls.clear();
    api.onActive = () async => <SeatSummary>[];
    api.onAcquire = (_, __) async => _grant(leaseId: _kLease2, fencingSeq: 2, expiresAtSecs: clock + 150);
    final SeatLeaseGrant recovered = await manager.acquire();
    expect(recovered.fencingSeq, 2);
    expect(api.calls, <String>['active', 'acquire']);
    expect(manager.acquireUnknown, isFalse);

    // 4. Exhausted (429), contested (409), revoked (403).
    api.onAcquire = (_, __) async => throw _problem(429, 'SEAT_POOL_EXHAUSTED');
    api.onActive = () async => <SeatSummary>[
          SeatSummary(leaseId: _kLease1, clientKind: 'web_browser', expiresAtSecs: clock + 60),
          SeatSummary(leaseId: _kLease2, clientKind: 'flutter_desktop', expiresAtSecs: clock + 120),
        ];
    await expectLater(manager.acquire(), throwsA(isA<ProblemDetails>()));
    expect(manager.snapshot.status, SeatLeaseStatus.exhausted);
    expect(manager.snapshot.occupiedCount, 2);
    expect(manager.snapshot.earliestExpirySecs, clock + 60);

    api.onAcquire = (_, __) async => throw _problem(409, 'SLOT_CONTESTED');
    await expectLater(manager.acquire(), throwsA(isA<ProblemDetails>()));
    expect(manager.snapshot.status, SeatLeaseStatus.contested);

    api.onAcquire = (_, __) async => throw _problem(403, 'SEAT_LEASE_INVALID');
    await expectLater(manager.acquire(), throwsA(isA<ProblemDetails>()));
    expect(manager.snapshot.status, SeatLeaseStatus.revoked);
  });

  testWidgets('y6_network_loss_preserves_edit_across_recreate_checks_revision_and_confirms_once', (
    WidgetTester tester,
  ) async {
    final _FakeSeatApi seatApi = _FakeSeatApi();
    final _FakeCloudPersonaApi api = _FakeCloudPersonaApi(seatApi);
    final ChiefWorkbenchSessionState session = ChiefWorkbenchSessionState();
    addTearDown(() => session.resetSeatState(release: false));

    // Seed initial active grant, then fail renewal BEFORE expiry on first post attempt.
    final int expiry = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 150;
    seatApi.onAcquire = (_, __) async => _grant(fencingSeq: 1, expiresAtSecs: expiry);
    seatApi.onHeartbeat = (_) async => throw _problem(0, 'aifina.network.offline');

    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(drafts: <PersonaJson>[_draft(revision: 1)]),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    // User opens line lookup (F4) and edits draft line resource (`wh-1 / var-a`).
    await tester.sendKeyEvent(LogicalKeyboardKey.f4);
    await tester.pump();
    await tester.tap(find.text('wh-1 / var-a'));
    await tester.pump();

    // Acquire seat directly so next post attempts heartbeat renewal and hits network drop.
    await session.seatManager!.acquire();
    await tester.tap(find.text('Post document'));
    await tester.pumpAndSettle();

    // Blocked! Zero post calls, draft kept, no token leak!
    expect(api.posted, isEmpty);
    expect(find.byKey(const ValueKey('seat_lease_banner')), findsOneWidget);
    expect(find.textContaining('Не удалось продлить аренду'), findsOneWidget);
    expect(find.textContaining(_kSecretToken), findsNothing);
    expect(session.seatRecoveryLock, isTrue);

    // Recreate widget (simulates resize / panel close / navigation return).
    await tester.pumpWidget(_wrap(const SizedBox.shrink()));
    await tester.pump();
    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(drafts: <PersonaJson>[_draft(revision: 1)]),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    expect(find.byKey(const ValueKey('seat_lease_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('seat_recover_btn')), findsOneWidget);

    // Network returns; server bumped revision r1 -> r2!
    seatApi.onAcquire = (_, __) async => _grant(leaseId: _kLease2, fencingSeq: 2, expiresAtSecs: expiry + 150);
    seatApi.onHeartbeat = (g) async => _grant(
          leaseId: g.leaseId,
          leaseToken: g.leaseToken,
          fencingSeq: g.fencingSeq,
          expiresAtSecs: expiry + 300,
        );
    api.onLoad = (screen, term) async {
      if (screen == 'studio.shell') {
        return <String, Object?>{
          'destinations': <Object?>[
            <String, Object?>{'role': 'chief_accountant', 'screenKey': _kSchemaId},
          ],
        };
      }
      return _page(drafts: <PersonaJson>[_draft(revision: 2)]);
    };

    await tester.tap(find.byKey(const ValueKey('seat_recover_btn')));
    await tester.pumpAndSettle();

    // Revision bump surfaced, local edit preserved, explicit confirm REQUIRED before posting!
    expect(find.textContaining('была r1, стала r2'), findsOneWidget);
    expect(find.byKey(const ValueKey('seat_confirm_post_btn')), findsOneWidget);
    expect(api.posted, isEmpty);
    final AfButton regularPost = tester.widget<AfButton>(
      find.ancestor(of: find.text('Post document'), matching: find.byType(AfButton)),
    );
    expect(regularPost.onPressed, isNull);

    // Confirm once -> exactly ONE post with fresh grant (fencingSeq: 2), rev 2, and preserved edit!
    await tester.tap(find.byKey(const ValueKey('seat_confirm_post_btn')));
    await tester.pumpAndSettle();
    expect(api.posted, hasLength(1));
    expect(api.posted.single.grant?.fencingSeq, 2);
    expect(api.posted.single.draft['revision'], 2);
    expect(
      (api.posted.single.draft['resources'] as PersonaJson)['line_1'],
      <String, Object?>{'scopeKind': 'STOCK_SKU', 'warehouseId': 'wh-1', 'itemVariantId': 'var-a'},
    );
  });

  testWidgets('y6_lost_post_confirmation_reconciles_journal_first_without_double_write', (
    WidgetTester tester,
  ) async {
    final _FakeSeatApi seatApi = _FakeSeatApi();
    final _FakeCloudPersonaApi api = _FakeCloudPersonaApi(seatApi);
    final ChiefWorkbenchSessionState session = ChiefWorkbenchSessionState();
    addTearDown(() => session.resetSeatState(release: false));

    final int expiry = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 150;
    seatApi.onAcquire = (_, __) async => _grant(fencingSeq: 1, expiresAtSecs: expiry);
    api.onPost = (_, __) async => throw TimeoutException('lost post response');
    api.onLoad = (screen, term) async {
      if (screen == 'studio.journal') {
        return <String, Object?>{
          'orgId': _kOrgA,
          'idempotencyKey': 'idem_s08_doc_1',
          'entries': <Object?>[
            <String, Object?>{'entryId': 'je_1', 'bookCode': 'RAS'},
          ],
        };
      }
      if (screen == 'studio.shell') {
        return <String, Object?>{
          'destinations': <Object?>[
            <String, Object?>{'role': 'chief_accountant', 'screenKey': _kSchemaId},
          ],
        };
      }
      return _page(drafts: const <PersonaJson>[]);
    };

    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    await tester.tap(find.text('Post document'));
    await tester.pumpAndSettle();

    // First post outcome is uncertain; persisted in session!
    expect(api.posted, hasLength(1));
    expect(session.pendingAttemptsByDoc[_kDocId]?['status'], 'uncertain');
    expect(find.textContaining('Проверяем результат'), findsWidgets);

    // Simulate seat loss while uncertain attempt is pending, then recreate widget.
    session.seatRecoveryLock = true;
    await tester.pumpWidget(_wrap(const SizedBox.shrink()));
    await tester.pump();
    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(drafts: const <PersonaJson>[]),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    expect(find.byKey(const ValueKey('seat_recover_btn')), findsOneWidget);
    api.callLog.clear();
    await tester.tap(find.byKey(const ValueKey('seat_recover_btn')));
    await tester.pumpAndSettle();

    // Journal reconciliation ran FIRST, seat re-acquired, and NO second write occurred!
    expect(api.callLog.first, 'load:studio.journal:$_kDocId');
    expect(api.posted, hasLength(1));
    expect(session.pendingAttemptsByDoc[_kDocId]?['status'], 'posted');
    expect(session.pendingAttemptsByDoc[_kDocId]?['journalEntryId'], 'je_1');
    expect(find.textContaining('je_1'), findsWidgets);
  });

  testWidgets('y6_negative_disappeared_draft_role_revoke_and_org_switch', (
    WidgetTester tester,
  ) async {
    final _FakeSeatApi seatApi = _FakeSeatApi();
    final _FakeCloudPersonaApi api = _FakeCloudPersonaApi(seatApi);
    final ChiefWorkbenchSessionState session = ChiefWorkbenchSessionState();
    addTearDown(() => session.resetSeatState(release: false));

    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(drafts: <PersonaJson>[_draft(id: _kDocId)]),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    // 1. Disappeared draft on recovery -> NO auto-substitution with `_kOtherDocId`.
    session.seatRecoveryLock = true;
    api.onLoad = (screen, term) async {
      if (screen == 'studio.shell') {
        return <String, Object?>{
          'destinations': <Object?>[
            <String, Object?>{'role': 'chief_accountant', 'screenKey': _kSchemaId},
          ],
        };
      }
      return _page(drafts: <PersonaJson>[_draft(id: _kOtherDocId)]);
    };
    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(drafts: <PersonaJson>[_draft(id: _kDocId)]),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('seat_recover_btn')));
    await tester.pumpAndSettle();
    expect(session.staleBlockedDocIds.contains(_kDocId), isTrue);
    expect(find.textContaining('больше не в очереди'), findsOneWidget);
    expect(api.posted, isEmpty);

    // 2. Role revoked on recovery -> releases seat and clears scoped data.
    seatApi.calls.clear();
    api.onLoad = (screen, term) async => <String, Object?>{'destinations': <Object?>[]};
    await tester.tap(find.byKey(const ValueKey('seat_recover_btn')));
    await tester.pumpAndSettle();
    expect(seatApi.calls.any((c) => c.startsWith('release:')), isTrue);
    expect(find.textContaining('Право проведения отозвано'), findsOneWidget);

    // 3. Org switch clears previous org state cleanly.
    session.staleBlockedDocIds.add(_kDocId);
    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(orgId: _kOrgB, drafts: <PersonaJson>[_draft(id: _kOtherDocId, orgId: _kOrgB)]),
      api: api,
      orgId: _kOrgB,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();
    expect(session.staleBlockedDocIds, isEmpty);
    expect(session.seatScopeOrgId, _kOrgB);
  });

  testWidgets('y6_seat_error_on_post_restores_draft_and_locks_recovery', (
    WidgetTester tester,
  ) async {
    final _FakeSeatApi seatApi = _FakeSeatApi();
    final _FakeCloudPersonaApi api = _FakeCloudPersonaApi(seatApi);
    final ChiefWorkbenchSessionState session = ChiefWorkbenchSessionState();
    addTearDown(() => session.resetSeatState(release: false));

    final int expiry = DateTime.now().millisecondsSinceEpoch ~/ 1000 + 150;
    seatApi.onAcquire = (_, __) async => _grant(fencingSeq: 1, expiresAtSecs: expiry);
    api.onPost = (_, __) async => throw _problem(403, 'SEAT_LEASE_INVALID');

    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(),
      api: api,
      orgId: _kOrgA,
      active: true,
      sessionState: session,
      bookmark: (_) {},
    )));
    await tester.pump();

    await tester.sendKeyEvent(LogicalKeyboardKey.f4);
    await tester.pump();
    await tester.tap(find.text('wh-1 / var-a'));
    await tester.pump();
    await tester.tap(find.text('Post document'));
    await tester.pumpAndSettle();

    expect(api.posted, hasLength(1));
    expect(session.seatRecoveryLock, isTrue);
    expect(session.seatSnapshot.status, SeatLeaseStatus.revoked);
    expect(session.savedDraftEditsByDoc.containsKey(_kDocId), isTrue);
    expect(find.byKey(const ValueKey('seat_recover_btn')), findsOneWidget);
  });

  testWidgets('sqlite_local_mode_posts_without_cloud_seat_lease', (WidgetTester tester) async {
    final _FakeNativeInvoker invoker = _FakeNativeInvoker();
    final NativePersonaTransport native = NativePersonaTransport(FrbNativeTransport(invoker));

    await tester.pumpWidget(_wrap(DetailSplitDocWorkbench(
      page: _page(
        drafts: <PersonaJson>[
          _draft(
            resources: <String, Object?>{
              'line_1': <String, Object?>{
                'scopeKind': 'STOCK_SKU',
                'warehouseId': 'wh-1',
                'itemVariantId': 'var-a',
              },
            },
          ),
        ],
      ),
      api: native,
      orgId: _kOrgA,
      active: true,
      bookmark: (_) {},
    )));
    await tester.pump();

    expect(find.byKey(const ValueKey('seat_lease_banner')), findsNothing);
    await tester.tap(find.text('Post document'));
    await tester.pumpAndSettle();

    expect(invoker.dispatched, hasLength(1));
    expect(invoker.dispatched.single['commandType'], 'docs.post_primary');
  });
}
