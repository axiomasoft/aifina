import 'dart:async';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/support_code_recovery_view.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _orgB = 'org_01J0000000000000000000000B';
const _actorA = 'act_01J00000000000000000000001';

final class _FakeOutcomePort implements AttemptOutcomeLookupPort {
  _FakeOutcomePort(this.handler);

  final Future<AttemptOutcomeRecord> Function(String orgId, String actorId, String attemptKey) handler;
  int lookupCalls = 0;
  int postCalls = 0;

  @override
  Future<AttemptOutcomeRecord> lookupOutcome({
    required String orgId,
    required String actorId,
    required String attemptKey,
  }) {
    lookupCalls++;
    return handler(orgId, actorId, attemptKey);
  }
}

PersonaJson _chiefShell() => <String, Object?>{
  'orgId': _orgA,
  'orgTitle': 'ООО «Альфа»',
  'period': '2026-12',
  'freshness': 'Снимок p7',
  'permissionsVersion': 'p7',
  'active': const <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['ledger', 'primary_docs'],
    'rowHeightPx': 28,
  },
  'destinations': const <PersonaJson>[
    <String, Object?>{
      'role': 'chief_accountant',
      'screenKey': 'studio.chief_workbench',
      'title': 'Главный бухгалтер',
      'navSections': <String>['ledger', 'primary_docs'],
      'rowHeightPx': 28,
    },
  ],
};

PersonaJson _chiefPage() => <String, Object?>{
  'orgId': _orgA,
  'orgTitle': 'ООО «Альфа»',
  'role': 'chief_accountant',
  'permissionsVersion': 'p7',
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
    'Z247 controller: sanitized payload, zero auto-send, all 5 outcome states (notSent, pending, rejected, committed, unavailable), foreign org rejected',
    (t) async {
      final ctrl = SupportCodeRecoveryController();
      ctrl.bindContext(orgId: _orgA, actorId: _actorA);

      ctrl.prepareReport(
        code: 'req-pre-menu-503',
        phase: 'pre_menu',
        version: '2.0.0',
        errorClass: 'network_unavailable',
      );
      String? copied;
      await ctrl.copyPreview(clipboardWriter: (data) async => copied = data.text);
      expect(copied, 'code=req-pre-menu-503\nphase=pre_menu\nversion=2.0.0\nerrorClass=network_unavailable');
      expect(copied, isNot(contains('184')));
      expect(copied, isNot(contains('34050')));
      expect(ctrl.autoSendCount, 0);

      final dirty = SupportReportDraft.sanitized(
        code: 'ИНН 7707083893 ?token=secret',
        phase: 'post_document',
        version: '2.0.0',
        errorClass: 'unknown_outcome',
      );
      expect(dirty.code, 'unavailable');

      var scenario = 'notSent';
      final port = _FakeOutcomePort((orgId, actorId, attemptKey) async => switch (scenario) {
        'notSent' => AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.notSent,
        ),
        'pending' => AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.pending,
        ),
        'wrong_org' => AttemptOutcomeRecord(
          orgId: _orgB,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.committed,
          receiptId: 'rcp_foreign',
          postingGroupId: 'grp_foreign',
          amountMinor: '99999',
          currency: 'RUB',
        ),
        'rejected' => AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.rejected,
          reason: 'Отклонено до принятия.',
        ),
        'unavailable' => AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.unavailable,
        ),
        _ => AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.committed,
          receiptId: 'rcp_k_184',
          postingGroupId: 'grp_184_orig',
          amountMinor: '34050',
          currency: 'RUB',
        ),
      });

      for (final expected in <(String, AttemptOutcomeStatus, String)>[
        ('notSent', AttemptOutcomeStatus.notSent, 'Не отправлено'),
        ('pending', AttemptOutcomeStatus.pending, 'Ожидает подтверждения'),
        ('rejected', AttemptOutcomeStatus.rejected, 'Отклонено до принятия'),
        ('unavailable', AttemptOutcomeStatus.unavailable, 'Статус недоступен'),
        ('committed', AttemptOutcomeStatus.committed, 'Принято'),
      ]) {
        scenario = expected.$1;
        await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
        expect(ctrl.outcome?.status, expected.$2);
        expect(ctrl.statusLabel(ctrl.outcome!.status), expected.$3);
      }
      expect(ctrl.outcome?.receiptId, 'rcp_k_184');
      expect(ctrl.outcome?.postingGroupId, 'grp_184_orig');
      expect(ctrl.outcome?.amountMinor, '34050');
      expect(port.postCalls, 0);

      scenario = 'wrong_org';
      await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
      expect(ctrl.outcome, isNull);
      expect(ctrl.notice, contains('другой компании'));

      ctrl.clearOnCollapseOrRevocation();
      expect(ctrl.draft, isNull);
      expect(ctrl.outcome, isNull);
    },
  );

  testWidgets(
    'Z247 AifinaApp pre-menu failure opens SupportCodeRecoveryView without doc info or auto-send and returns to sign-in',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);
      var backToSignInCalls = 0;
      String? copiedClipboard;
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') {
            copiedClipboard = (call.arguments as Map<Object?, Object?>)['text'] as String?;
          }
          return null;
        },
      );
      addTearDown(
        () => TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger
            .setMockMethodCallHandler(SystemChannels.platform, null),
      );

      final session = const BootstrappedAifinaClient(
        orgId: _orgA,
        writeMode: 'CLOUD',
        unlockProblem: ProblemDetails(
          type: 'about:blank',
          title: 'Unavailable',
          status: 503,
          code: 'aifina.network.unavailable',
          detail: 'Сервис временно недоступен.',
          traceId: 'req-pre-menu-503',
          retryable: true,
        ),
      );

      await t.pumpWidget(
        AifinaApp(
          session: session,
          supportActorId: _actorA,
          onBackToSignIn: () => backToSignInCalls++,
        ),
      );
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('app_pre_menu_error')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('app_pre_menu_support_code_btn')));
      await t.pumpAndSettle();

      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsOneWidget);
      final payloadText = t.widget<Text>(find.byKey(const ValueKey('support_preview_payload'))).data!;
      expect(payloadText, 'code=req-pre-menu-503\nphase=pre_menu\nversion=2.0.0\nerrorClass=problem_details');
      expect(payloadText, isNot(contains('184')));
      expect(payloadText, isNot(contains('34050')));

      await t.tap(find.byKey(const ValueKey('support_copy_code_btn')));
      await t.pumpAndSettle();
      expect(copiedClipboard, payloadText);

      // Without lookup port, status fails closed with support contact.
      await t.tap(find.byKey(const ValueKey('support_check_outcome_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('Статус недоступен'), findsOneWidget);
      expect(find.byKey(const ValueKey('support_contact_line')), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('support_back_signin_btn')));
      await t.pumpAndSettle();
      expect(backToSignInCalls, 1);
      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsNothing);
    },
  );

  testWidgets(
    'Z247 AfDualPersonaShell help -> support code flow, outcome states, 1365/1366/1367, Escape focus return, collapse clear',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);
      final port = _FakeOutcomePort((orgId, actorId, attemptKey) async => AttemptOutcomeRecord(
        orgId: orgId,
        actorId: actorId,
        attemptKey: attemptKey,
        status: AttemptOutcomeStatus.committed,
        receiptId: 'rcp_k_184',
        postingGroupId: 'grp_184_orig',
        amountMinor: '34050',
        currency: 'RUB',
      ));

      Completer<void>? resumeGate;
      final api = _makeTransport(({required method, required uri, required headers, bodyJson}) async {
        final gate = resumeGate;
        if (gate != null) await gate.future;
        if (uri.path == '/api/v1/ui/shell') return (statusCode: 200, body: _chiefShell());
        return (statusCode: 200, body: _chiefPage());
      });

      await t.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          attemptOutcomePort: port,
          supportActorId: _actorA,
          account: const Text('account'),
        ),
      );
      await t.pumpAndSettle();

      // Help -> Код обращения -> Узнать результат.
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('help_open_support_code_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsOneWidget);

      await t.tap(find.byKey(const ValueKey('support_check_outcome_btn')));
      await t.pumpAndSettle();
      expect(find.textContaining('rcp_k_184'), findsOneWidget);
      expect(find.textContaining('grp_184_orig'), findsOneWidget);
      expect(find.textContaining('34050 RUB'), findsOneWidget);
      expect(port.postCalls, 0);

      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        expect(find.byKey(const ValueKey('support_code_recovery_view')), findsOneWidget);
      }

      // Escape returns back to Help panel; second Escape closes panel completely.
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsNothing);
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsOneWidget);
      await t.sendKeyEvent(LogicalKeyboardKey.escape);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('shell_local_help_card')), findsNothing);

      // Re-open and collapse app -> clears preview, outcome, and protected view before first resumed frame.
      await t.tap(find.byKey(const ValueKey('shell_help_toggle')));
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('help_open_support_code_btn')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsOneWidget);
      resumeGate = Completer<void>();
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.paused);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.hidden);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.inactive);
      t.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      await t.pump();
      expect(find.byKey(const ValueKey('support_code_recovery_view')), findsNothing);
      expect(find.textContaining('rcp_k_184'), findsNothing);
      final gate = resumeGate;
      resumeGate = null;
      gate.complete();
      await t.pumpAndSettle();
    },
  );
}
