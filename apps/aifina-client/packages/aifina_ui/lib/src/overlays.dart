import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'atelier.dart';
import 'primitives/controls.dart';

class AfAdaptiveOverlay extends StatelessWidget {
  const AfAdaptiveOverlay({required this.controller, required this.child,
    required this.panel, this.bottom = false, this.restoreFocusTo, super.key});
  final OverlayPortalController controller;
  final Widget child, panel;
  final bool bottom;
  final FocusNode? restoreFocusTo;
  @override Widget build(BuildContext context) => OverlayPortal.overlayChildLayoutBuilder(
    controller: controller, child: child, overlayChildBuilder: (c, info) {
      final sheet = bottom || AfLayoutClass.of(c) == AfLayoutClass.compact || info.overlaySize.width < 600;
      return _OverlayFocusGuard(
        restoreFocusTo: restoreFocusTo,
        child: BlockSemantics(
          child: Stack(children: [
            ModalBarrier(dismissible: true, onDismiss: controller.hide, color: const Color(0x55000000)),
            Align(alignment: sheet ? Alignment.bottomCenter : const Alignment(0,-.45),
              child: FocusScope(autofocus: true, child: CallbackShortcuts(
                bindings: {const SingleActivator(LogicalKeyboardKey.escape): controller.hide},
                child: Focus(autofocus: true, child: SizedBox(width: sheet ? double.infinity : 440,
                  child: AfCard(child: SingleChildScrollView(child: panel))))))),
          ]),
        ),
      );
    });
}

class _OverlayFocusGuard extends StatefulWidget {
  const _OverlayFocusGuard({required this.child, this.restoreFocusTo});
  final Widget child;
  final FocusNode? restoreFocusTo;
  @override State<_OverlayFocusGuard> createState() => _OverlayFocusGuardState();
}

class _OverlayFocusGuardState extends State<_OverlayFocusGuard> {
  FocusNode? _origin;
  @override void initState() {
    super.initState();
    _origin = widget.restoreFocusTo ?? FocusManager.instance.primaryFocus;
  }
  @override void dispose() {
    final target = _origin;
    if (target != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (target.canRequestFocus && target.context != null && target.context!.mounted) {
          target.requestFocus();
        }
      });
    }
    super.dispose();
  }
  @override Widget build(BuildContext context) => widget.child;
}

class AfCommandPalette extends StatelessWidget {
  const AfCommandPalette(this.controller, this.commands, {required this.child, super.key});
  final OverlayPortalController controller;
  final Map<String,VoidCallback> commands;
  final Widget child;
  @override Widget build(BuildContext context) => CallbackShortcuts(bindings: {
    for (final mac in [false,true]) SingleActivator(LogicalKeyboardKey.keyK, meta: mac, control: !mac): controller.show
  }, child: Focus(autofocus: true, child: AfAdaptiveOverlay(controller: controller,
    panel: Column(children: [
      for (final action in commands.entries) AfButton(onPressed: () { controller.hide(); action.value(); },
        child: Text(action.key)),
    ]), child: child)));
}

class AfBottomSheet extends AfAdaptiveOverlay {
  const AfBottomSheet({required super.controller, required super.child, required super.panel, super.key})
    : super(bottom: true);
}

class AfDatePicker extends StatefulWidget {
  const AfDatePicker(this.date, this.onChanged, {super.key});
  final DateTime date;
  final ValueChanged<DateTime> onChanged;
  @override State<AfDatePicker> createState() => _Picker();
}
class _Picker extends State<AfDatePicker> {
  final portal = OverlayPortalController();
  late DateTime month = DateTime(widget.date.year,widget.date.month);
  @override Widget build(BuildContext context) {
    DateTime jump(int delta) => DateTime(month.year,month.month + delta);
    return AfAdaptiveOverlay(controller: portal,
      child: AfButton(onPressed: portal.toggle, child: Text(widget.date.toIso8601String().substring(0,10))),
      panel: Column(children: [
        Row(mainAxisAlignment: MainAxisAlignment.spaceBetween, children: [
          for (final i in [-1,0,1]) i == 0 ? Text('${month.month} / ${month.year}') :
            AfButton(onPressed: () => setState(() => month = jump(i)), child: Text(i < 0 ? '‹' : '›')),
        ]),
        Wrap(children: [
          for (int day = 1; day <= DateTime(month.year,month.month+1,0).day; day++)
            SizedBox(width: 50, child: AfButton(onPressed: () {
              widget.onChanged(DateTime(month.year,month.month,day)); portal.hide();
            }, child: Text('$day'))),
        ])
      ]));
  }
}

class AfSplitView extends StatefulWidget {
  const AfSplitView({required this.master, required this.detail, super.key});
  final Widget master, detail;
  @override State<AfSplitView> createState() => _Split();
}
class _Split extends State<AfSplitView> {
  final portal = OverlayPortalController();
  double fraction = .6;
  @override Widget build(BuildContext context) => LayoutBuilder(builder: (c, box) {
    if (box.maxWidth < 600) return AfBottomSheet(controller: portal, panel: widget.detail,
      child: Column(children: [widget.master, AfButton(onPressed: portal.show, child: const Text('Details'))]));
    return Row(crossAxisAlignment: CrossAxisAlignment.start, children: [
      SizedBox(width: AfPixelSnap.snap(box.maxWidth * fraction, MediaQuery.devicePixelRatioOf(c)), child: widget.master),
      GestureDetector(behavior: HitTestBehavior.opaque,
        onHorizontalDragUpdate: (event) => setState(() =>
          fraction = (fraction + event.delta.dx / box.maxWidth).clamp(.35,.68)),
        child: const SizedBox(width: 22,height: 180,child: Center(child: Text('⋮')))),
      Expanded(child: widget.detail),
    ]);
  });
}
