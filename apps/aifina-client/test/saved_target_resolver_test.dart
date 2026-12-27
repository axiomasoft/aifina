import 'dart:async';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/saved_target_resolver.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _actor1 = 'act_01J00000000000000000000001';
const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _doc184A = 'doc_01J00000000000000000000184';
const _doc184B = 'doc_01J0000000000000000000B184';

final class _FakeSavedTargetResolver implements SavedTargetResolver {
  _FakeSavedTargetResolver({required this.onResolve});

  final Future<SavedTargetResolution> Function(
    SavedTargetScope scope,
    String targetId,
    SavedTargetKind via,
  ) onResolve;
  final List<SavedTargetKind> vias = <SavedTargetKind>[];
  int calls = 0;

  @override
  Future<SavedTargetResolution> resolveTarget({
    required SavedTargetScope scope,
    required String targetId,
    required SavedTargetKind via,
  }) {
    calls++;
    vias.add(via);
    return onResolve(scope, targetId, via);
  }
}

PersonaJson _chiefShell(String orgId, {String permissionsVersion = 'p7'}) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['ledger', 'primary_docs'],
    'rowHeightPx': 28,
  };
  const owner = <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': <String>['cockpit', 'cash'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': chief,
    'destinations': <PersonaJson>[chief, owner],
    'help': <String>['Помощь по сохранённым целям.'],
  };
}

PersonaJson _chiefPage(String orgId, {String permissionsVersion = 'p7'}) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
  'role': 'chief_accountant',
  'permissionsVersion': permissionsVersion,
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'studio.chief_workbench',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': <String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'schemaId': 'studio.chief_workbench',
        'title': 'Chief',
        'root': <String, Object?>{
          'component': 'AfPage',
          'id': 'page_root',
          'children': <Object?>[],
        },
      },
    },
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

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets(
    'Z244 controller: unified re-resolution, zero substitution, dirty leave, org B isolation, cold-start and p8 hide',
    (t) async {
      const scopeAP7 = SavedTargetScope(
        actorId: _actor1,
        orgId: _orgA,
        role: 'chief_accountant',
        permissionsVersion: 'p7',
      );
      const scopeAP8 = SavedTargetScope(
        actorId: _actor1,
        orgId: _orgA,
        role: 'chief_accountant',
        permissionsVersion: 'p8',
      );
      const scopeBP7 = SavedTargetScope(
        actorId: _actor1,
        orgId: _orgB,
        role: 'chief_accountant',
        permissionsVersion: 'p7',
      );

      final ref184A = const SavedTargetRef(
        targetId: _doc184A,
        docNumber: '184',
        routeKey: 'primary_docs',
        version: 1,
        cachedLabel: 'ЗАКРЫТАЯ_ПОДПИСЬ_184_А',
        scope: scopeAP7,
      );
      final ref184B = const SavedTargetRef(
        targetId: _doc184B,
        docNumber: '184',
        routeKey: 'primary_docs',
        version: 1,
        cachedLabel: 'УПД №184 (Б)',
        scope: scopeBP7,
      );

      var allow184A = true;
      var substituteWrongId = false;
      final resolver = _FakeSavedTargetResolver(
        onResolve: (scope, targetId, via) async {
          if (scope.orgId == _orgA && targetId == _doc184A) {
            if (!allow184A || scope.permissionsVersion == 'p8') {
              return SavedTargetResolution(
                allowed: false,
                orgId: scope.orgId,
                targetId: targetId,
                permissionsVersion: scope.permissionsVersion,
                reason: 'Доступ к документу отозван.',
              );
            }
            if (substituteWrongId) {
              return SavedTargetResolution(
                allowed: true,
                orgId: _orgA,
                targetId: 'doc_OTHER_SUBSTITUTE',
                permissionsVersion: scope.permissionsVersion,
                resolvedLabel: 'ПОДМЕНА',
                resolvedVersion: 9,
              );
            }
            return SavedTargetResolution(
              allowed: true,
              orgId: _orgA,
              targetId: _doc184A,
              permissionsVersion: scope.permissionsVersion,
              resolvedLabel: 'УПД №184 Поставка',
              resolvedVersion: 1,
              routeKey: 'primary_docs',
            );
          }
          if (scope.orgId == _orgB && targetId == _doc184B) {
            return SavedTargetResolution(
              allowed: true,
              orgId: _orgB,
              targetId: _doc184B,
              permissionsVersion: scope.permissionsVersion,
              resolvedLabel: 'УПД №184 (Б)',
              resolvedVersion: 1,
              routeKey: 'primary_docs',
            );
          }
          return SavedTargetResolution(
            allowed: false,
            orgId: scope.orgId,
            targetId: targetId,
            permissionsVersion: scope.permissionsVersion,
          );
        },
      );

      final ctrl = SavedTargetController();
      ctrl.syncScope(scopeAP7);
      ctrl.pinFavorite(ref184A);
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('ЗАКРЫТАЯ_ПОДПИСЬ_184_А')));

      final closed = await ctrl.openFavorite(null, ref184A, onChanged: () {});
      expect(closed, isNull);
      expect(ctrl.status, SavedTargetStatus.unconfigured);

      expect((await ctrl.openFavorite(resolver, ref184A, onChanged: () {}))?.resolvedLabel, 'УПД №184 Поставка');
      expect((await ctrl.openRecent(resolver, ref184A, onChanged: () {}))?.resolvedLabel, 'УПД №184 Поставка');
      expect((await ctrl.openDeepLink(resolver, ref184A, onChanged: () {}))?.resolvedLabel, 'УПД №184 Поставка');

      ctrl.removeFavorite(_doc184A);
      expect(ctrl.currentFavorites, isEmpty);
      ctrl.pinFavorite(ref184A);

      substituteWrongId = true;
      expect(await ctrl.openDeepLink(resolver, ref184A, onChanged: () {}), isNull);
      expect(ctrl.status, SavedTargetStatus.denied);
      substituteWrongId = false;

      expect(ctrl.requestLeave(hasDirtyInput: true, userConfirmed: false), isFalse);
      expect(ctrl.requestLeave(hasDirtyInput: true, userConfirmed: true), isTrue);

      ctrl.syncScope(scopeBP7);
      expect(ctrl.currentFavorites, isEmpty);
      expect(ctrl.currentRecents, isEmpty);
      expect(await ctrl.openDeepLink(resolver, ref184A, onChanged: () {}), isNull);
      expect((await ctrl.openDeepLink(resolver, ref184B, onChanged: () {}))?.targetId, _doc184B);

      ctrl.clearOnLogoutOrColdStart();
      ctrl.syncScope(scopeAP7);
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('УПД №184 Поставка')));
      expect((await ctrl.openDeepLink(resolver, ref184A, onChanged: () {}))?.resolvedLabel, 'УПД №184 Поставка');

      allow184A = false;
      ctrl.syncScope(scopeAP8);
      expect(await ctrl.openFavorite(resolver, ref184A, onChanged: () {}), isNull);
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('УПД №184')));
    },
  );

  testWidgets(
    'Z244 shell interaction: AfDualPersonaShell pin/open/remove/re-add, dirty leave cancel, org B deny, p8 hide, 1365/1366/1367, Escape focus return, collapse clear',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      const scopeAP7 = SavedTargetScope(
        actorId: _actor1,
        orgId: _orgA,
        role: 'chief_accountant',
        permissionsVersion: 'p7',
      );
      final ref184A = const SavedTargetRef(
        targetId: _doc184A,
        docNumber: '184',
        routeKey: 'primary_docs',
        version: 1,
        cachedLabel: 'ЗАКРЫТАЯ_ПОДПИСЬ_184_А',
        scope: scopeAP7,
      );

      var currentOrg = _orgA;
      var permsVer = 'p7';
      var allow184A = true;
      Completer<void>? resumeGate;
      final resolver = _FakeSavedTargetResolver(
        onResolve: (scope, targetId, via) async {
          if (scope.orgId == _orgA && targetId == _doc184A && allow184A && scope.permissionsVersion == 'p7') {
            return SavedTargetResolution(
              allowed: true,
              orgId: _orgA,
              targetId: _doc184A,
              permissionsVersion: scope.permissionsVersion,
              resolvedLabel: 'УПД №184 Поставка',
              resolvedVersion: 1,
              routeKey: 'primary_docs',
            );
          }
          return SavedTargetResolution(
            allowed: false,
            orgId: scope.orgId,
            targetId: targetId,
            permissionsVersion: scope.permissionsVersion,
            reason: 'Сохранённая цель недоступна.',
          );
        },
      );

      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        final gate = resumeGate;
        if (gate != null) await gate.future;
        if (uri.path == '/api/v1/ui/shell') {
          return (statusCode: 200, body: _chiefShell(currentOrg, permissionsVersion: permsVer));
        }
        return (statusCode: 200, body: _chiefPage(currentOrg, permissionsVersion: permsVer));
      });

      // 1. Fail-closed inside shell when resolver is null.
      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          savedTargetActorId: _actor1,
          activeSavedTargetRef: ref184A,
          savedTargetDeepLink: ref184A,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_saved_targets_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_targets_panel')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('saved_targets_pin_active_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('ЗАКРЫТАЯ_ПОДПИСЬ_184_А'), findsNothing);
      await t.tap(find.byKey(const ValueKey('saved_fav_open_$_doc184A')));
      await t.pumpAndSettle();
      expect(find.textContaining('не подключён'), findsOneWidget);
      expect(find.textContaining('УПД №184 Поставка'), findsNothing);

      // 2. Wired resolver inside shell: pin, open via favorite, recent, deep link, remove & re-add.
      await t.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('shell_with_resolver'),
          api: api,
          orgId: _orgA,
          savedTargetActorId: _actor1,
          savedTargetResolver: resolver,
          activeSavedTargetRef: ref184A,
          savedTargetDeepLink: ref184A,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      await t.tap(find.byKey(const ValueKey('shell_saved_targets_toggle')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('saved_targets_pin_active_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('ЗАКРЫТАЯ_ПОДПИСЬ_184_А'), findsNothing);
      expect(find.text('Требуется проверка доступа'), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('saved_fav_open_$_doc184A')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_target_active_$_doc184A')), findsOneWidget);
      expect(find.textContaining('УПД №184 Поставка'), findsWidgets);
      expect(resolver.vias.last, SavedTargetKind.favorite);

      await t.tap(find.byKey(const ValueKey('saved_recent_open_$_doc184A')));
      await t.pumpAndSettle();
      expect(resolver.vias.last, SavedTargetKind.recent);

      await t.tap(find.byKey(const ValueKey('saved_targets_open_link_btn')));
      await t.pumpAndSettle();
      expect(resolver.vias.last, SavedTargetKind.deepLink);

      // Remove and re-add favorite via UI buttons.
      await t.tap(find.byKey(const ValueKey('saved_fav_remove_$_doc184A')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_favs_empty')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('saved_targets_pin_active_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_fav_open_$_doc184A')), findsOneWidget);

      // Widths 1365 / 1366 / 1367 px with panel open.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        expect(find.byKey(const ValueKey('saved_targets_panel')), findsOneWidget);
      }

      // Escape closes panel and restores focus to toggle button.
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_targets_panel')), findsNothing);
      final focused = FocusManager.instance.primaryFocus;
      expect(focused, isNotNull);
      expect(focused!.debugLabel, 'saved_targets_toggle');

      // Dirty leave cancel keeps input in A.
      await t.tap(find.byKey(const ValueKey('shell_correction_toggle')));
      await t.pumpAndSettle();
      final entryField = find.descendant(
        of: find.byType(CorrectionPanel),
        matching: find.byType(EditableText),
      ).first;
      await t.enterText(entryField, 'jrn_184_draft');
      await t.pumpAndSettle();
      await t.tap(find.text('Руководитель'));
      await t.pumpAndSettle();
      // Cancel switch -> stay in chief_accountant with draft kept!
      expect(find.byKey(const ValueKey('shell_switch_stay_btn')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('shell_switch_stay_btn')));
      await t.pumpAndSettle();
      expect(find.text('jrn_184_draft'), findsWidgets);

      // Re-open saved targets panel and test collapse clears pages & labels before first resumed frame.
      await t.tap(find.byKey(const ValueKey('shell_saved_targets_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_targets_panel')), findsOneWidget);
      resumeGate = Completer<void>();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      permsVer = 'p8';
      allow184A = false;
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('saved_targets_panel')), findsNothing);
      expect(find.textContaining('УПД №184 Поставка'), findsNothing);

      // After p8 revocation, old link is denied and label stays hidden.
      final gate = resumeGate;
      resumeGate = null;
      gate.complete();
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_saved_targets_toggle')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('saved_targets_open_link_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_targets_notice')), findsOneWidget);
      expect(find.textContaining('УПД №184 Поставка'), findsNothing);

      // Switch to org B: old org A link denied without substitution, zero org A favorites.
      currentOrg = _orgB;
      permsVer = 'p7';
      await t.pumpWidget(
        AfDualPersonaShell(
          key: const ValueKey('shell_org_b'),
          api: api,
          orgId: _orgB,
          savedTargetActorId: _actor1,
          savedTargetResolver: resolver,
          savedTargetDeepLink: ref184A,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('shell_saved_targets_toggle')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_favs_empty')), findsOneWidget);
      expect(find.byKey(const ValueKey('saved_recents_empty')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('saved_targets_open_link_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('saved_targets_notice')), findsOneWidget);
      expect(find.textContaining('УПД №184 Поставка'), findsNothing);
    },
  );
}
