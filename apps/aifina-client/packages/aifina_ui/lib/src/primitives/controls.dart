import 'package:axioma_ui/axioma_ui.dart';
import 'package:flutter/widgets.dart';
import 'package:naked_ui/naked_ui.dart';
import '../atelier.dart';
import '../aifina_tokens.g.dart';

export 'package:axioma_ui/axioma_ui.dart'
    show
        AxActionContext,
        AxActionController,
        AxActionPriority,
        AxActionResult,
        AxActionSnapshot,
        AxActionStatus;

class AfFocusRing extends StatelessWidget {
  const AfFocusRing({required this.child, required this.focused, super.key});
  final Widget child;
  final bool focused;
  @override Widget build(BuildContext context) => DecoratedBox(position: DecorationPosition.foreground,
    decoration: BoxDecoration(borderRadius: BorderRadius.circular(8),
      border: focused ? Border.all(color: afColor(context,'focus'), width: AfTheme.of(context).focusWidth) : null),
    child: child);
}

class AfButton extends StatelessWidget {
  const AfButton({
    required this.onPressed,
    required this.child,
    this.primary = false,
    this.priority,
    this.selected,
    this.autofocus = false,
    this.focusNode,
    this.errorFocusNode,
    this.busy = false,
    this.hasRole = true,
    this.disabled = false,
    this.reason,
    this.semanticLabel,
    this.semanticHint,
    this.controller,
    this.onExecute,
    this.intentKey,
    this.showReasonInline = false,
    super.key,
  });

  final VoidCallback? onPressed;
  final Widget child;
  final bool primary;
  final AxActionPriority? priority;
  final bool? selected;
  final bool autofocus;
  final FocusNode? focusNode;
  final FocusNode? errorFocusNode;
  final bool busy;
  final bool hasRole;
  final bool disabled;
  final String? reason;
  final String? semanticLabel;
  final String? semanticHint;
  final AxActionController? controller;
  final Future<AxActionResult> Function(AxActionContext ctx)? onExecute;
  final String? intentKey;
  final bool showReasonInline;

  @override
  Widget build(BuildContext context) => AxActionButton(
        onPressed: onPressed,
        onExecute: onExecute,
        controller: controller,
        primary: primary,
        priority: priority,
        selected: selected,
        autofocus: autofocus,
        focusNode: focusNode,
        errorFocusNode: errorFocusNode,
        busy: busy,
        hasRole: hasRole,
        disabled: disabled,
        reason: reason,
        semanticLabel: semanticLabel,
        semanticHint: semanticHint,
        intentKey: intentKey,
        showReasonInline: showReasonInline,
        child: child,
        builder: (c, state, content) {
          final solid = (state.priority == AxActionPriority.primary ||
                  state.priority == AxActionPriority.danger) &&
              state.isEnabled;
          final selectedActive = state.isSelected == true && !solid;
          final ink = afColor(
            c,
            solid
                ? 'on.accent'
                : selectedActive
                    ? 'canvas'
                    : 'ink',
          );
          final bgRole = state.priority == AxActionPriority.danger && state.isEnabled
              ? 'status.danger'
              : solid
                  ? 'accent'
                  : selectedActive
                      ? 'ink'
                      : state.isHovered || state.isPressed
                          ? 'sidebar'
                          : 'surface';
          return AfFocusRing(
            focused: state.isFocused,
            child: Container(
              constraints: BoxConstraints(minHeight: AfTheme.of(c).rowHeight),
              padding: const EdgeInsets.symmetric(horizontal: 12),
              decoration: BoxDecoration(
                borderRadius: BorderRadius.circular(8),
                color: afColor(c, bgRole),
              ),
              child: Center(
                widthFactor: 1,
                heightFactor: 1,
                child: DefaultTextStyle.merge(
                  style: TextStyle(
                    color: state.isEnabled ? ink : ink.withValues(alpha: .48),
                  ),
                  child: content,
                ),
              ),
            ),
          );
        },
      );
}

class AfTextSelectionControls extends TextSelectionControls with TextSelectionHandleControls {
  @override Size getHandleSize(double textLineHeight) => const Size.square(12);
  @override Offset getHandleAnchor(TextSelectionHandleType type, double textLineHeight) => const Offset(6,0);
  @override Widget buildHandle(BuildContext context, TextSelectionHandleType type,
      double textLineHeight, [VoidCallback? onTap]) => GestureDetector(onTap: onTap,
    child: Container(width: 12, height: 12, decoration: BoxDecoration(
      shape: BoxShape.circle, color: afColor(context,'focus'))));
}

class AfContextMenu extends StatelessWidget {
  const AfContextMenu(this.anchors, this.items, {super.key});
  final TextSelectionToolbarAnchors anchors;
  final List<ContextMenuButtonItem> items;
  @override Widget build(BuildContext context) {
    final strings = Localizations.of<AfUiLocalizations>(context, AfUiLocalizations)!;
    return Stack(children: [Positioned(left: anchors.primaryAnchor.dx.clamp(0, (MediaQuery.sizeOf(context).width - 160).clamp(0, double.infinity)),
      top: anchors.primaryAnchor.dy.clamp(0, (MediaQuery.sizeOf(context).height - 240).clamp(0, double.infinity)),
      child: AfCard(child: Column(mainAxisSize: MainAxisSize.min, children: [
        for (final item in items) AfButton(onPressed: item.onPressed, child: Text(item.label ?? strings.action(item.type))),
      ])))]);
  }
}

class AfTextField extends StatefulWidget {
  const AfTextField({required this.label, this.error, this.controller, this.focusNode,
    this.initialValue, this.onChanged, this.onEditingComplete, this.maxLines = 1,
    this.enabled = true, this.autofocus = false, this.readOnly = false, this.obscureText = false, super.key});
  final String label;
  final String? error, initialValue;
  final TextEditingController? controller;
  final FocusNode? focusNode;
  final ValueChanged<String>? onChanged;
  final VoidCallback? onEditingComplete;
  final int maxLines;
  final bool enabled, obscureText, autofocus, readOnly;
  @override State<AfTextField> createState() => _Field();
}

class _Field extends State<AfTextField> {
  late final fallback = TextEditingController(text: widget.initialValue);
  @override void dispose() { fallback.dispose(); super.dispose(); }
  @override Widget build(BuildContext context) => NakedTextField(
    controller: widget.controller ?? fallback, focusNode: widget.focusNode, enabled: widget.enabled,
    semanticLabel: widget.label, semanticErrorText: widget.error, error: widget.error != null,
    onChanged: widget.onChanged, onEditingComplete: widget.onEditingComplete,
    maxLines: widget.maxLines, readOnly: widget.readOnly, autofocus: widget.autofocus, obscureText: widget.obscureText,
    selectionControls: AfTextSelectionControls(), style: DefaultTextStyle.of(context).style,
    contextMenuBuilder: (_, state) => AfContextMenu(state.contextMenuAnchors, state.contextMenuButtonItems),
    builder: (c, state, editor) => AfFocusRing(focused: state.isFocused, child: AfCard(
      child: Column(crossAxisAlignment: CrossAxisAlignment.start, mainAxisSize: MainAxisSize.min,
        children: [Text(widget.label, style: const TextStyle(fontSize: 11)), editor,
          if (widget.error case final String error) Text(error, style: TextStyle(color: afColor(c,'status.danger')))]))));
}

class AfCard extends StatelessWidget {
  const AfCard({required this.child, super.key});
  final Widget child;
  @override Widget build(BuildContext context) => Container(padding: const EdgeInsets.all(10),
    decoration: BoxDecoration(color: afColor(context,'surface'), borderRadius: BorderRadius.circular(9),
      border: Border.all(width: AfMetrics.hairline(context), color: afColor(context,'ink').withValues(alpha:.16))),
    child: child);
}

class AfListTile extends StatelessWidget {
  const AfListTile({required this.title, required this.subtitle, required this.trailing, super.key});
  final Widget title, subtitle, trailing;
  @override Widget build(BuildContext context) => Row(children: [
    Expanded(child: Column(crossAxisAlignment: CrossAxisAlignment.start, children: [title,subtitle])), trailing]);
}

class AfDisclosure extends StatelessWidget {
  const AfDisclosure({required this.title, required this.children, super.key});
  final Widget title;
  final List<Widget> children;
  @override Widget build(BuildContext context) => NakedDisclosure(panel: Column(children:children),
    child: Padding(padding: const EdgeInsets.all(8), child: title));
}

class AfFilterChip extends StatelessWidget {
  const AfFilterChip({required this.label, required this.selected, required this.onSelected, super.key});
  final Widget label;
  final bool selected;
  final ValueChanged<bool> onSelected;
  @override Widget build(BuildContext context) => Semantics(selected: selected,
    child: AfButton(primary: selected, onPressed: () => onSelected(!selected), child: label));
}

class AfSlider extends StatelessWidget {
  const AfSlider({required this.value, required this.max, required this.label, required this.onChanged, super.key});
  final double value, max;
  final String label;
  final ValueChanged<double>? onChanged;
  @override Widget build(BuildContext context) => NakedSlider(values:[value], max: max > 0 ? max : 1,
    semanticLabels: [label], enabled: onChanged != null, onChanged: (v) => onChanged?.call(v.first),
    child: SizedBox(height: 28, child: Stack(alignment: Alignment.center, children: [
      Container(height: 3, color: afColor(context,'sidebar')),
      Align(alignment: AlignmentDirectional(max > 0 ? 2 * value/max - 1 : -1, 0),
        child: Container(width: 14, height: 14, decoration: BoxDecoration(
          shape: BoxShape.circle, color: afColor(context,'accent'))))])));
}

class AfSwitch extends StatelessWidget {
  const AfSwitch(this.label, this.value, this.onChanged, {super.key});
  final String label;
  final bool value;
  final ValueChanged<bool> onChanged;
  @override Widget build(BuildContext context) => NakedToggle(asSwitch: true,
    value: value, onChanged: onChanged, child: AfCard(child: Text('${value ? "●" : "○"}  $label')));
}

class AfCheckbox extends AfSwitch {
  const AfCheckbox(super.label, super.value, super.onChanged, {super.key});
  @override Widget build(BuildContext context) => NakedCheckbox(value: value,
    onChanged: (v) => onChanged(v == true), child: Row(mainAxisSize: MainAxisSize.min, children: [Container(width: 14,height: 14,
      decoration: BoxDecoration(border: Border.all(width: AfMetrics.hairline(context),color: afColor(context,'ink')),
        color: value ? afColor(context,'accent') : null)), Text('  $label')]));
}

Future<void> afAlert(BuildContext context, String title, Widget content) =>
  showNakedAlertDialog<void>(context: context, semanticLabel: title, barrierColor: const Color(0x66000000),
    builder: (c) => Center(child: AfCard(child: Column(mainAxisSize: MainAxisSize.min, children: [
      Text(title), content, AfButton(onPressed: () => Navigator.pop(c), child: const Text('OK'))]))));

class AfBadge extends StatelessWidget {
  const AfBadge(this.text, {this.role = 'accent', super.key});
  final String text, role;
  @override Widget build(BuildContext context) => Container(
    padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
    decoration: BoxDecoration(color: afColor(context,role).withValues(alpha:.11), borderRadius: BorderRadius.circular(6)),
    child: Text(text, style: TextStyle(color: afColor(context,role), fontSize: 12)));
}

class AfAvatar extends StatelessWidget {
  const AfAvatar(this.id, this.initials, {super.key});
  final String id, initials;
  @override Widget build(BuildContext context) => Container(
    decoration: BoxDecoration(shape: BoxShape.circle, border: Border.all(
      width: AfThemeData.organizationWidth, color: AfTheme.of(context).organizationColor(id))),
    padding: const EdgeInsets.all(8), child: Text(initials));
}

class AfDivider extends StatelessWidget {
  const AfDivider({super.key});
  @override Widget build(BuildContext context) => Container(height: AfMetrics.hairline(context),
    color: afColor(context,'ink').withValues(alpha:.18));
}

class AfProgress extends StatelessWidget {
  const AfProgress(this.fraction, {super.key});
  final double fraction;
  @override Widget build(BuildContext context) => Semantics(value: '${(fraction * 100).round()}%',
    child: Container(height: 5, color: afColor(context,'sidebar'), alignment: AlignmentDirectional.centerStart,
      child: FractionallySizedBox(widthFactor: fraction, heightFactor: 1, child: ColoredBox(color: afColor(context,'accent')))));
}

class AfHeading extends StatelessWidget {
  const AfHeading(this.text, {super.key});
  final String text;
  @override Widget build(BuildContext context) => Semantics(header: true, child: Text(text,
    style: const TextStyle(fontSize: 26, letterSpacing: -.7,
      fontWeight: FontWeight.w600, fontVariations: [FontVariation.weight(600)])));
}

class AfMetric extends StatelessWidget {
  const AfMetric(this.caption, this.amount, this.progress, {super.key});
  final String caption, amount;
  final double progress;
  @override Widget build(BuildContext context) => AfCard(child: Column(
    crossAxisAlignment: CrossAxisAlignment.start, spacing: 12, children: [
      Text(caption), AfHeading(amount), AfProgress(progress)]));
}

/// Keep label layout independent of changes to the row pitch.
class AfCell extends StatelessWidget {
  const AfCell({required this.child, super.key});
  final Widget child;
  @override Widget build(BuildContext context) => SizedBox(
    height: AfTheme.of(context, aspect: AfThemeAspect.density).rowHeight,
    child: ColoredBox(color: afColor(context,'surface'),
      child: Align(alignment: AlignmentDirectional.centerStart, child: child)));
}

class AfSwatch extends StatelessWidget {
  const AfSwatch(this.role, {super.key});
  final String role;
  @override Widget build(BuildContext context) => SizedBox(width: 108, child: AfCard(
    child: Column(spacing: 6, children: [
      Container(height: 52, color: afColor(context,role)),
      Text(role.split('.').last, style: const TextStyle(fontSize: 12)),
    ])));
}

class AfKeyHint extends StatelessWidget {
  const AfKeyHint(this.keys, this.action, {super.key});
  final String keys, action;
  @override Widget build(BuildContext context) => Row(mainAxisSize: MainAxisSize.min, children: [
    AfBadge(keys,role:'accounting.credit'), Text('  $action')]);
}

class AfOrganizationStrip extends StatelessWidget {
  const AfOrganizationStrip({super.key});
  @override Widget build(BuildContext context) => Row(children: [
    for (var i = 1; i <= 12; i++) Expanded(child: Semantics(label: 'Organization $i',
      child: Container(height: AfThemeData.organizationWidth, color: afColor(context,'organization.$i')))),
  ]);
}
