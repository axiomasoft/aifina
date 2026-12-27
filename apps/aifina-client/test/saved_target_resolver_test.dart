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
  int calls = 0;

  @override
  Future<SavedTargetResolution> resolveTarget({
    required SavedTargetScope scope,
    required String targetId,
    required SavedTargetKind via,
  }) {
    calls++;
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
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': orgId == _orgA ? 'ООО «Альфа»' : 'ООО «Бета»',
    'period': '2026-12',
    'freshness': 'Снимок $permissionsVersion',
    'permissionsVersion': permissionsVersion,
    'active': chief,
    'destinations': <PersonaJson>[chief],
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
    'Z244: unified re-resolution for favorites/recents/link, cancel dirty leave, zero org B leakage or substitution, revocation/cold-start clear',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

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

      // Before live resolution, cachedLabel must NOT leak!
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('ЗАКРЫТАЯ_ПОДПИСЬ_184_А')));

      // Unconfigured resolver stays closed.
      final closed = await ctrl.openFavorite(null, ref184A, onChanged: () {});
      expect(closed, isNull);
      expect(ctrl.status, SavedTargetStatus.unconfigured);

      // Pin -> open via favorite, recent, and deep link through the exact same rule.
      final favRes = await ctrl.openFavorite(resolver, ref184A, onChanged: () {});
      expect(favRes?.resolvedLabel, 'УПД №184 Поставка');
      expect(ctrl.lastVia, SavedTargetKind.favorite);
      expect(ctrl.currentRecents.length, 1);

      final recRes = await ctrl.openRecent(resolver, ref184A, onChanged: () {});
      expect(recRes?.resolvedLabel, 'УПД №184 Поставка');
      expect(ctrl.lastVia, SavedTargetKind.recent);

      final linkRes = await ctrl.openDeepLink(resolver, ref184A, onChanged: () {});
      expect(linkRes?.resolvedLabel, 'УПД №184 Поставка');
      expect(ctrl.lastVia, SavedTargetKind.deepLink);

      // Remove and re-add favorite.
      ctrl.removeFavorite(_doc184A);
      expect(ctrl.currentFavorites, isEmpty);
      ctrl.pinFavorite(ref184A);
      expect(ctrl.currentFavorites.length, 1);

      // Substitution by doc number / different targetId is strictly rejected.
      substituteWrongId = true;
      final subRes = await ctrl.openDeepLink(resolver, ref184A, onChanged: () {});
      expect(subRes, isNull);
      expect(ctrl.status, SavedTargetStatus.denied);
      substituteWrongId = false;

      // Cancel leave during dirty input keeps draft in A.
      expect(ctrl.requestLeave(hasDirtyInput: true, userConfirmed: false), isFalse);
      expect(ctrl.dirtyInputPendingLeave, isTrue);
      expect(ctrl.scope.orgId, _orgA);

      // Confirmed switch to org B: zero org A favorites, recents, or cached labels!
      expect(ctrl.requestLeave(hasDirtyInput: true, userConfirmed: true), isTrue);
      ctrl.syncScope(scopeBP7);
      expect(ctrl.currentFavorites, isEmpty);
      expect(ctrl.currentRecents, isEmpty);
      // Old org A link in org B is strictly denied without substitution to org B's №184.
      final oldLinkInB = await ctrl.openDeepLink(resolver, ref184A, onChanged: () {});
      expect(oldLinkInB, isNull);
      expect(ctrl.status, SavedTargetStatus.denied);
      // Opening org B's own №184 works cleanly.
      final ownB = await ctrl.openDeepLink(resolver, ref184B, onChanged: () {});
      expect(ownB?.targetId, _doc184B);

      // Logout / cold start wipes resolved labels so re-entering A must re-resolve.
      ctrl.clearOnLogoutOrColdStart();
      ctrl.syncScope(scopeAP7);
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('УПД №184 Поставка')));
      final reenterA = await ctrl.openDeepLink(resolver, ref184A, onChanged: () {});
      expect(reenterA?.resolvedLabel, 'УПД №184 Поставка');

      // After revocation (p8), target is hidden even if previously pinned.
      allow184A = false;
      ctrl.syncScope(scopeAP8);
      final revokedA = await ctrl.openFavorite(resolver, ref184A, onChanged: () {});
      expect(revokedA, isNull);
      expect(ctrl.status, SavedTargetStatus.denied);
      expect(ctrl.safeDisplayLabel(ref184A), isNot(contains('УПД №184')));

      // Render SavedTargetPanelView at 1365 / 1366 / 1367 px.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        await t.pumpWidget(
          AfTheme(
            data: const AfThemeData(),
            child: WidgetsApp(
              color: const Color(0xFFFFFFFF),
              builder: (_, _) => SavedTargetPanelView(
                controller: ctrl,
                onOpenFavorite: (_) {},
                onRemoveFavorite: (_) {},
                onOpenRecent: (_) {},
                onOpenHelp: () {},
              ),
            ),
          ),
        );
        await t.pumpAndSettle();
        expect(find.byKey(const ValueKey('saved_targets_panel')), findsOneWidget);
        expect(find.textContaining('УПД №184'), findsNothing);
      }

      // Shell integration: Escape back & collapse hide protected pages.
      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _chiefShell(_orgA));
        return (statusCode: 200, body: _chiefPage(_orgA));
      });
      await t.pumpWidget(
        AfDualPersonaShell(api: api, orgId: _orgA, account: const Text('account')),
      );
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.textContaining('УПД №184'), findsNothing);
    },
  );
}
