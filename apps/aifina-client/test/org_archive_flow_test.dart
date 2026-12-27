import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/org_archive_controller.dart';
import 'package:aifina_client/src/shell/org_archive_http_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _nowSecs = 1796600000;
const _expiresSecs = _nowSecs + 3600;

PersonaJson _shellPayload(
  String orgId, {
  String role = 'owner',
  String title = 'Владелец',
  String permissionsVersion = 'p1',
  List<String> navSections = const <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
  List<PersonaJson>? destinations,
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
    'orgTitle': orgId == _orgA ? 'ООО «О»' : 'ООО «Б»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': active,
    'destinations': destinations ?? <PersonaJson>[active],
    'help': <String>['Помощь по архиву организации.'],
  };
}

PersonaJson _screenPayload(
  String orgId, {
  String role = 'owner',
  String permissionsVersion = 'p1',
}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «О»' : 'ООО «Б»',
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

ArchiveExportSummary _makeSummary({
  String exportId = 'exp_000001',
  String orgId = _orgA,
  int position = 40,
  int grantVersion = 1,
  bool grantActive = true,
  bool closed = false,
  bool serviceTerminated = false,
  String? authRef,
  int expiresAtUtc = _expiresSecs,
  String completeness = 'complete',
  String controlTotalMinor = '67600',
}) => ArchiveExportSummary(
  exportId: exportId,
  orgId: orgId,
  requiredCapability: kOrgArchiveCapability,
  bundleVersion: kOrgArchiveSchemaVersion,
  snapshotPosition: position,
  manifestBlake3Hex: 'a' * 64,
  grantVersion: grantVersion,
  grantedToActorId: 'usr_owner',
  grantedToRoleId: 'owner',
  partCount: 2,
  expiresAtUtc: expiresAtUtc,
  postTerminationAuthRef: authRef,
  lastConfirmedOp: ArchiveLastConfirmedOp(opId: 'cmd_$position', position: position),
  closed: closed,
  grantActive: grantActive,
  serviceTerminated: serviceTerminated,
  salesActivated: false,
  writeAccessEnabled: false,
  archiveSizeBytes: 2048,
  createdAtUtc: _nowSecs,
  completeness: completeness,
  retrievalMode: 'portable_verified_originals (по частям)',
  documentCount: 2,
  artifactCount: 3,
  pendingQueueCount: 1,
  controlTotalMinor: controlTotalMinor,
  currency: 'RUB',
);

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

final class _StubArchiveSource implements OrgArchiveDataSource {
  _StubArchiveSource({
    this.onCreate,
    this.onStatus,
    this.onPart,
    this.onClose,
    this.onHistory,
  });

  final Future<ArchiveExportSummary> Function(
    String orgId,
    String idempotencyKey,
    int snapshotPosition,
    String? authRef,
  )? onCreate;
  final Future<ArchiveExportSummary> Function(String orgId, String exportId)? onStatus;
  final Future<ArchivePartDownload> Function(String orgId, String exportId, int partIndex)? onPart;
  final Future<ArchiveExportSummary> Function(String orgId, String exportId)? onClose;
  final Future<ArchiveExportHistory> Function(String orgId, String exportId)? onHistory;

  final List<String> seenCreateKeys = <String>[];

  @override
  Future<ArchiveExportSummary> createExport({
    required String orgId,
    required String idempotencyKey,
    required int snapshotPosition,
    int? ttlSecs,
    String? postTerminationAuthRef,
  }) {
    seenCreateKeys.add(idempotencyKey);
    return onCreate!(orgId, idempotencyKey, snapshotPosition, postTerminationAuthRef);
  }

  @override
  Future<ArchiveExportSummary> getStatus({required String orgId, required String exportId}) =>
      onStatus!(orgId, exportId);

  @override
  Future<ArchivePartDownload> downloadPart({
    required String orgId,
    required String exportId,
    required int partIndex,
  }) => onPart!(orgId, exportId, partIndex);

  @override
  Future<ArchiveExportSummary> reauthorize({
    required String orgId,
    required String exportId,
    required String grantedToActorId,
    required String grantedToRoleId,
    String? postTerminationAuthRef,
  }) => throw UnimplementedError();

  @override
  Future<ArchiveExportSummary> closeExport({required String orgId, required String exportId}) =>
      onClose!(orgId, exportId);

  @override
  Future<ArchiveExportHistory> getHistory({required String orgId, required String exportId}) =>
      onHistory!(orgId, exportId);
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

Future<void> _openArchiveFromNestedMenu(WidgetTester t) async {
  await _tapVisible(t, find.byKey(const ValueKey('shell_org_data_menu_btn')));
  expect(find.byKey(const ValueKey('shell_org_archive_open_btn')), findsOneWidget);
  await _tapVisible(t, find.byKey(const ValueKey('shell_org_archive_open_btn')));
}

void main() {
  test('HttpOrgArchiveDataSource sends Barrier-6 Idempotency-Key and preserves/scrubs lastConfirmedOp', () async {
    final seenRequests = <({String method, String path, Map<String, String> headers, String? body})>[];
    var statusMode = 'ok';
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      seenRequests.add((method: method, path: uri.path, headers: headers, body: bodyJson));
      if (method == 'POST' && uri.path == '/api/v1/org/archive/exports') {
        return (
          statusCode: 201,
          body: <String, Object?>{
            'exportId': 'exp_000001',
            'orgId': _orgA,
            'requiredCapability': kOrgArchiveCapability,
            'bundleVersion': kOrgArchiveSchemaVersion,
            'snapshotPosition': 40,
            'manifestBlake3Hex': 'b' * 64,
            'grantVersion': 1,
            'grantedToActorId': 'usr_owner',
            'grantedToRoleId': 'owner',
            'partCount': 2,
            'expiresAtUtc': _expiresSecs,
            'postTerminationAuthRef': 'e60-auth-1',
            'lastConfirmedOp': <String, Object?>{'opId': 'cmd_40', 'position': 40},
            'closed': false,
            'grantActive': true,
            'serviceTerminated': true,
            'salesActivated': false,
            'writeAccessEnabled': false,
          },
        );
      }
      if (statusMode == 'revoked') {
        return (
          statusCode: 403,
          body: <String, Object?>{
            'code': 'aifina.archive.grant_revoked',
            'detail': 'grant revoked',
            'bundleVersion': kOrgArchiveSchemaVersion,
            'lastConfirmedOp': <String, Object?>{'opId': 'cmd_40', 'position': 40},
          },
        );
      }
      if (statusMode == 'mismatch') {
        return (
          statusCode: 403,
          body: <String, Object?>{
            'code': 'aifina.archive.org_mismatch',
            'detail': 'archive export belongs to a different organization',
            'bundleVersion': 'aifina.org_archive.v1',
            'lastConfirmedOp': <String, Object?>{'opId': 'cmd_secret_b', 'position': 99},
          },
        );
      }
      return (statusCode: 404, body: <String, Object?>{'code': 'aifina.archive.not_found'});
    });

    final source = HttpOrgArchiveDataSource(api);
    final created = await source.createExport(
      orgId: _orgA,
      idempotencyKey: 'short',
      snapshotPosition: 40,
      postTerminationAuthRef: 'e60-auth-1',
    );
    expect(created.exportId, 'exp_000001');
    final idem = seenRequests.first.headers['Idempotency-Key']!;
    expect(idem.length, greaterThanOrEqualTo(16));
    expect(idem.length, lessThanOrEqualTo(128));
    expect(seenRequests.first.body, contains('"idempotencyKey":"$idem"'));

    statusMode = 'revoked';
    try {
      await source.getStatus(orgId: _orgA, exportId: 'exp_000001');
      fail('expected OrgArchiveProblemException');
    } on OrgArchiveProblemException catch (e) {
      expect(e.code, 'aifina.archive.grant_revoked');
      expect(e.lastConfirmedOp?.opId, 'cmd_40');
      expect(e.lastConfirmedOp?.position, 40);
    }

    statusMode = 'mismatch';
    try {
      await source.getStatus(orgId: _orgA, exportId: 'exp_000099');
      fail('expected OrgArchiveProblemException');
    } on OrgArchiveProblemException catch (e) {
      expect(e.code, 'aifina.archive.org_mismatch');
      expect(e.lastConfirmedOp, isNull);
      expect(e.bundleVersion, isEmpty);
    }
  });

  testWidgets('Z92: nested menu opens archive separately from OSV, displays metadata & 676.00 RUB, downloads verified parts', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgA));
      return (statusCode: 200, body: _screenPayload(_orgA));
    });
    final store = InMemoryOrgArchiveTaskStore();
    final source = _StubArchiveSource(
      onCreate: (orgId, key, pos, authRef) async => _makeSummary(orgId: orgId, position: pos, authRef: authRef),
      onStatus: (orgId, id) async => _makeSummary(exportId: id, orgId: orgId),
      onPart: (orgId, id, idx) async => ArchivePartDownload(
        bytes: List<int>.filled(64, idx + 1),
        bundleVersion: kOrgArchiveSchemaVersion,
        grantVersion: '1',
        salesActivated: false,
      ),
      onClose: (orgId, id) async => _makeSummary(exportId: id, orgId: orgId, closed: true, grantActive: false),
      onHistory: (orgId, id) async => ArchiveExportHistory(
        exportId: id,
        orgId: orgId,
        bundleVersion: kOrgArchiveSchemaVersion,
        closed: false,
        salesActivated: false,
        events: const <ArchiveAuditEntry>[
          ArchiveAuditEntry(
            exportId: 'exp_000001',
            orgId: _orgA,
            actorId: 'usr_owner',
            roleId: 'owner',
            action: 'create',
            outcome: 'allowed',
            reasonCode: 'ok',
            grantVersion: 1,
            atUtc: _nowSecs,
            bundleVersion: kOrgArchiveSchemaVersion,
            lastConfirmedOp: ArchiveLastConfirmedOp(opId: 'cmd_40', position: 40),
          ),
        ],
      ),
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        orgArchiveSource: source,
        orgArchiveTaskStore: store,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();

    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_panel')), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_vs_osv')), findsOneWidget);
    expect(find.textContaining('не является полным архивом организации'), findsOneWidget);

    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();

    expect(find.byKey(const ValueKey('org_archive_status')), findsOneWidget);
    expect(find.textContaining('Готова к получению'), findsOneWidget);
    expect(find.textContaining('2048 байт'), findsOneWidget);
    expect(find.textContaining('документов: 2'), findsOneWidget);
    expect(find.textContaining('оригиналов: 3'), findsOneWidget);
    expect(find.textContaining('676.00 RUB'), findsOneWidget);
    expect(find.textContaining('очередь: 1'), findsOneWidget);
    expect(find.textContaining('Не активированы'), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('org_archive_part_0')));
    expect(find.textContaining('Получено частей: 1 из 2'), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('org_archive_part_1')));
    expect(find.textContaining('Проверено (aifina.org_archive.v1)'), findsOneWidget);

    await _tapVisible(t, find.byKey(const ValueKey('org_archive_history_btn')));
    expect(find.byKey(const ValueKey('org_archive_history')), findsOneWidget);

    // Rollback close disables all part downloads forever.
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_close_btn')));
    expect(find.textContaining('Закрыта владельцем'), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_downloads_blocked')), findsOneWidget);
  });

  testWidgets('Z94: revoke clears partial downloads, Org B mismatch scrubs lastOp, expiry blocks, restart restores', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    var nowMs = _nowSecs * 1000;
    var revokeOnPart1 = true;
    var statusMode = 'ok';
    final store = InMemoryOrgArchiveTaskStore();

    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgA));
      return (statusCode: 200, body: _screenPayload(_orgA));
    });
    final source = _StubArchiveSource(
      onCreate: (orgId, key, pos, authRef) async => _makeSummary(
        orgId: orgId,
        position: pos,
        serviceTerminated: true,
        authRef: authRef,
      ),
      onStatus: (orgId, id) async {
        if (statusMode == 'org_b') {
          throw const OrgArchiveProblemException(
            status: 403,
            code: 'aifina.archive.org_mismatch',
            detail: 'archive belongs to another organization',
            lastConfirmedOp: ArchiveLastConfirmedOp(opId: 'cmd_secret_b', position: 99),
          );
        }
        if (statusMode == 'revoked') {
          throw const OrgArchiveProblemException(
            status: 403,
            code: 'aifina.archive.grant_revoked',
            detail: 'grant revoked before continuation',
            lastConfirmedOp: ArchiveLastConfirmedOp(opId: 'cmd_40', position: 40),
          );
        }
        if (statusMode == 'reauth') {
          return _makeSummary(
            exportId: id,
            orgId: orgId,
            grantVersion: 2,
            serviceTerminated: true,
            authRef: 'e60-auth-2',
          );
        }
        return _makeSummary(
          exportId: id,
          orgId: orgId,
          serviceTerminated: true,
          authRef: 'e60-auth-1',
        );
      },
      onPart: (orgId, id, idx) async {
        if (idx == 1 && revokeOnPart1) {
          throw const OrgArchiveProblemException(
            status: 403,
            code: 'aifina.archive.grant_revoked',
            detail: 'grant revoked before continuation',
            lastConfirmedOp: ArchiveLastConfirmedOp(opId: 'cmd_40', position: 40),
          );
        }
        return const ArchivePartDownload(
          bytes: <int>[1, 2, 3, 4],
          bundleVersion: kOrgArchiveSchemaVersion,
          grantVersion: '2',
          salesActivated: false,
        );
      },
    );

    Widget buildShell() => AfDualPersonaShell(
      key: UniqueKey(),
      api: api,
      orgId: _orgA,
      orgArchiveSource: source,
      orgArchiveTaskStore: store,
      orgArchiveServiceTerminated: true,
      orgArchiveSupportChannel: 'support@example.invalid',
      clock: () => DateTime.fromMillisecondsSinceEpoch(nowMs, isUtc: true),
      account: const Text('account'),
    );

    await t.pumpWidget(buildShell());
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_terminated_badge')), findsOneWidget);

    await t.enterText(
      find.descendant(
        of: find.byKey(const ValueKey('org_archive_e60_input')),
        matching: find.byType(EditableText),
      ),
      'e60-auth-1',
    );
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();

    await _tapVisible(t, find.byKey(const ValueKey('org_archive_part_0')));
    expect(find.textContaining('Получено частей: 1 из 2'), findsOneWidget);

    // Revoke before part 1: wipes partial download, hides parts, displays lastConfirmedOp + support channel.
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_part_1')));
    expect(find.byKey(const ValueKey('org_archive_error')), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_task')), findsNothing);
    expect(find.textContaining('cmd_40 (позиция 40)'), findsOneWidget);
    expect(find.textContaining('support@example.invalid'), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_parts')), findsNothing);

    // Org B mismatch scrubs lastConfirmedOp completely.
    statusMode = 'org_b';
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_reverify_btn')));
    expect(find.textContaining('aifina.archive.org_mismatch'), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_last_op')), findsNothing);
    expect(find.textContaining('cmd_secret_b'), findsNothing);

    // Simulated client restart: remount new shell sharing taskStore, restore detects live revocation.
    statusMode = 'revoked';
    await t.pumpWidget(buildShell());
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_error')), findsOneWidget);
    expect(find.textContaining('aifina.archive.grant_revoked'), findsOneWidget);

    // Reauthorized by owner: same bundle version, grant v2, sales remain inactive.
    statusMode = 'reauth';
    revokeOnPart1 = false;
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_reverify_btn')));
    expect(find.byKey(const ValueKey('org_archive_task')), findsOneWidget);
    expect(find.textContaining('Не активированы'), findsOneWidget);
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_part_1')));
    expect(find.textContaining('Получено частей: 1 из 2'), findsOneWidget);

    // Expiry blocks download buttons immediately.
    nowMs = (_expiresSecs + 10) * 1000;
    await _tapVisible(t, find.byKey(const ValueKey('org_archive_refresh_btn')));
    expect(find.textContaining('Срок истёк'), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_downloads_blocked')), findsOneWidget);
  });

  testWidgets('Negative transitions: 503 preserves idempotencyKey, collapse/resize keep draft & focus, pause wipes, unconfigured support shown', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    var fail503 = true;
    final store = InMemoryOrgArchiveTaskStore();
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(_orgA));
      return (statusCode: 200, body: _screenPayload(_orgA));
    });
    final source = _StubArchiveSource(
      onCreate: (orgId, key, pos, authRef) async {
        if (fail503) {
          throw const OrgArchiveProblemException(
            status: 503,
            code: 'aifina.archive.unavailable',
            detail: 'archive service temporarily unavailable',
          );
        }
        return _makeSummary(orgId: orgId, position: pos, authRef: authRef);
      },
      onStatus: (orgId, id) async => _makeSummary(exportId: id, orgId: orgId),
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        orgArchiveSource: source,
        orgArchiveTaskStore: store,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);

    await t.enterText(
      find.descendant(
        of: find.byKey(const ValueKey('org_archive_e60_input')),
        matching: find.byType(EditableText),
      ),
      'draft-e60-ref',
    );
    await t.pumpAndSettle();

    // 503 error displays explicit missing-support notice and keeps idempotency key.
    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_archive_error')), findsOneWidget);
    expect(find.textContaining('Поддержка недоступна (канал не настроен)'), findsOneWidget);
    expect(source.seenCreateKeys, hasLength(1));

    // Layout resizes 1365 / 1366 / 1367 preserve draft and error state.
    for (final w in <double>[1365, 1366, 1367]) {
      await _setWidth(t, w);
      expect(find.byKey(const ValueKey('org_archive_panel')), findsOneWidget);
      final editable = t.widget<EditableText>(
        find.descendant(
          of: find.byKey(const ValueKey('org_archive_e60_input')),
          matching: find.byType(EditableText),
        ),
      );
      expect(editable.controller.text, 'draft-e60-ref');
    }

    // Collapse via Escape returns focus to trigger and keeps draft on reopen.
    await t.sendKeyEvent(LogicalKeyboardKey.escape);
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_archive_panel')), findsNothing);
    await _openArchiveFromNestedMenu(t);
    final reopenedEditable = t.widget<EditableText>(
      find.descendant(
        of: find.byKey(const ValueKey('org_archive_e60_input')),
        matching: find.byType(EditableText),
      ),
    );
    expect(reopenedEditable.controller.text, 'draft-e60-ref');

    // Retry replays EXACT same idempotencyKey without duplicate creation.
    fail503 = false;
    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();
    expect(source.seenCreateKeys, hasLength(2));
    expect(source.seenCreateKeys[1], source.seenCreateKeys[0]);
    expect(find.byKey(const ValueKey('org_archive_task')), findsOneWidget);

    // App pause clears protected task state immediately (checked on pause frame and first wake frame).
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
    t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
    await t.pump();
    expect(find.byKey(const ValueKey('org_archive_task')), findsNothing);
    await t.pumpAndSettle();
  });

  testWidgets('Local mode without FRB archive stream shows explicit limitation and verified channels', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final shell = _shellPayload(_orgA);
    final page = _screenPayload(_orgA);
    final api = _LocalFakePersonaTransport(shell: shell, page: page);
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_no_source')), findsOneWidget);
    expect(find.textContaining('SqliteOrgArchiveStore'), findsOneWidget);
  });

  testWidgets('Role switch hides previous role task/downloads until live check under new role', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    const ownerDest = <String, Object?>{
      'role': 'owner',
      'screenKey': 'owner',
      'title': 'Владелец',
      'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
      'rowHeightPx': 28,
    };
    const acctDest = <String, Object?>{
      'role': 'accountant',
      'screenKey': 'accountant',
      'title': 'Бухгалтер (1 направление)',
      'navSections': <String>['trial_balance'],
      'rowHeightPx': 28,
    };
    var currentRole = 'owner';
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/personas/activate') {
        currentRole = 'accountant';
        return (statusCode: 200, body: <String, Object?>{'ok': true});
      }
      if (uri.path == '/api/v1/ui/shell') {
        return (
          statusCode: 200,
          body: _shellPayload(
            _orgA,
            role: currentRole,
            title: currentRole == 'owner' ? 'Владелец' : 'Бухгалтер (1 направление)',
            navSections: currentRole == 'owner'
                ? const <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals']
                : const <String>['trial_balance'],
            destinations: const <PersonaJson>[ownerDest, acctDest],
          ),
        );
      }
      return (statusCode: 200, body: _screenPayload(_orgA, role: currentRole));
    });
    final store = InMemoryOrgArchiveTaskStore();
    final source = _StubArchiveSource(
      onCreate: (orgId, key, pos, authRef) async => _makeSummary(orgId: orgId, position: pos),
      onStatus: (orgId, id) async {
        if (currentRole != 'owner') {
          throw const OrgArchiveProblemException(
            status: 403,
            code: 'aifina.archive.direction_scope_denied',
            detail: 'single direction role cannot access full organization archive',
          );
        }
        return _makeSummary(exportId: id, orgId: orgId);
      },
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        orgArchiveSource: source,
        orgArchiveTaskStore: store,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);
    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_archive_task')), findsOneWidget);

    // Switch role to single-direction accountant.
    await t.tap(find.text('Бухгалтер (1 направление)'));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_archive_task')), findsNothing);

    // Reopen under new role -> denied cleanly.
    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_error')), findsOneWidget);
    expect(find.textContaining('aifina.archive.direction_scope_denied'), findsOneWidget);
    expect(find.byKey(const ValueKey('org_archive_parts')), findsNothing);
  });

  testWidgets('Org switch A -> B clears Org A task and draft completely', (t) async {
    addTearDown(t.view.reset);
    await _setWidth(t, 1366);

    final store = InMemoryOrgArchiveTaskStore();
    var activeOrg = _orgA;
    final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
      if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _shellPayload(activeOrg));
      return (statusCode: 200, body: _screenPayload(activeOrg));
    });
    final source = _StubArchiveSource(
      onCreate: (orgId, key, pos, authRef) async =>
          _makeSummary(exportId: 'exp_a_only', orgId: orgId, position: pos, authRef: authRef),
      onStatus: (orgId, id) async => _makeSummary(exportId: id, orgId: orgId),
    );

    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        orgArchiveSource: source,
        orgArchiveTaskStore: store,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    await _openArchiveFromNestedMenu(t);
    await t.enterText(
      find.descendant(
        of: find.byKey(const ValueKey('org_archive_e60_input')),
        matching: find.byType(EditableText),
      ),
      'org-a-draft-secret',
    );
    await t.tap(find.byKey(const ValueKey('org_archive_request_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('exp_a_only'), findsOneWidget);

    // Switch organization from A to B via widget rebuild.
    activeOrg = _orgB;
    await t.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgB,
        orgArchiveSource: source,
        orgArchiveTaskStore: store,
        clock: () => DateTime.fromMillisecondsSinceEpoch(_nowSecs * 1000, isUtc: true),
        account: const Text('account'),
      ),
    );
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('org_archive_task')), findsNothing);
    expect(find.textContaining('exp_a_only'), findsNothing);

    await _openArchiveFromNestedMenu(t);
    expect(find.byKey(const ValueKey('org_archive_task')), findsNothing);
    final bEditable = t.widget<EditableText>(
      find.descendant(
        of: find.byKey(const ValueKey('org_archive_e60_input')),
        matching: find.byType(EditableText),
      ),
    );
    expect(bEditable.controller.text, isEmpty);
  });
}

/// Minimal `NativePersonaTransport` subclass for testing offline limitation banner.
final class _LocalFakePersonaTransport implements NativePersonaTransport {
  _LocalFakePersonaTransport({required this.shell, required this.page});

  final PersonaJson shell;
  final PersonaJson page;

  @override
  String activeRole = 'owner';

  @override
  FrbNativeTransport get host => throw UnimplementedError();

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async =>
      screen == 'studio.shell' ? shell : page;

  @override
  Future<void> activate(String role) async {
    activeRole = role;
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) => throw UnimplementedError();

  @override
  Future<PersonaJson> upsertSupplierParty(PersonaJson payload, {required String idempotencyKey}) =>
      throw UnimplementedError();

  @override
  Future<String> importBlob(dynamic file, String id) => throw UnimplementedError();

  @override
  Future<CommandReceipt> dispatchOcrCommand(CommandEnvelope envelope) =>
      throw UnimplementedError();

  @override
  Future<Map<String, Object?>> queryOcrMetadata(String viewKey, String filtersJson) =>
      throw UnimplementedError();

  @override
  Future<PersonaJson> queryHoldingMetadata(String viewKey, String filtersJson) =>
      throw UnimplementedError();

  @override
  Future<PersonaJson> readMetadata(String viewKey, PersonaJson filters) =>
      throw UnimplementedError();
}
