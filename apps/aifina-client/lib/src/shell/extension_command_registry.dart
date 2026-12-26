/// Version-bound extension command registry shared by menu, "Все доступные функции",
/// global palette search, extension panel, and keyboard shortcuts.
///
/// Mirrors `L79a` / `L79b` (`Z245`): every recipient, panel, shortcut, and palette hit
/// is bound to `(moduleId, moduleVersion, extensionId, commandId)`. Disabling or
/// upgrading a module (`v3 -> v4` with identical label) immediately removes old commands
/// and fences late replies without deleting business data or substituting `lastDraft`.
library;

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import 'global_palette_search.dart';

final class ExtensionShortcut {
  const ExtensionShortcut({
    required this.physicalKey,
    this.alt = false,
    this.shift = false,
    this.control = false,
    this.label = '',
  });

  final PhysicalKeyboardKey physicalKey;
  final bool alt;
  final bool shift;
  final bool control;
  final String label;

  bool matches(KeyEvent event, HardwareKeyboard keys) =>
      event is KeyDownEvent &&
      event.physicalKey == physicalKey &&
      keys.isAltPressed == alt &&
      keys.isShiftPressed == shift &&
      keys.isControlPressed == control &&
      !keys.isMetaPressed;
}

final class ExtensionCommandInvocation {
  const ExtensionCommandInvocation({
    required this.moduleId,
    required this.moduleVersion,
    required this.extensionId,
    required this.commandId,
    required this.epoch,
  });

  final String moduleId;
  final int moduleVersion;
  final String extensionId;
  final String commandId;
  final int epoch;
}

final class ExtensionCommandEntry {
  const ExtensionCommandEntry({
    required this.moduleId,
    required this.moduleVersion,
    required this.extensionId,
    required this.commandId,
    required this.label,
    required this.routeKey,
    required this.role,
    this.screenId = 'studio.extension_panel',
    this.tooltip = '',
    this.enabled = true,
    this.assigned = true,
    this.shortcut,
    this.onInvoke,
  });

  final String moduleId;
  final int moduleVersion;
  final String extensionId;
  final String commandId;
  final String label;
  final String routeKey;
  final String role;
  final String screenId;
  final String tooltip;
  final bool enabled;
  final bool assigned;
  final ExtensionShortcut? shortcut;
  final Future<String?> Function(ExtensionCommandInvocation invocation)? onInvoke;

  String get identityKey => '$moduleId@v$moduleVersion:$extensionId:$commandId';

  bool isActiveFor({
    required String activeRole,
    required List<String> allowedSections,
  }) =>
      enabled &&
      assigned &&
      moduleId.trim().isNotEmpty &&
      moduleVersion > 0 &&
      extensionId.trim().isNotEmpty &&
      commandId.trim().isNotEmpty &&
      role == activeRole &&
      allowedSections.contains(routeKey);

  bool matchesRecipient(ExtensionCommandRecipient? recipient) =>
      recipient != null &&
      recipient.moduleId == moduleId &&
      recipient.moduleVersion == moduleVersion &&
      recipient.extensionId == extensionId &&
      recipient.commandId == commandId;

  bool matchesPaletteItem(GlobalPaletteItem item) {
    if (item.kind != GlobalPaletteItemKind.command) return false;
    if (!item.isExtensionBound) return false;
    return item.moduleId == moduleId &&
        item.moduleVersion == moduleVersion &&
        item.actionId == commandId &&
        item.routeKey == routeKey &&
        item.role == role;
  }

  GlobalPaletteItem toPaletteItem() => GlobalPaletteItem(
    kind: GlobalPaletteItemKind.command,
    key: identityKey,
    label: label,
    version: moduleVersion,
    role: role,
    routeKey: routeKey,
    screenId: screenId,
    actionId: commandId,
    moduleId: moduleId,
    moduleVersion: moduleVersion,
    shortcutLabel: shortcut?.label ?? '',
  );
}

final class ExtensionCommandRecipient {
  const ExtensionCommandRecipient({
    required this.moduleId,
    required this.moduleVersion,
    required this.extensionId,
    required this.commandId,
    required this.label,
    required this.routeKey,
    required this.invocationEpoch,
    this.tooltip = '',
    this.shortcutLabel = '',
  });

  factory ExtensionCommandRecipient.fromEntry(
    ExtensionCommandEntry entry, {
    required int invocationEpoch,
  }) => ExtensionCommandRecipient(
    moduleId: entry.moduleId,
    moduleVersion: entry.moduleVersion,
    extensionId: entry.extensionId,
    commandId: entry.commandId,
    label: entry.label,
    routeKey: entry.routeKey,
    invocationEpoch: invocationEpoch,
    tooltip: entry.tooltip,
    shortcutLabel: entry.shortcut?.label ?? '',
  );

  final String moduleId;
  final int moduleVersion;
  final String extensionId;
  final String commandId;
  final String label;
  final String routeKey;
  final int invocationEpoch;
  final String tooltip;
  final String shortcutLabel;

  String get identityKey => '$moduleId@v$moduleVersion:$extensionId:$commandId';
}

final class ExtensionCommandPanel extends StatelessWidget {
  const ExtensionCommandPanel({
    super.key,
    required this.recipient,
    required this.loading,
    required this.resultText,
    required this.errorText,
    required this.onClose,
    required this.onOpenHelp,
    this.slotWidget,
  });

  final ExtensionCommandRecipient recipient;
  final bool loading;
  final String resultText;
  final String errorText;
  final VoidCallback onClose;
  final VoidCallback onOpenHelp;
  final Widget? slotWidget;

  @override
  Widget build(BuildContext context) {
    return AfCard(
      key: ValueKey('extension_panel_${recipient.moduleId}_v${recipient.moduleVersion}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(recipient.label, key: const ValueKey('extension_panel_title'), softWrap: true),
          Text(
            'Модуль · ${recipient.moduleId} · v${recipient.moduleVersion}',
            key: const ValueKey('extension_panel_version'),
            softWrap: true,
          ),
          if (recipient.tooltip.isNotEmpty)
            Text(recipient.tooltip, key: const ValueKey('extension_panel_tooltip'), softWrap: true),
          if (recipient.shortcutLabel.isNotEmpty)
            Text(
              'Сочетание · ${recipient.shortcutLabel}',
              key: const ValueKey('extension_panel_shortcut'),
              softWrap: true,
            ),
          if (loading)
            const Text('Выполняется проверка команды модуля…', key: ValueKey('extension_panel_loading'), softWrap: true),
          if (resultText.isNotEmpty)
            Text(resultText, key: const ValueKey('extension_panel_result'), softWrap: true),
          if (errorText.isNotEmpty)
            AfCard(
              key: const ValueKey('extension_panel_error'),
              child: Text(errorText, softWrap: true),
            ),
          if (slotWidget != null) slotWidget!,
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('extension_panel_close_btn'),
                onPressed: onClose,
                child: const Text('Закрыть расширение'),
              ),
              AfButton(
                key: const ValueKey('extension_panel_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

final class AllFunctionsDirectoryCard extends StatelessWidget {
  const AllFunctionsDirectoryCard({
    super.key,
    required this.commands,
    required this.onInvoke,
  });

  final List<ExtensionCommandEntry> commands;
  final ValueChanged<ExtensionCommandEntry> onInvoke;

  @override
  Widget build(BuildContext context) {
    return AfCard(
      key: const ValueKey('all_functions_extensions_section'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          const Text('Все доступные функции', softWrap: true),
          if (commands.isEmpty)
            const Text(
              'Активных команд расширений нет.',
              key: ValueKey('all_functions_extensions_empty'),
              softWrap: true,
            )
          else
            for (final cmd in commands)
              AfButton(
                key: ValueKey('all_functions_ext_${cmd.moduleId}_v${cmd.moduleVersion}_${cmd.commandId}'),
                onPressed: () => onInvoke(cmd),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text('${cmd.label} (v${cmd.moduleVersion})', softWrap: true),
                    if (cmd.tooltip.isNotEmpty) Text(cmd.tooltip, softWrap: true),
                    if (cmd.shortcut != null && cmd.shortcut!.label.isNotEmpty)
                      Text('Клавиша · ${cmd.shortcut!.label}', softWrap: true),
                  ],
                ),
              ),
        ],
      ),
    );
  }
}
