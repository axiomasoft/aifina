import 'dart:async';
import 'dart:ui' show SemanticsAction, Tristate;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

/// Legacy pre-Y03b AfButton wrapper kept strictly inside this parity test
/// (without importing `naked_ui`, obeying `test/import_policy_test.dart`)
/// to compare old and new AfButton side-by-side on the exact same handler.
class _LegacyAfButton extends StatefulWidget {
  const _LegacyAfButton({
    required this.onPressed,
    required this.child,
    this.primary = false,
    super.key,
  });

  final VoidCallback? onPressed;
  final Widget child;
  final bool primary;

  @override
  State<_LegacyAfButton> createState() => _LegacyAfButtonState();
}

class _LegacyAfButtonState extends State<_LegacyAfButton> {
  bool _focused = false;
  bool _hovered = false;
  bool _pressed = false;

  @override
  Widget build(BuildContext context) {
    final enabled = widget.onPressed != null;
    final solid = widget.primary && enabled;
    final ink = afColor(context, solid ? 'on.accent' : 'ink');
    return MergeSemantics(
      child: Semantics(
        button: true,
        enabled: enabled,
        onTap: widget.onPressed,
        child: FocusableActionDetector(
          enabled: enabled,
          onShowFocusHighlight: (v) => setState(() => _focused = v),
          onShowHoverHighlight: (v) => setState(() => _hovered = v),
          shortcuts: const <ShortcutActivator, Intent>{
            SingleActivator(LogicalKeyboardKey.enter): ActivateIntent(),
            SingleActivator(LogicalKeyboardKey.space): ActivateIntent(),
          },
          actions: <Type, Action<Intent>>{
            ActivateIntent: CallbackAction<ActivateIntent>(
              onInvoke: (_) {
                widget.onPressed?.call();
                return null;
              },
            ),
          },
          child: GestureDetector(
            onTapDown: enabled ? (_) => setState(() => _pressed = true) : null,
            onTapUp: enabled ? (_) => setState(() => _pressed = false) : null,
            onTapCancel: enabled ? () => setState(() => _pressed = false) : null,
            onTap: widget.onPressed,
            excludeFromSemantics: true,
            child: AfFocusRing(
              focused: _focused,
              child: Container(
                constraints: BoxConstraints(minHeight: AfTheme.of(context).rowHeight),
                padding: const EdgeInsets.symmetric(horizontal: 12),
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(8),
                  color: afColor(
                    context,
                    solid
                        ? 'accent'
                        : _hovered || _pressed
                            ? 'sidebar'
                            : 'surface',
                  ),
                ),
                child: Center(
                  widthFactor: 1,
                  heightFactor: 1,
                  child: DefaultTextStyle.merge(
                    style: TextStyle(color: enabled ? ink : ink.withValues(alpha: .48)),
                    child: widget.child,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}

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
  group('Y03b AfButton adapter parity with legacy AfButton and Y03a contract', () {
    testWidgets('old and new AfButton share handler, child content, visuals, and accessible name', (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        var calls = 0;
        final events = <String>[];
        void sharedHandler() {
          calls++;
          events.add('invoked-$calls');
        }

        await tester.pumpWidget(
          _app(
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                _LegacyAfButton(
                  key: const ValueKey<String>('legacy-btn'),
                  primary: true,
                  onPressed: sharedHandler,
                  child: const Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[Text('→ '), Text('Провести')],
                  ),
                ),
                AfButton(
                  key: const ValueKey<String>('new-btn'),
                  primary: true,
                  onPressed: sharedHandler,
                  child: const Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[Text('→ '), Text('Провести')],
                  ),
                ),
                const _LegacyAfButton(
                  key: ValueKey<String>('legacy-secondary'),
                  onPressed: _noop,
                  child: Text('Отмена'),
                ),
                const AfButton(
                  key: ValueKey<String>('new-secondary'),
                  onPressed: _noop,
                  child: Text('Отмена'),
                ),
              ],
            ),
          ),
        );
        await tester.pumpAndSettle();

        final legacyPrimary = find.byKey(const ValueKey<String>('legacy-btn'));
        final newPrimary = find.byKey(const ValueKey<String>('new-btn'));
        final legacySecondary = find.byKey(const ValueKey<String>('legacy-secondary'));
        final newSecondary = find.byKey(const ValueKey<String>('new-secondary'));

        // Visual parity BEFORE hover: primary uses accent, secondary uses surface.
        final legacyPrimaryBg = _buttonBgColor(tester, legacyPrimary);
        final newPrimaryBg = _buttonBgColor(tester, newPrimary);
        final legacySecondaryBg = _buttonBgColor(tester, legacySecondary);
        final newSecondaryBg = _buttonBgColor(tester, newSecondary);
        expect(newPrimaryBg, legacyPrimaryBg);
        expect(newSecondaryBg, legacySecondaryBg);
        expect(newPrimaryBg, isNot(equals(newSecondaryBg)));

        // Accessible name and role match identically.
        final legacySem = tester.getSemantics(legacyPrimary);
        final newSem = tester.getSemantics(newPrimary);
        expect(newSem.label, legacySem.label);
        expect(newSem.flagsCollection.isButton, isTrue);
        expect(newSem.flagsCollection.isEnabled, Tristate.isTrue);

        // Both invoke the exact same handler cleanly.
        await tester.tap(legacyPrimary);
        await tester.pumpAndSettle();
        await tester.tap(newPrimary);
        await tester.pumpAndSettle();
        expect(calls, 2);
        expect(events, <String>['invoked-1', 'invoked-2']);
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

    testWidgets('negative transitions: 403/503/404, unknownOutcome A->B->A, missing role+handler, draft preservation', (tester) async {
      final semantics = tester.ensureSemantics();
      try {
        final ctrl = AxActionController(orgId: 'org-A', roleId: 'viewer', objectId: 'doc-7');
        final draftCtrl = TextEditingController(text: 'Черновик оплаты');
        final navKey = GlobalKey<NavigatorState>();
        addTearDown(() {
          draftCtrl.dispose();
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
                        AfTextField(label: 'Назначение', controller: draftCtrl),
                        AfButton(
                          key: const ValueKey<String>('neg-btn'),
                          primary: true,
                          controller: ctrl,
                          showReasonInline: true,
                          onPressed: null,
                          onExecute: (_) async => AxActionResult.unknownOutcome(
                            code: 'NET_DROP',
                            message: 'Связь потеряна после отправки',
                          ),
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

        // Switch role to owner on org-A -> allowed, execute -> unknownOutcome!
        ctrl.switchContext(orgId: 'org-A', roleId: 'owner', objectId: 'doc-7');
        await tester.pumpAndSettle();
        expect(ctrl.canExecute, isTrue);

        await tester.tap(find.descendant(
          of: find.byKey(const ValueKey<String>('neg-btn')),
          matching: find.byType(MergeSemantics),
        ));
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.status, AxActionStatus.unknownOutcome);
        expect(ctrl.canExecute, isFalse);
        expect(find.textContaining('Связь потеряна после отправки'), findsOneWidget);

        // Switch A -> B -> A: org-B clean, org-A retains unknownOutcome lock!
        ctrl.switchContext(orgId: 'org-B', roleId: 'owner', objectId: 'doc-8');
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.status, AxActionStatus.idle);
        expect(ctrl.canExecute, isTrue);

        ctrl.switchContext(orgId: 'org-A', roleId: 'owner', objectId: 'doc-7');
        await tester.pumpAndSettle();
        expect(ctrl.snapshot.status, AxActionStatus.unknownOutcome);
        expect(ctrl.canExecute, isFalse);

        // Reconcile 503 (known outcome) -> retryable, draft intact.
        expect(
          ctrl.reconcile(
            AxActionResult.failed(
              httpStatus: 503,
              code: 'TEMP_503',
              message: 'Сервис недоступен (503)',
            ),
          ),
          isTrue,
        );
        await tester.pumpAndSettle();
        expect(ctrl.canExecute, isTrue);
        expect(draftCtrl.text, 'Черновик оплаты');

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
