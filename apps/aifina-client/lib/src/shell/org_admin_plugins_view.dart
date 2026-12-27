/// Read-only company module requirements & compatibility review view for `org_admin`.
///
/// Mirrors `L66a` / `L66b` (`Z232`, `aifina.org_admin.plugins` + `review_module`).
/// - Requires confirmed [OrgAdminPluginsDataSource]; otherwise stays fail-closed.
/// - Viewing requires `plugin.catalog.read`; enabling requires separate `plugin.org.enable`.
/// - Zero enabling, zero permission granting, zero cross-org (`org B`) leakage, and zero
///   `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kOrgPluginsScreenId = 'aifina.org_admin.plugins';
const String kOrgPluginsReviewActionId = 'review_module';
const String kOrgPluginsUnconfiguredMsg =
    'Источник каталога модулей компании не подключён. Действие «Проверить модуль» закрыто до подтверждения источника.';
const String kOrgPluginsDisabledMsg =
    'Модуль отключён или недоступен. Старое действие больше не выполняется; перечитайте каталог компании.';
const String kOrgPluginsForbiddenMsg =
    'Недостаточно прав для просмотра каталога модулей компании (требуется plugin.catalog.read).';
const String kOrgPluginsNoEnableNote =
    'Включение модулей требует отдельного права plugin.org.enable и подтверждённой операции. Просмотр не включает модуль и не выдаёт права.';
const String kOrgPluginsEmptyReadonlyMsg =
    'В компании пока нет доступных модулей. Шаг «Открыть каталог» закрыт без права plugin.catalog.read.';

enum OrgPluginMode { active, readOnly, disabled }

enum OrgPluginsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class OrgPluginItem {
  const OrgPluginItem({
    required this.moduleId,
    required this.version,
    required this.generation,
    required this.title,
    required this.origin,
    required this.mode,
    required this.requiredAbilities,
    required this.compatible,
    required this.orgId,
    this.compatibilityNote = '',
    this.unavailableReason = '',
    this.sourceConfirmed = true,
  });

  final String moduleId;
  final String version;
  final int generation;
  final String title;
  final String origin;
  final OrgPluginMode mode;
  final List<String> requiredAbilities;
  final bool compatible;
  final String compatibilityNote;
  final String unavailableReason;
  final String orgId;
  final bool sourceConfirmed;

  String get identityKey => '$moduleId@$generation';

  bool get canReview =>
      sourceConfirmed &&
      mode == OrgPluginMode.active &&
      compatible &&
      unavailableReason.trim().isEmpty;

  String get modeLabel => switch (mode) {
    OrgPluginMode.active => 'Активен',
    OrgPluginMode.readOnly => 'Только просмотр',
    OrgPluginMode.disabled => 'Отключён',
  };
}

final class OrgPluginListResponse {
  const OrgPluginListResponse({
    required this.orgId,
    required this.canReadCatalog,
    required this.canEnableOrg,
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final bool canReadCatalog;
  final bool canEnableOrg;
  final bool complete;
  final String? nextCursor;
  final List<OrgPluginItem> items;
}

final class OrgPluginReviewResult {
  const OrgPluginReviewResult({
    required this.orgId,
    required this.module,
    this.permissionsVersion = '',
  });

  final String orgId;
  final String permissionsVersion;
  final OrgPluginItem module;
}

abstract interface class OrgAdminPluginsDataSource {
  Future<OrgPluginListResponse> listPlugins({
    required String orgId,
    String? cursor,
    int limit = 20,
  });

  Future<OrgPluginReviewResult> reviewModule({
    required String orgId,
    required String moduleId,
    required int generation,
  });
}

/// Host-side state kept outside destroyed panel widgets so resizes
/// (1365 / 1366 / 1367 px) preserve selection/results while context switches,
/// revocation (`p8`), and app collapse wipe all closed text immediately.
final class OrgAdminPluginsController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  OrgPluginsStatus _status = OrgPluginsStatus.idle;
  bool _canReadCatalog = false;
  bool _canEnableOrg = false;
  bool _complete = false;
  String? _nextCursor;
  List<OrgPluginItem> _items = <OrgPluginItem>[];
  OrgPluginItem? _selected;
  String _selectedKey = '';
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  OrgPluginsStatus get status => _status;
  bool get canReadCatalog => _canReadCatalog;
  bool get canEnableOrg => _canEnableOrg;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<OrgPluginItem> get items => List<OrgPluginItem>.unmodifiable(_items);
  OrgPluginItem? get selected => _selected;
  String get selectedKey => _selectedKey;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  void _wipe() {
    _status = OrgPluginsStatus.idle;
    _canReadCatalog = false;
    _canEnableOrg = false;
    _complete = false;
    _nextCursor = null;
    _items = <OrgPluginItem>[];
    _selected = null;
    _selectedKey = '';
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeOrgId = orgId;
    _activePermissionsVersion = permissionsVersion;
    _wipe();
  }

  void clearOnRevocation({String message = kOrgPluginsForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = OrgPluginsStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = OrgPluginsStatus.unconfigured;
    _errorMessage = kOrgPluginsUnconfiguredMsg;
  }

  Future<void> load(
    OrgAdminPluginsDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (!loadMore && _activeOrgId != orgId) {
      _contextEpoch++;
      _wipe();
      _activeOrgId = orgId;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? OrgPluginsStatus.loadingMore : OrgPluginsStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listPlugins(orgId: orgId, cursor: cursor);
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        // Drop cross-org (`org B`) payload immediately without mutating state.
        _notice = 'Ответ относится к другой компании и отклонён.';
        _status = _items.isEmpty ? OrgPluginsStatus.error : OrgPluginsStatus.ok;
        _errorMessage = 'Контекст компании не совпадает.';
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте каталог модулей компании.');
        onChanged();
        return;
      }
      _canReadCatalog = resp.canReadCatalog;
      _canEnableOrg = resp.canEnableOrg;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!_canReadCatalog) {
        _items = <OrgPluginItem>[];
        _selected = null;
        _selectedKey = '';
        _status = OrgPluginsStatus.forbidden;
        _errorMessage = kOrgPluginsForbiddenMsg;
        onChanged();
        return;
      }

      final byKey = <String, OrgPluginItem>{
        if (loadMore)
          for (final existing in _items) existing.identityKey: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId) continue; // strict tenant filter
        byKey[item.identityKey] = item;
      }
      _items = byKey.values.toList(growable: false);
      if (_selected != null) {
        final refreshed = byKey[_selected!.identityKey];
        if (refreshed == null || !refreshed.canReview) {
          _selected = null;
          _notice = kOrgPluginsDisabledMsg;
        } else {
          _selected = refreshed;
        }
      }
      _status = _items.isEmpty && _complete ? OrgPluginsStatus.empty : OrgPluginsStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kOrgPluginsForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = OrgPluginsStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить каталог модулей компании.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }

  Future<void> reviewModule(
    OrgAdminPluginsDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required OrgPluginItem item,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (!item.canReview || item.orgId != orgId) {
      _selected = null;
      _notice = item.unavailableReason.isNotEmpty
          ? item.unavailableReason
          : kOrgPluginsDisabledMsg;
      onChanged();
      return;
    }
    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _selectedKey = item.identityKey;
    _notice = '';
    _errorMessage = '';
    onChanged();

    try {
      final res = await source.reviewModule(
        orgId: orgId,
        moduleId: item.moduleId,
        generation: item.generation,
      );
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (res.orgId != orgId || res.module.orgId != orgId) {
        _selected = null;
        _errorMessage = 'Ответ относится к другой компании и отклонён.';
        onChanged();
        return;
      }
      if (res.permissionsVersion.isNotEmpty &&
          permissionsVersion.isNotEmpty &&
          res.permissionsVersion != permissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Повторите проверку модуля.');
        onChanged();
        return;
      }
      final updated = res.module;
      _items = _items
          .map((e) => e.identityKey == updated.identityKey ? updated : e)
          .toList(growable: false);
      if (!updated.canReview) {
        _selected = updated;
        _notice = updated.unavailableReason.isNotEmpty
            ? updated.unavailableReason
            : kOrgPluginsDisabledMsg;
      } else {
        _selected = updated;
      }
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kOrgPluginsForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _notice = kOrgPluginsDisabledMsg;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось проверить модуль.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class OrgAdminPluginsView extends StatelessWidget {
  const OrgAdminPluginsView({
    super.key,
    required this.controller,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onOpenCatalog,
    required this.onReviewModule,
    required this.onOpenHelp,
    required this.onOpenPluginsSection,
    this.section = 'plugins',
    this.rolesView,
    this.studioView,
    this.settingsView,
  });

  final OrgAdminPluginsController controller;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenCatalog;
  final ValueChanged<OrgPluginItem> onReviewModule;
  final VoidCallback onOpenHelp;
  final VoidCallback onOpenPluginsSection;
  final String section;
  final Widget? rolesView;
  final Widget? studioView;
  final Widget? settingsView;

  @override
  Widget build(BuildContext context) {
    if (section == 'roles') {
      if (rolesView != null) {
        return rolesView!;
      }
      return AfCard(
        key: const ValueKey('org_admin_roles_view'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            const Text('Назначения компании', softWrap: true),
            const Text(
              'Действующие назначения организации. Для проверки требований расширений перейдите в «Расширения».',
              softWrap: true,
            ),
            AfButton(
              key: const ValueKey('org_admin_go_plugins_btn'),
              onPressed: onOpenPluginsSection,
              child: const Text('Перейти в «Расширения»'),
            ),
          ],
        ),
      );
    }

    if (section == 'studio' && studioView != null) {
      return studioView!;
    }

    if (section == 'org_settings') {
      if (settingsView != null) {
        return settingsView!;
      }
      return const AfCard(
        key: ValueKey('org_admin_settings_view'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 6,
          children: [
            Text('Компания', softWrap: true),
            Text('Реквизиты, направления и настройки организации.', softWrap: true),
          ],
        ),
      );
    }

    final status = controller.status;
    final selected = controller.selected;
    return AfCard(
      key: const ValueKey('org_admin_plugins_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Расширения компании',
            key: ValueKey('org_admin_plugins_heading'),
            softWrap: true,
          ),
          const Text(
            kOrgPluginsNoEnableNote,
            key: ValueKey('org_admin_plugins_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: чтение каталога plugin.catalog.read — ${controller.canReadCatalog ? 'да' : 'нет'}; включение plugin.org.enable — ${controller.canEnableOrg ? 'да' : 'нет'}',
            key: const ValueKey('org_admin_plugins_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('org_admin_plugins_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать каталог компании'),
              ),
              AfButton(
                key: const ValueKey('org_admin_plugins_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == OrgPluginsStatus.unconfigured)
            AfCard(
              key: const ValueKey('org_admin_plugins_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == OrgPluginsStatus.loading || status == OrgPluginsStatus.loadingMore)
            const Text(
              'Загрузка каталога модулей компании…',
              key: ValueKey('org_admin_plugins_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('org_admin_plugins_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == OrgPluginsStatus.forbidden || status == OrgPluginsStatus.error)
            AfCard(
              key: const ValueKey('org_admin_plugins_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == OrgPluginsStatus.empty)
            AfCard(
              key: const ValueKey('org_admin_plugins_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadCatalog
                        ? 'В компании пока нет подключённых модулей.'
                        : kOrgPluginsEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('org_admin_open_catalog_btn'),
                    onPressed: controller.canReadCatalog ? onOpenCatalog : null,
                    child: const Text('Открыть каталог'),
                  ),
                ],
              ),
            ),
          if (controller.items.isNotEmpty)
            Column(
              key: const ValueKey('org_admin_plugins_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('org_plugin_row_${item.moduleId}_v${item.generation}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.title} (${item.version}) · ${item.modeLabel}', softWrap: true),
                        Text('Происхождение · ${item.origin}', softWrap: true),
                        Text(
                          'Требуемые права · ${item.requiredAbilities.isEmpty ? 'нет' : item.requiredAbilities.join(', ')}',
                          softWrap: true,
                        ),
                        Text(
                          'Совместимость · ${item.compatible ? 'совместим' : 'несовместим'}${item.compatibilityNote.isNotEmpty ? ' — ${item.compatibilityNote}' : ''}',
                          softWrap: true,
                        ),
                        if (item.unavailableReason.isNotEmpty)
                          Text(
                            'Причина недоступности · ${item.unavailableReason}',
                            key: ValueKey('org_plugin_reason_${item.moduleId}_v${item.generation}'),
                            softWrap: true,
                          ),
                        AfButton(
                          key: ValueKey('org_plugin_review_${item.moduleId}_v${item.generation}'),
                          focusNode: rowFocusFor(item.identityKey),
                          onPressed: item.canReview ? () => onReviewModule(item) : null,
                          child: const Text('Проверить модуль'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != OrgPluginsStatus.loading &&
              status != OrgPluginsStatus.loadingMore &&
              status != OrgPluginsStatus.forbidden)
            AfButton(
              key: const ValueKey('org_admin_plugins_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (selected != null)
            AfCard(
              key: ValueKey('org_plugin_detail_${selected.moduleId}_v${selected.generation}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Проверка модуля · ${selected.title} (${selected.version})', softWrap: true),
                  Text('Происхождение · ${selected.origin}', softWrap: true),
                  Text(
                    'Требуемые права · ${selected.requiredAbilities.isEmpty ? 'нет' : selected.requiredAbilities.join(', ')}',
                    softWrap: true,
                  ),
                  Text(
                    'Совместимость · ${selected.compatible ? 'совместим' : 'несовместим'}${selected.compatibilityNote.isNotEmpty ? ' — ${selected.compatibilityNote}' : ''}',
                    softWrap: true,
                  ),
                  if (selected.unavailableReason.isNotEmpty)
                    Text('Причина недоступности · ${selected.unavailableReason}', softWrap: true),
                  const Text(
                    'Режим: только проверка требований (без включения и без выдачи прав).',
                    softWrap: true,
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
