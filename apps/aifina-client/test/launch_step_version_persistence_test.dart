import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _docId = 'doc_01J0000000000000000000017';

PersonaJson _shellPayload({String orgId = _orgA}) => <String, Object?>{
      'orgId': orgId,
      'orgTitle': orgId == _orgA ? 'ООО «Север»' : 'ООО «Юг»',
      'period': '2026-12',
      'freshness': 'Снимок s7 · 2026-12-21',
      'active': const <String, Object?>{
        'role': 'owner',
        'screenKey': 'studio.owner_cockpit',
        'title': 'Руководитель',
        'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
      },
      'destinations': const <Object?>[
        <String, Object?>{
          'role': 'owner',
          'screenKey': 'studio.owner_cockpit',
          'title': 'Руководитель',
          'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
        },
        <String, Object?>{
          'role': 'chief_accountant',
          'screenKey': 'studio.chief_workbench',
          'title': 'Главный бухгалтер',
          'navSections': <String>['ledger', 'primary_docs'],
        },
      ],
    };

PersonaJson _ownerScreen({String orgId = _orgA}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final page = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  page['orgId'] = orgId;
  return page;
}

final class _FakePersonaTransport implements PersonaTransport {
  _FakePersonaTransport({this.orgId = _orgA});
  String orgId;

  @override
  Future<void> activate(String role) async {}

  @override
  Future<PersonaJson> load(String screen, [String term = '']) async {
    if (screen == 'studio.shell') return _shellPayload(orgId: orgId);
    if (screen == 'studio.owner_cockpit') {
      return <String, Object?>{
        'orgId': orgId,
        'screen': _ownerScreen(orgId: orgId),
        'approvals': const <Object?>[],
      };
    }
    return <String, Object?>{'orgId': orgId, 'items': const <Object?>[]};
  }

  @override
  Future<PersonaJson> postDraft(PersonaJson draft) async => const <String, Object?>{};
}

final class _FakeLaunchStepSource implements LaunchStepChecklistSource {
  _FakeLaunchStepSource({
    required this.store,
    this.version = '3',
    this.sourceAvailable = true,
  });

  final FileLaunchStepChecklistStore store;
  String objectId = _docId;
  String objectLabel = 'Договор №17';
  String version;
  bool sourceAvailable;
  Object? readError;
  Object? verifyError;
  LaunchStepVerificationResult? nextVerifyResult;
  Completer<LaunchStepVerificationResult>? pendingVerify;
  int verifyCalls = 0;

  @override
  Future<LaunchStepVerificationRecord?> loadSaved({
    required String orgId,
    required String role,
  }) async =>
      store.load(orgId: orgId, role: role);

  @override
  Future<void> saveVerified(LaunchStepVerificationRecord record) async => store.save(record);

  @override
  Future<void> clearSaved({required String orgId, required String role}) async =>
      store.clear(orgId: orgId, role: role);

  @override
  Future<({String objectId, String version, bool sourceAvailable, String label})?> readCurrentObject({
    required String orgId,
    required String role,
  }) async {
    if (readError != null) throw readError!;
    return (
      objectId: objectId,
      version: version,
      sourceAvailable: sourceAvailable,
      label: objectLabel,
    );
  }

  @override
  Future<LaunchStepVerificationResult> verifyObjectVersion({
    required String orgId,
    required String role,
    required String objectId,
    required String version,
  }) async {
    verifyCalls += 1;
    if (pendingVerify != null) {
      final c = pendingVerify!;
      pendingVerify = null;
      return c.future;
    }
    if (verifyError != null) throw verifyError!;
    if (nextVerifyResult != null) return nextVerifyResult!;
    return LaunchStepVerificationResult(
      passed: true,
      objectId: objectId,
      version: version,
      resultRef: 'chk_v${version}_ok',
      message: 'Проверено',
      checkedAtUtcMs: 1766812800000,
    );
  }
}

void main() {
  testWidgets('F15: error keeps step open, v3 check persists across restart, v4 requires recheck', (t) async {
    final root = Directory.systemTemp.createTempSync('a14_f15_flow_');
    addTearDown(() => root.deleteSync(recursive: true));
    final store = FileLaunchStepChecklistStore(root.path);
    final source = _FakeLaunchStepSource(store: store, version: '3');

    await t.binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(() => t.binding.setSurfaceSize(null));

    // Session 1: open checklist -> open card does not mark verified.
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: _FakePersonaTransport(),
          orgId: _orgA,
          account: const Text('Карточка документа'),
          launchStepSource: source,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();

    expect(find.textContaining('○ Проверить документ · версия 3'), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_saved_result_link')), findsNothing);

    // First check fails -> step stays open, button becomes "Проверить ещё раз".
    source.nextVerifyResult = const LaunchStepVerificationResult(
      passed: false,
      objectId: _docId,
      version: '3',
      message: 'Сумма расходится с основанием.',
    );
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('○ Проверить документ · версия 3'), findsOneWidget);
    expect(find.textContaining('Сумма расходится с основанием.'), findsOneWidget);
    expect(find.text('Проверить ещё раз'), findsOneWidget);
    expect(store.load(orgId: _orgA, role: 'owner'), isNull);

    // Fix & re-check version 3 -> persisted with resultRef and marked ✓.
    source.nextVerifyResult = null;
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('✓ Проверить документ · версия 3'), findsOneWidget);
    expect(find.text('Итог проверки версии 3: chk_v3_ok'), findsOneWidget);
    expect(store.load(orgId: _orgA, role: 'owner')?.verifiedVersion, '3');

    await t.tap(find.byKey(const ValueKey('checklist_saved_result_link')));
    await t.pumpAndSettle();
    expect(find.text('Открыт сохранённый итог: chk_v3_ok'), findsOneWidget);

    // Restart shell from scratch using the same file store.
    await t.pumpWidget(
      AfAppRoot(
        key: UniqueKey(),
        home: AfDualPersonaShell(
          api: _FakePersonaTransport(),
          orgId: _orgA,
          account: const Text('Карточка документа'),
          launchStepSource: source,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();
    expect(find.textContaining('✓ Проверить документ · версия 3'), findsOneWidget);
    expect(find.text('Итог проверки версии 3: chk_v3_ok'), findsOneWidget);

    // Move to version 4 -> v3 confirmation does NOT cover v4, returns "Проверить ещё раз".
    source.version = '4';
    await t.tap(find.byKey(const ValueKey('checklist_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('○ Проверить документ · версия 4'), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_stale_version_notice')), findsOneWidget);
    expect(find.text('Предыдущий итог версии 3: chk_v3_ok'), findsOneWidget);
    expect(find.text('Проверить ещё раз'), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('A14: missing source removes success checkmark; mismatched verify version is rejected', (t) async {
    final root = Directory.systemTemp.createTempSync('a14_missing_src_');
    addTearDown(() => root.deleteSync(recursive: true));
    final store = FileLaunchStepChecklistStore(root.path);
    store.save(
      const LaunchStepVerificationRecord(
        orgId: _orgA,
        role: 'owner',
        objectId: _docId,
        verifiedVersion: '3',
        resultRef: 'chk_v3_ok',
      ),
    );
    final source = _FakeLaunchStepSource(store: store, version: '3', sourceAvailable: true);

    await t.binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(() => t.binding.setSurfaceSize(null));

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: _FakePersonaTransport(),
          orgId: _orgA,
          account: const Text('Карточка'),
          launchStepSource: source,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();
    expect(find.textContaining('✓ Проверить документ · версия 3'), findsOneWidget);

    // Source disappears -> checkmark removed immediately.
    source.sourceAvailable = false;
    await t.tap(find.byKey(const ValueKey('checklist_refresh_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('○ Проверить документ · версия 3'), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_source_missing_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_saved_result_link')), findsNothing);

    // Source returns on version 4, verify returns stale version 3 -> rejected!
    source.sourceAvailable = true;
    source.version = '4';
    source.nextVerifyResult = const LaunchStepVerificationResult(
      passed: true,
      objectId: _docId,
      version: '3',
      resultRef: 'chk_v3_stale',
    );
    await t.tap(find.byKey(const ValueKey('checklist_refresh_btn')));
    await t.pumpAndSettle();
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pumpAndSettle();
    expect(find.textContaining('○ Проверить документ · версия 4'), findsOneWidget);
    expect(find.textContaining('ожидалась версия 4'), findsOneWidget);
    expect(store.load(orgId: _orgA, role: 'owner')?.verifiedVersion, '3');

    // 403/503 during verify clears displayed checkmark cleanly.
    source.verifyError = const ProblemDetails(
      type: 'urn:aifina:problem:auth:forbidden',
      code: 'aifina.auth.forbidden',
      status: 403,
      title: 'Forbidden',
      detail: 'access denied',
    );
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('checklist_source_missing_notice')), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_saved_result_link')), findsNothing);
    expect(t.takeException(), isNull);
  });

  testWidgets('A14: opening account card without source never marks verification complete', (t) async {
    await t.binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(() => t.binding.setSurfaceSize(null));

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: _FakePersonaTransport(),
          orgId: _orgA,
          account: const Text('Карточка'),
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Account card'));
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();

    expect(find.text('✓ Открыть карточку'), findsOneWidget);
    expect(find.text('○ Проверить документ'), findsOneWidget);
    expect(find.byKey(const ValueKey('checklist_no_source_notice')), findsOneWidget);
    expect(t.takeException(), isNull);
  });

  testWidgets('A14: in-flight check survives panel close/resize and ignores stale reply after org switch', (t) async {
    final root = Directory.systemTemp.createTempSync('a14_lifecycle_');
    addTearDown(() => root.deleteSync(recursive: true));
    final store = FileLaunchStepChecklistStore(root.path);
    final source = _FakeLaunchStepSource(store: store, version: '3');
    final transport = _FakePersonaTransport(orgId: _orgA);

    await t.binding.setSurfaceSize(const Size(1440, 900));
    addTearDown(() => t.binding.setSurfaceSize(null));

    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _orgA,
          account: const Text('Карточка'),
          launchStepSource: source,
        ),
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();

    // Pending check survives panel toggle and resize.
    final pending = Completer<LaunchStepVerificationResult>();
    source.pendingVerify = pending;
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pump();
    await t.tap(find.text('Первые шаги')); // close panel
    await t.pump();
    await t.binding.setSurfaceSize(const Size(960, 720));
    await t.pump();
    pending.complete(
      const LaunchStepVerificationResult(
        passed: true,
        objectId: _docId,
        version: '3',
        resultRef: 'chk_v3_after_resize',
      ),
    );
    await t.pumpAndSettle();
    await t.tap(find.text('Первые шаги')); // reopen panel
    await t.pumpAndSettle();
    expect(find.textContaining('✓ Проверить документ · версия 3'), findsOneWidget);
    expect(find.text('Итог проверки версии 3: chk_v3_after_resize'), findsOneWidget);

    // Switch org A -> org B during pending check: stale reply must NOT apply to org B!
    source.version = '4';
    await t.tap(find.byKey(const ValueKey('checklist_refresh_btn')));
    await t.pumpAndSettle();
    final stale = Completer<LaunchStepVerificationResult>();
    source.pendingVerify = stale;
    await t.tap(find.byKey(const ValueKey('checklist_verify_btn')));
    await t.pump();

    transport.orgId = _orgB;
    await t.pumpWidget(
      AfAppRoot(
        home: AfDualPersonaShell(
          api: transport,
          orgId: _orgB,
          account: const Text('Карточка'),
          launchStepSource: source,
        ),
      ),
    );
    await t.pumpAndSettle();
    stale.complete(
      const LaunchStepVerificationResult(
        passed: true,
        objectId: _docId,
        version: '4',
        resultRef: 'chk_stale_org_a',
      ),
    );
    await t.pumpAndSettle();
    expect(store.load(orgId: _orgB, role: 'owner'), isNull);
    await t.tap(find.text('Первые шаги'));
    await t.pumpAndSettle();
    expect(find.textContaining('○ Проверить документ · версия 4'), findsOneWidget);
    expect(find.textContaining('chk_stale_org_a'), findsNothing);
    expect(t.takeException(), isNull);
  });

  test('LaunchStepVerificationRecord enforces org/role scoping, rejects secrets and unversioned legacy flags', () {
    final root = Directory.systemTemp.createTempSync('a14_record_');
    addTearDown(() => root.deleteSync(recursive: true));
    final store = FileLaunchStepChecklistStore(root.path);

    store.save(
      const LaunchStepVerificationRecord(
        orgId: _orgA,
        role: 'owner',
        objectId: _docId,
        verifiedVersion: '3',
        resultRef: 'chk_v3_01',
      ),
    );
    expect(store.load(orgId: _orgA, role: 'owner')?.verifiedVersion, '3');
    expect(store.load(orgId: _orgB, role: 'owner'), isNull);
    expect(store.load(orgId: _orgA, role: 'chief_accountant'), isNull);

    // Reject secrets in JSON.
    final withSecret = jsonEncode(<String, Object?>{
      'schemaVersion': 1,
      'orgId': _orgA,
      'role': 'owner',
      'objectId': _docId,
      'verifiedVersion': '3',
      'resultRef': 'chk_v3_01',
      'token': 'should-not-be-here',
    });
    expect(LaunchStepVerificationRecord.tryParse(withSecret, expectedOrgId: _orgA, expectedRole: 'owner'), isNull);

    // Reject unversioned legacy flag.
    final unversioned = jsonEncode(<String, Object?>{
      'orgId': _orgA,
      'role': 'owner',
      'objectId': _docId,
      'reviewed': true,
    });
    expect(LaunchStepVerificationRecord.tryParse(unversioned, expectedOrgId: _orgA, expectedRole: 'owner'), isNull);

    // Accept minimal legacy versioned record without schemaVersion (int version).
    final legacyVersioned = jsonEncode(<String, Object?>{
      'orgId': _orgA,
      'role': 'owner',
      'objectId': _docId,
      'verifiedVersion': 3,
      'resultRef': 'chk_legacy_3',
    });
    final parsed = LaunchStepVerificationRecord.tryParse(
      legacyVersioned,
      expectedOrgId: _orgA,
      expectedRole: 'owner',
    );
    expect(parsed?.verifiedVersion, '3');
    expect(parsed?.resultRef, 'chk_legacy_3');
  });
}
