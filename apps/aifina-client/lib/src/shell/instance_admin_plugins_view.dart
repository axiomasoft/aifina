/// Read-only installation package compatibility view for `instance_admin`.
///
/// Mirrors `L71a` / `L71b` (`Z237`, `aifina.instance_admin.plugins` + `show_compatibility`).
/// - Requires confirmed [InstanceAdminPluginsDataSource]; otherwise stays fail-closed.
/// - Viewing and checking compatibility require both `plugin.catalog.read` and
///   instance-level version read access (`canReadInstanceVersions`).
/// - Zero installation, zero enabling in companies (`org A`/`org B`), zero unauthorized
///   company leakage, zero stale list leakage across installation switches, and zero
///   `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kInstancePluginsScreenId = 'aifina.instance_admin.plugins';
const String kInstancePluginsCompatActionId = 'show_compatibility';
const String kInstancePluginsUnconfiguredMsg =
    'Источник пакетов установки не подключён. Действие «Проверить совместимость» закрыто до подтверждения источника.';
const String kInstancePluginsForbiddenMsg =
    'Недостаточно прав для просмотра пакетов установки (требуются plugin.catalog.read и допуск к версиям по установке).';
const String kInstancePluginsNoMutateNote =
    'Проверка совместимости выполняется только на чтение: повтор ничего не устанавливает и не включает пакеты в компаниях.';
const String kInstancePluginsEmptyReadonlyMsg =
    'В установке нет доступных пакетов. Шаг «Выбрать пакет» закрыт без plugin.catalog.read и допуска к версиям по установке.';
const String kInstancePluginsMismatchMsg =
    'Ответ относится к другой установке или компании и отклонён. Заново выберите установку и перечитайте зависимости.';

enum InstancePluginsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class InstancePackageDependency {
  const InstancePackageDependency({
    required this.dependencyId,
    required this.requiredVersion,
  });

  final String dependencyId;
  final String requiredVersion;
}

final class InstancePackageCompanyState {
  const InstancePackageCompanyState({
    required this.orgId,
    required this.orgTitle,
    required this.allowed,
    required this.dependencyVersions,
  });

  final String orgId;
  final String orgTitle;
  final bool allowed;

  /// Map of `dependencyId -> installedVersion` inside this company.
  final Map<String, String> dependencyVersions;
}

final class InstancePackageMismatch {
  const InstancePackageMismatch({
    required this.orgId,
    required this.orgTitle,
    required this.dependencyId,
    required this.requiredVersion,
    required this.availableVersion,
  });

  final String orgId;
  final String orgTitle;
  final String dependencyId;
  final String requiredVersion;
  final String availableVersion;
}

final class InstancePackageItem {
  const InstancePackageItem({
    required this.packageId,
    required this.version,
    required this.generation,
    required this.title,
    required this.instanceId,
    required this.dependencies,
    required this.companies,
    this.sourceConfirmed = true,
    this.unavailableReason = '',
  });

  final String packageId;
  final String version;
  final int generation;
  final String title;
  final String instanceId;
  final List<InstancePackageDependency> dependencies;
  final List<InstancePackageCompanyState> companies;
  final bool sourceConfirmed;
  final String unavailableReason;

  String get identityKey => '$packageId@$generation';

  bool get canCheckCompatibility => sourceConfirmed && unavailableReason.trim().isEmpty;

  /// Strict perimeter: only companies explicitly marked `allowed`.
  List<InstancePackageCompanyState> get allowedCompanies =>
      companies.where((c) => c.allowed).toList(growable: false);

  /// Computes incompatibilities strictly inside the allowed company perimeter.
  List<InstancePackageMismatch> get mismatches {
    final result = <InstancePackageMismatch>[];
    for (final company in allowedCompanies) {
      for (final dep in dependencies) {
        final actual = company.dependencyVersions[dep.dependencyId] ?? 'отсутствует';
        if (actual != dep.requiredVersion) {
          result.add(
            InstancePackageMismatch(
              orgId: company.orgId,
              orgTitle: company.orgTitle,
              dependencyId: dep.dependencyId,
              requiredVersion: dep.requiredVersion,
              availableVersion: actual,
            ),
          );
        }
      }
    }
    return List<InstancePackageMismatch>.unmodifiable(result);
  }
}

final class InstancePackageListResponse {
  const InstancePackageListResponse({
    required this.instanceId,
    required this.canReadCatalog,
    required this.canReadInstanceVersions,
    required this.complete,
    required this.items,
    this.orgId = '',
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String instanceId;
  final String orgId;
  final String permissionsVersion;
  final bool canReadCatalog;
  final bool canReadInstanceVersions;
  final bool complete;
  final String? nextCursor;
  final List<InstancePackageItem> items;
}

final class InstancePackageCompatResult {
  const InstancePackageCompatResult({
    required this.instanceId,
    required this.package,
    this.orgId = '',
    this.permissionsVersion = '',
  });

  final String instanceId;
  final String orgId;
  final String permissionsVersion;
  final InstancePackageItem package;
}

/// Read-only data source for `instance_admin` package compatibility checks.
///
/// Intentionally exposes zero install/enable/grant methods.
abstract interface class InstanceAdminPluginsDataSource {
  Future<InstancePackageListResponse> listPackages({
    required String instanceId,
    required String orgId,
    String? cursor,
    int limit = 20,
  });

  Future<InstancePackageCompatResult> showCompatibility({
    required String instanceId,
    required String orgId,
    required String packageId,
    required int generation,
  });
}

/// Host-side controller stored outside destroyed panel widgets so resizes
/// (1365 / 1366 / 1367 px) keep selection and compatibility report while
/// installation/org switches, `p8` revocation, and app collapse wipe all closed text.
final class InstanceAdminPluginsController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeInstanceId = '';
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  InstancePluginsStatus _status = InstancePluginsStatus.idle;
  bool _canReadCatalog = false;
  bool _canReadInstanceVersions = false;
  bool _complete = false;
  String? _nextCursor;
  List<InstancePackageItem> _items = <InstancePackageItem>[];
  InstancePackageItem? _selected;
  String _selectedKey = '';
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  InstancePluginsStatus get status => _status;
  bool get canReadCatalog => _canReadCatalog;
  bool get canReadInstanceVersions => _canReadInstanceVersions;
  bool get canSelectPackage => _canReadCatalog && _canReadInstanceVersions;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<InstancePackageItem> get items => List<InstancePackageItem>.unmodifiable(_items);
  InstancePackageItem? get selected => _selected;
  String get selectedKey => _selectedKey;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  void _wipe() {
    _status = InstancePluginsStatus.idle;
    _canReadCatalog = false;
    _canReadInstanceVersions = false;
    _complete = false;
    _nextCursor = null;
    _items = <InstancePackageItem>[];
    _selected = null;
    _selectedKey = '';
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String instanceId,
    required String orgId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeInstanceId = instanceId;
    _activeOrgId = orgId;
    _activePermissionsVersion = permissionsVersion;
    _wipe();
  }

  void clearOnRevocation({String message = kInstancePluginsForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = InstancePluginsStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = InstancePluginsStatus.unconfigured;
    _errorMessage = kInstancePluginsUnconfiguredMsg;
  }

  Future<void> load(
    InstanceAdminPluginsDataSource? source, {
    required String instanceId,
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
    if (!loadMore && (_activeInstanceId != instanceId || _activeOrgId != orgId)) {
      _contextEpoch++;
      _wipe();
      _activeInstanceId = instanceId;
      _activeOrgId = orgId;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? InstancePluginsStatus.loadingMore : InstancePluginsStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listPackages(
        instanceId: instanceId,
        orgId: orgId,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId ||
          _activeOrgId != orgId) {
        return;
      }
      if (resp.instanceId != instanceId ||
          (resp.orgId.isNotEmpty && orgId.isNotEmpty && resp.orgId != orgId)) {
        _wipe();
        _status = InstancePluginsStatus.error;
        _errorMessage = kInstancePluginsMismatchMsg;
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation();
        onChanged();
        return;
      }
      _canReadCatalog = resp.canReadCatalog;
      _canReadInstanceVersions = resp.canReadInstanceVersions;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!canSelectPackage) {
        _items = <InstancePackageItem>[];
        _selected = null;
        _selectedKey = '';
        _notice = '';
        _status = InstancePluginsStatus.forbidden;
        _errorMessage = kInstancePluginsForbiddenMsg;
        onChanged();
        return;
      }

      final byKey = <String, InstancePackageItem>{
        if (loadMore)
          for (final existing in _items) existing.identityKey: existing,
      };
      for (final item in resp.items) {
        if (item.instanceId != instanceId) continue;
        byKey[item.identityKey] = item;
      }
      _items = byKey.values.toList(growable: false);
      if (_selected != null) {
        final refreshed = byKey[_selected!.identityKey];
        if (refreshed == null || !refreshed.canCheckCompatibility) {
          _selected = null;
          _notice = 'Выбранный пакет больше недоступен. Перечитайте список пакетов установки.';
        } else {
          _selected = refreshed;
        }
      }
      _status = _items.isEmpty && _complete
          ? InstancePluginsStatus.empty
          : InstancePluginsStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId ||
          _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = InstancePluginsStatus.error;
      _errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось загрузить пакеты установки. Заново выберите установку и перечитайте зависимости.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }

  Future<void> showCompatibility(
    InstanceAdminPluginsDataSource? source, {
    required String instanceId,
    required String orgId,
    required String permissionsVersion,
    required InstancePackageItem item,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (!canSelectPackage || !item.canCheckCompatibility || item.instanceId != instanceId) {
      _selected = null;
      _notice = item.unavailableReason.isNotEmpty
          ? item.unavailableReason
          : kInstancePluginsForbiddenMsg;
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
      final res = await source.showCompatibility(
        instanceId: instanceId,
        orgId: orgId,
        packageId: item.packageId,
        generation: item.generation,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId ||
          _activeOrgId != orgId) {
        return;
      }
      if (res.instanceId != instanceId ||
          res.package.instanceId != instanceId ||
          (res.orgId.isNotEmpty && orgId.isNotEmpty && res.orgId != orgId)) {
        _wipe();
        _status = InstancePluginsStatus.error;
        _errorMessage = kInstancePluginsMismatchMsg;
        onChanged();
        return;
      }
      if (res.permissionsVersion.isNotEmpty &&
          permissionsVersion.isNotEmpty &&
          res.permissionsVersion != permissionsVersion) {
        clearOnRevocation();
        onChanged();
        return;
      }
      final updated = res.package;
      _items = _items
          .map((e) => e.identityKey == updated.identityKey ? updated : e)
          .toList(growable: false);
      _selected = updated;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId ||
          _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = InstancePluginsStatus.error;
      _errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось проверить совместимость пакета.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class InstanceAdminPluginsView extends StatelessWidget {
  const InstanceAdminPluginsView({
    super.key,
    required this.controller,
    required this.instanceId,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onSelectPackage,
    required this.onShowCompatibility,
    required this.onOpenHelp,
    required this.onOpenPluginsSection,
    this.section = 'system',
    this.systemView,
    this.rolesView,
    this.licensingView,
  });

  final InstanceAdminPluginsController controller;
  final String instanceId;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onSelectPackage;
  final ValueChanged<InstancePackageItem> onShowCompatibility;
  final VoidCallback onOpenHelp;
  final VoidCallback onOpenPluginsSection;
  final String section;
  final Widget? systemView;
  final Widget? rolesView;
  final Widget? licensingView;

  @override
  Widget build(BuildContext context) {
    if (section == 'system') {
      if (systemView != null) {
        return systemView!;
      }
      return AfCard(
        key: const ValueKey('instance_admin_system_view'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            const Text('Состояние системы', softWrap: true),
            const Text(
              'Службы, резервная копия и текущая версия узла без финансовых данных.',
              softWrap: true,
            ),
            AfButton(
              key: const ValueKey('instance_admin_go_plugins_btn'),
              onPressed: onOpenPluginsSection,
              child: const Text('Перейти к «Пакетам установки»'),
            ),
          ],
        ),
      );
    }
    if (section == 'roles') {
      if (rolesView != null) {
        return rolesView!;
      }
      return const AfCard(
        key: ValueKey('instance_admin_roles_view'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 6,
          children: [
            Text('Назначения установки', softWrap: true),
            Text('Границы прав установки и компаний. Без доступа к финансовым данным.', softWrap: true),
          ],
        ),
      );
    }
    if (section == 'licensing') {
      if (licensingView != null) {
        return licensingView!;
      }
      return const AfCard(
        key: ValueKey('instance_admin_licensing_view'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 6,
          children: [
            Text('Лицензии и места', softWrap: true),
            Text('Редакция, закреплённые и занятые места установки.', softWrap: true),
          ],
        ),
      );
    }

    final status = controller.status;
    final selected = controller.selected;
    return AfCard(
      key: const ValueKey('instance_admin_plugins_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Пакеты установки',
            key: ValueKey('instance_admin_plugins_heading'),
            softWrap: true,
          ),
          Text(
            'Установка: ${instanceId.isEmpty ? 'не выбрана' : instanceId}. $kInstancePluginsNoMutateNote',
            key: const ValueKey('instance_admin_plugins_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: plugin.catalog.read — ${controller.canReadCatalog ? 'да' : 'нет'}; версии по установке — ${controller.canReadInstanceVersions ? 'да' : 'нет'}',
            key: const ValueKey('instance_admin_plugins_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('instance_admin_plugins_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать пакеты установки'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_plugins_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == InstancePluginsStatus.unconfigured)
            AfCard(
              key: const ValueKey('instance_admin_plugins_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == InstancePluginsStatus.loading ||
              status == InstancePluginsStatus.loadingMore)
            const Text(
              'Загрузка пакетов установки…',
              key: ValueKey('instance_admin_plugins_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('instance_admin_plugins_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == InstancePluginsStatus.forbidden ||
              status == InstancePluginsStatus.error)
            AfCard(
              key: const ValueKey('instance_admin_plugins_error'),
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
          if (status == InstancePluginsStatus.empty)
            AfCard(
              key: const ValueKey('instance_admin_plugins_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canSelectPackage
                        ? 'В установке пока нет применённых пакетов.'
                        : kInstancePluginsEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('instance_admin_select_package_btn'),
                    onPressed: controller.canSelectPackage ? onSelectPackage : null,
                    child: const Text('Выбрать пакет'),
                  ),
                ],
              ),
            ),
          if (controller.items.isNotEmpty)
            Column(
              key: const ValueKey('instance_admin_plugins_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('instance_pkg_row_${item.packageId}_v${item.generation}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.title} (${item.version})', softWrap: true),
                        Text(
                          'Зависимости · ${item.dependencies.isEmpty ? 'нет' : item.dependencies.map((d) => '${d.dependencyId} ${d.requiredVersion}').join(', ')}',
                          softWrap: true,
                        ),
                        Text(
                          'Доступный периметр · ${item.allowedCompanies.isEmpty ? 'нет компаний' : item.allowedCompanies.map((c) => c.orgTitle).join(', ')}',
                          softWrap: true,
                        ),
                        Text(
                          'Несовместимости · ${item.mismatches.length}',
                          key: ValueKey('instance_pkg_mismatches_${item.packageId}_v${item.generation}'),
                          softWrap: true,
                        ),
                        if (item.unavailableReason.isNotEmpty)
                          Text('Причина · ${item.unavailableReason}', softWrap: true),
                        AfButton(
                          key: ValueKey('instance_pkg_compat_${item.packageId}_v${item.generation}'),
                          focusNode: rowFocusFor(item.identityKey),
                          onPressed: item.canCheckCompatibility
                              ? () => onShowCompatibility(item)
                              : null,
                          child: const Text('Проверить совместимость'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != InstancePluginsStatus.loading &&
              status != InstancePluginsStatus.loadingMore &&
              status != InstancePluginsStatus.forbidden)
            AfButton(
              key: const ValueKey('instance_admin_plugins_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (selected != null)
            AfCard(
              key: ValueKey('instance_pkg_detail_${selected.packageId}_v${selected.generation}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Совместимость · ${selected.title} (${selected.version})', softWrap: true),
                  Text('Несовместимостей: ${selected.mismatches.length}', softWrap: true),
                  Text(
                    'Доступный периметр: ${selected.allowedCompanies.map((c) => c.orgTitle).join(', ')}',
                    softWrap: true,
                  ),
                  for (final m in selected.mismatches)
                    Text(
                      'Несовместимость: ${m.orgTitle} — требуется ${m.dependencyId} ${m.requiredVersion}, доступна ${m.availableVersion}',
                      softWrap: true,
                    ),
                  const Text(
                    'Режим: только проверка (без установки и без включения в компаниях).',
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
