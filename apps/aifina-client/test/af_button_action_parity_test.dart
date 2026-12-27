import 'dart:async';
import 'dart:ui' show SemanticsAction, Tristate;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

Widget _app(Widget child, {Size size = const Size(1366, 768)}) {
  return MediaQuery(
    data: MediaQueryData(size: size, devicePixelRatio: 1.0),
    child: AfAppRoot(
      home: AfPage(body: child),
    ),
  );
}

Color? _buttonBgColor(WidgetTester tester, Finder buttonFinder) {
  final containers = find.descendant(of: buttonFinder, matching: find.byType(Container));
  final container = tester.widget<Container>(containers.first);
  return (container.decoration as BoxDecoration?)?.color;
}

void main() {
  group('Y03b AfButton adapter contract, Z3, and negative transitions', () {
    testWidgets('AfButton preserves child content, priority colors before hover, disabled semantics, and handler', (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        var calls = 0;
        final events = <String>[];
        void sharedHandler() {
          calls++;
          events.add('invoked-$calls');
        }

        Color? accentColor;
        Color? surfaceColor;

        await tester.pumpWidget(
          _app(
            Builder(
              builder: (context) {
                accentColor = afColor(context, 'accent');
                surfaceColor = afColor(context, 'surface');
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    AfButton(
                      key: const ValueKey<String>('new-btn'),
                      primary: true,
                      onPressed: sharedHandler,
                      child: const Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[Text('→ '), Text('Провести')],
                      ),
                    ),
                    const AfButton(
                      key: ValueKey<String>('new-secondary'),
                      onPressed: _noop,
                      child: Text('Отмена'),
                    ),
                    const AfButton(
                      key: ValueKey<String>('new-disabled'),
                      onPressed: null,
                      reason: 'Ожидается подпись',
                      child: Text('Недоступно'),
                    ),
                  ],
                );
              },
            ),
          ),
        );
        await tester.pumpAndSettle();

        final newPrimary = find.byKey(const ValueKey<String>('new-btn'));
        final newSecondary = find.byKey(const ValueKey<String>('new-secondary'));
        final newDisabled = find.byKey(const ValueKey<String>('new-disabled'));

        expect(_buttonBgColor(tester, newPrimary), accentColor);
        expect(_buttonBgColor(tester, newSecondary), surfaceColor);
        expect(accentColor, isNot(equals(surfaceColor)));

        final primarySem = tester.getSemantics(newPrimary);
        expect(primarySem.label, contains('Провести'));
        expect(primarySem.flagsCollection.isButton, isTrue);
        expect(primarySem.flagsCollection.isEnabled, Tristate.isTrue);

        final disabledSem = tester.getSemantics(newDisabled);
        expect(disabledSem.flagsCollection.isButton, isTrue);
        expect(disabledSem.flagsCollection.isEnabled, Tristate.isFalse);
        expect(disabledSem.getSemanticsData().hasAction(SemanticsAction.tap), isFalse);
        expect(disabledSem.hint, contains('Ожидается подпись'));

        await tester.tap(newPrimary);
        await tester.pumpAndSettle();
        expect(calls, 1);
        expect(events, <String>['invoked-1']);

        await tester.tap(newDisabled);
        await tester.pumpAndSettle();
        expect(calls, 1);
      } finally {
        semantics.dispose();
      }
    });

    testWidgets('Z3 via AfButton: Tab, Enter, Space, tap, pending lock, 422 focus return, and retry', (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        final ctrl = AxActionController(orgId: 'org-1', roleId: 'owner', objectId: 'doc-101');
        final amountCtrl = TextEditingController(text: '0');
        final amountFocus = FocusNode(debugLabel: 'af-amount');
        final btnFocus = FocusNode(debugLabel: 'af-submit');
        var calls = 0;
        var mode = 'pending';
        Completer<AxActionResult>? inflight;

        addTearDown(() {
          amountCtrl.dispose();
          amountFocus.dispose();
          btnFocus.dispose();
          ctrl.dispose();
        });

        await tester.pumpWidget(
          _app(
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                AfTextField(
                  key: const ValueKey<String>('af-amount-field'),
                  label: 'Сумма к оплате',
                  controller: amountCtrl,
                  focusNode: amountFocus,
                ),
                AfButton(
                  key: const ValueKey<String>('af-submit-btn'),
                  primary: true,
                  selected: true,
                  focusNode: btnFocus,
                  errorFocusNode: amountFocus,
                  controller: ctrl,
                  showReasonInline: true,
                  semanticLabel: 'Оплатить документ',
                  onPressed: null,
                  onExecute: (ctx) {
                    calls++;
                    if (mode == 'pending') {
                      inflight = Completer<AxActionResult>();
                      return inflight!.future;
                    }
                    return Future<AxActionResult>.value(
                      AxActionResult.posted(receiptId: 'rcpt-af-1'),
                    );
                  },
                  child: const Text('Оплатить'),
                ),
              ],
            ),
          ),
        );
        await tester.pumpAndSettle();

        final btnFinder = find.byKey(const ValueKey<String>('af-submit-btn'));
        final btnNodeFinder = find.descendant(
          of: btnFinder,
          matching: find.byType(MergeSemantics),
        );

        final initialSem = tester.getSemantics(btnNodeFinder);
        expect(initialSem.label, contains('Оплатить документ'));
        expect(initialSem.flagsCollection.isButton, isTrue);
        expect(initialSem.flagsCollection.isSelected, Tristate.isTrue);
        expect(initialSem.flagsCollection.isEnabled, Tristate.isTrue);

        // Tab from input field to AfButton.
        amountFocus.requestFocus();
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        expect(btnFocus.hasFocus, isTrue);

        // Enter starts single pending request; Space and tap during pending do not double-send.
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await tester.pump();
        expect(calls, 1);
        expect(ctrl.snapshot.status, AxActionStatus.pending);

        await tester.sendKeyEvent(LogicalKeyboardKey.space);
        await tester.tap(btnNodeFinder);
        await tester.pump();
        expect(calls, 1);

        final pendingSem = tester.getSemantics(btnNodeFinder);
        expect(pendingSem.flagsCollection.isEnabled, Tristate.isFalse);
        expect(pendingSem.getSemanticsData().hasAction(SemanticsAction.tap), isFalse);

        // 422 failure returns focus to AfTextField and shows explicit reason.
        inflight!.complete(
          AxActionResult.failed(
            httpStatus: 422,
            code: 'INVALID_SUM',
            message: 'Укажите сумму больше 0',
          ),
        );
        await tester.pumpAndSettle();
        expect(amountFocus.hasFocus, isTrue);
        expect(find.textContaining('Укажите сумму больше 0'), findsOneWidget);

        // Edit and retry via Space -> posted!
        amountCtrl.text = '12500.50';
        mode = 'ok';
        btnFocus.requestFocus();
        await tester.pumpAndSettle();
        await tester.sendKeyEvent(LogicalKeyboardKey.space);
        await tester.pumpAndSettle();
        expect(calls, 2);
        expect(ctrl.snapshot.status, AxActionStatus.posted);
        expect(ctrl.snapshot.receiptId, 'rcpt-af-1');

        // Tap after posted stays blocked (no 3rd send).
        await tester.tap(btnNodeFinder);
        await tester.pumpAndSettle();
        expect(calls, 2);

        // Unlock for new intent -> touch tap executes once.
        ctrl.unlockForNewIntent();
        await tester.pumpAndSettle();
        await tester.tap(btnNodeFinder);
        await tester.pumpAndSettle();
        expect(calls, 3);
        expect(tester.takeException(), isNull);
      } finally {
        semantics.dispose();
      }
    });

    testWidgets('negative transitions: 403, 404->503 lock, late reconcile isolation, reconcile(422) focus, sanitized exception, draft preservation', (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        final ctrl = AxActionController(orgId: 'org-A', roleId: 'viewer', objectId: 'doc-7');
        final draftCtrl = TextEditingController(text: 'Черновик оплаты');
        final draftFocus = FocusNode(debugLabel: 'af-draft-fix');
        final navKey = GlobalKey<NavigatorState>();
        var calls = 0;
        var mode = 'throw';
        addTearDown(() {
          draftCtrl.dispose();
          draftFocus.dispose();
          ctrl.dispose();
        });

        // 403 before entry disables button and keeps draft untouched.
        ctrl.markPreconditionError(
          httpStatus: 403,
          code: 'PRE_403',
          message: 'Нет доступа до входа (403)',
        );

        Widget buildTree(Size size) => _app(
              Navigator(
                key: navKey,
                onGenerateRoute: (_) => PageRouteBuilder<void>(
                  pageBuilder: (_, _, _) => ListenableBuilder(
                    listenable: ctrl,
                    builder: (_, _) => Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        AfTextField(
                          label: 'Назначение',
                          controller: draftCtrl,
                          focusNode: draftFocus,
                        ),
                        AfButton(
                          key: const ValueKey<String>('neg-btn'),
                          primary: true,
                          controller: ctrl,
                          errorFocusNode: draftFocus,
                          showReasonInline: true,
                          onPressed: null,
                          onExecute: (_) async {
                            calls++;
                            if (mode == 'throw') {
                              throw StateError('AF_SECRET_DIAG_987:/etc/private');
                            }
                            if (mode == 'unknown') {
                              return AxActionResult.unknownOutcome(
                                code: 'NET_DROP',
                                message: 'Связь потеряна после отправки',
                              );
                            }
                            if (mode == '404') {
                              return AxActionResult.failed(
                                httpStatus: 404,
                                code: 'NOT_FOUND',
                                message: 'Объект не найден (404)',
                                targetMissing: true,
                              );
                            }
                            return AxActionResult.posted(receiptId: 'rcpt-af-ok');
                          },
                          child: const Text('Отправить'),
                        ),
                        const AfButton(
                          key: ValueKey<String>('no-role-no-handler-af'),
                          hasRole: false,
                          onPressed: null,
                          showReasonInline: true,
                          reason: 'Кнопка скрыта: нет роли и обработчика',
                          child: Text('Запрещённая команда'),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
              size: size,
            );

        await tester.pumpWidget(buildTree(const Size(1366, 768)));
        await tester.pumpAndSettle();

        final negBtnFinder = find.descendant(
          of: find.byKey(const ValueKey<String>('neg-btn')),
          matching: find.byType(MergeSemantics),
        );

        // Missing role and handler renders zero button Semantics.
        final hiddenSem = tester.getSemantics(find.byKey(const ValueKey<String>('no-role-no-handler-af')));
        expect(hiddenSem.flagsCollection.isButton, isFalse);
        expect(hiddenSem.getSemanticsData().hasAction(SemanticsAction.tap), isFalse);

        // Pre-entry 403 locks button.
        expect(ctrl.canExecute, isFalse);
        expect(find.textContaining('Нет доступа до входа (403)'), findsOneWidget);
        expect(draftCtrl.text, 'Черновик оплаты');

        // Resize desktop -> narrow mobile keeps draft and 403 lock.
        await tester.pumpWidget(buildTree(const Size(390, 844)));
        await tester.pumpAndSettle();
        expect(draftCtrl.text, 'Черновик оплаты');
        expect(ctrl.canExecute, isFalse);

        // Switch role to owner on org-A -> allowed, transport exception -> sanitized unknownOutcome!
        ctrl.switchContext(orgId: 'org-A', roleId: 'owner', objectId: 'doc-7');
        await tester.pumpAndSettle();
        expect(ctrl.canExecute, isTrue);

        await tester.tap(negBtnFinder);
        await tester.pumpAndSettle();
        expect(calls, 1);
        expect(ctrl.snapshot.status, AxActionStatus.unknownOutcome);
        expect(ctrl.snapshot.errorCode, 'TRANSPORT_EXCEPTION');
        expect(ctrl.canExecute, isFalse);
        final excSem = tester.getSemantics(negBtnFinder);
        expect(excSem.hint, isNot(contains('AF_SECRET_DIAG_987')));
        expect(find.textContaining('AF_SECRET_DIAG_987'), findsNothing);
        expect(find.textContaining('/etc/private'), findsNothing);

        // Start async reconcile for A while switching to B (Y03A-01).
        final reconA = Completer<AxActionResult>();
        final reconAFuture = ctrl.reconcileWith((_) => reconA.future);
        ctrl.switchContext(orgId: 'org-B', roleId: 'owner', objectId: 'doc-8');
        await tester.pumpAndSettle();
        mode = 'unknown';
        await tester.tap(negBtnFinder);
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.status, AxActionStatus.unknownOutcome);
        expect(calls, 2);

        // Late positive reconcile for A must NOT pollute B.
        reconA.complete(AxActionResult.posted(receiptId: 'rcpt-A-only'));
        await reconAFuture;
        await tester.pumpAndSettle();
        expect(ctrl.activeOrgId, 'org-B');
        expect(ctrl.snapshot.status, AxActionStatus.unknownOutcome);
        expect(ctrl.snapshot.receiptId, isNull);
        expect(ctrl.receiptHistory, isEmpty);

        // Reconcile(422) on B returns focus to AfTextField and keeps draft (Y03A-03).
        expect(
          ctrl.reconcile(
            AxActionResult.failed(
              httpStatus: 422,
              code: 'BAD_TARGET_B',
              message: 'Проверьте назначение платежа',
            ),
          ),
          isTrue,
        );
        await tester.pumpAndSettle();
        expect(draftFocus.hasFocus, isTrue);
        expect(draftCtrl.text, 'Черновик оплаты');
        expect(find.textContaining('Проверьте назначение платежа'), findsOneWidget);
        expect(ctrl.canExecute, isTrue);

        // 404 -> 503 precondition -> retry stays locked with 0 extra sends (Y03A-02).
        ctrl.switchContext(orgId: 'org-C', roleId: 'owner', objectId: 'doc-404');
        await tester.pumpAndSettle();
        mode = '404';
        await tester.tap(negBtnFinder);
        await tester.pumpAndSettle();
        expect(calls, 3);
        expect(ctrl.snapshot.targetMissing, isTrue);
        expect(ctrl.canExecute, isFalse);

        ctrl.markPreconditionError(
          httpStatus: 503,
          code: 'TEMP_503',
          message: 'Сервис недоступен (503)',
        );
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.targetMissing, isTrue);
        expect(ctrl.canExecute, isFalse);

        await tester.tap(negBtnFinder);
        await tester.pumpAndSettle();
        expect(calls, 3);

        // Confirm org-A holds its reconciled receipt untouched.
        ctrl.switchContext(orgId: 'org-A', roleId: 'owner', objectId: 'doc-7');
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.status, AxActionStatus.posted);
        expect(ctrl.snapshot.receiptId, 'rcpt-A-only');
        expect(ctrl.receiptHistory, <String>['rcpt-A-only']);

        // Navigate away and back keeps draft intact.
        navKey.currentState!.push<void>(
          PageRouteBuilder<void>(pageBuilder: (_, _, _) => const Text('Справка')),
        );
        await tester.pumpAndSettle();
        navKey.currentState!.pop();
        await tester.pumpAndSettle();
        expect(draftCtrl.text, 'Черновик оплаты');
        expect(tester.takeException(), isNull);
      } finally {
        semantics.dispose();
      }
    });
  });
}

void _noop() {}
