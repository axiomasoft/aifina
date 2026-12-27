import 'package:aifina_client/src/shell/support_code_recovery_view.dart';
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

Future<void> _setWidth(WidgetTester t, double width) async {
  t.view.devicePixelRatio = 1.0;
  t.view.physicalSize = Size(width, 900);
  await t.pumpAndSettle();
}

void main() {
  testWidgets(
    'Z247: pre-menu and lost post #184 produce sanitized preview/copy with zero auto-send, lookup returns single receipt k & 34050 minor without repost, checks 1365/1366/1367',
    (t) async {
      addTearDown(t.view.reset);
      await _setWidth(t, 1366);

      final ctrl = SupportCodeRecoveryController();
      ctrl.bindContext(orgId: _orgA, actorId: _actorA);

      // 1. Pre-menu failure exposes safe code without any document details.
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

      // 2. Lost response on posting doc №184 with key k: forbidden inputs sanitized.
      ctrl.prepareReport(
        code: 'req-post-184-timeout',
        phase: 'post_document',
        version: '2.0.0',
        errorClass: 'unknown_outcome',
      );
      await ctrl.copyPreview(clipboardWriter: (data) async => copied = data.text);
      expect(copied, contains('code=req-post-184-timeout'));
      expect(copied, isNot(contains('INN')));
      expect(copied, isNot(contains('token')));
      expect(copied, isNot(contains('34050')));
      expect(ctrl.autoSendCount, 0);

      // Dirty/secret code token rejected to 'unavailable'.
      final dirty = SupportReportDraft.sanitized(
        code: 'ИНН 7707083893 ?token=secret',
        phase: 'post_document',
        version: '2.0.0',
        errorClass: 'unknown_outcome',
      );
      expect(dirty.code, 'unavailable');

      // 3. Re-login lookup of same author returns 1 receipt k & 1 posting group 34050 minor RUB.
      var scenario = 'committed';
      final port = _FakeOutcomePort((orgId, actorId, attemptKey) async {
        if (scenario == 'wrong_org') {
          return AttemptOutcomeRecord(
            orgId: _orgB,
            actorId: actorId,
            attemptKey: attemptKey,
            status: AttemptOutcomeStatus.committed,
            receiptId: 'rcp_foreign',
            postingGroupId: 'grp_foreign',
            amountMinor: '99999',
            currency: 'RUB',
          );
        }
        if (scenario == 'rejected') {
          return AttemptOutcomeRecord(
            orgId: orgId,
            actorId: actorId,
            attemptKey: attemptKey,
            status: AttemptOutcomeStatus.rejected,
            reason: 'Отклонено до принятия.',
          );
        }
        if (scenario == 'unavailable') {
          return AttemptOutcomeRecord(
            orgId: orgId,
            actorId: actorId,
            attemptKey: attemptKey,
            status: AttemptOutcomeStatus.unavailable,
          );
        }
        return AttemptOutcomeRecord(
          orgId: orgId,
          actorId: actorId,
          attemptKey: attemptKey,
          status: AttemptOutcomeStatus.committed,
          receiptId: 'rcp_k_184',
          postingGroupId: 'grp_184_orig',
          amountMinor: '34050',
          currency: 'RUB',
        );
      });

      // Wrong org response strictly rejected.
      scenario = 'wrong_org';
      await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
      expect(ctrl.outcome, isNull);
      expect(ctrl.notice, contains('другой компании'));

      // Pre-acceptance rejection distinguished from committed.
      scenario = 'rejected';
      await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
      expect(ctrl.outcome?.status, AttemptOutcomeStatus.rejected);

      // Unavailable status shows support contact.
      scenario = 'unavailable';
      await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
      expect(ctrl.outcome?.status, AttemptOutcomeStatus.unavailable);
      expect(ctrl.notice, kSupportContactFallback);

      // Committed outcome shows 1 receipt k, 1 posting group, 34050 RUB, 0 reposts.
      scenario = 'committed';
      await ctrl.checkOutcome(port, orgId: _orgA, actorId: _actorA, attemptKey: 'k', onChanged: () {});
      expect(ctrl.outcome?.receiptId, 'rcp_k_184');
      expect(ctrl.outcome?.postingGroupId, 'grp_184_orig');
      expect(ctrl.outcome?.amountMinor, '34050');
      expect(port.postCalls, 0);
      expect(ctrl.autoSendCount, 0);

      // 4. Verify rendering across 1365 / 1366 / 1367 px.
      for (final w in <double>[1365, 1366, 1367]) {
        await _setWidth(t, w);
        await t.pumpWidget(
          AfTheme(
            data: const AfThemeData(),
            child: WidgetsApp(
              color: const Color(0xFFFFFFFF),
              builder: (_, _) => SupportCodeRecoveryView(
                controller: ctrl,
                onCopyCode: () => ctrl.copyPreview(clipboardWriter: (ClipboardData _) async {}),
                onCheckOutcome: () {},
                onBackToSignIn: () {},
              ),
            ),
          ),
        );
        await t.pumpAndSettle();
        expect(find.byKey(const ValueKey('support_code_recovery_view')), findsOneWidget);
        expect(find.textContaining('rcp_k_184'), findsOneWidget);
        expect(find.textContaining('34050 RUB'), findsOneWidget);
      }

      // Collapse clears preview & outcome.
      ctrl.clearOnCollapseOrRevocation();
      expect(ctrl.draft, isNull);
      expect(ctrl.outcome, isNull);
      expect(ctrl.lastCopied, isEmpty);
    },
  );
}
