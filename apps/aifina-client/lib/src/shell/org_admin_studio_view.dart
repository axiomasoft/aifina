/// Read-only isolated sandbox & published solutions view for `org_admin`.
///
/// Mirrors `L67a` / `L67b` (`Z233`, `aifina.org_admin.studio` + `open_sandbox`).
/// - Requires confirmed [OrgAdminStudioDataSource]; otherwise stays fail-closed.
/// - Viewing requires `studio.package.read`; editing and publishing require separate
///   `studio.package.edit_sandbox` and `studio.package.publish_prod`.
/// - Opening a sandbox strictly verifies `isSandbox == true` and
///   `sandboxOrgId != workingOrgId`. Zero working-DB switch, zero publish, zero doc copy,
///   and zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kOrgStudioScreenId = 'aifina.org_admin.studio';
const String kOrgStudioOpenActionId = 'open_sandbox';
const String kOrgStudioUnconfiguredMsg =
    'Источник песочниц компании не подключён. Действие «Открыть песочницу» закрыто до подтверждения источника.';
const String kOrgStudioForbiddenMsg =
    'Недостаточно прав для просмотра песочниц и опубликованных решений (требуется studio.package.read).';
const String kOrgStudioRevokedMsg =
    'Доступ к песочнице отозван. Закрытые данные убраны; переход в рабочую базу, публикация и копирование документов не выполнены.';
const String kOrgStudioProdRefusedMsg =
    'Ссылка указывает на рабочую компанию вместо изолированной песочницы. Открытие запрещено; возврат в список проектов.';
const String kOrgStudioGuardNote =
    'Правка и публикация требуют отдельных прав studio.package.edit_sandbox и studio.package.publish_prod. Открытие песочницы не переводит в рабочую базу, не публикует и не копирует документы.';
const String kOrgStudioEmptyReadonlyMsg =
    'Нет доступных песочниц. Шаг «Выбрать образец» закрыт без права доступа.';

enum OrgStudioSandboxMode { active, readOnly, revoked }

enum OrgStudioStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class OrgStudioSandboxItem {
  const OrgStudioSandboxItem({
    required this.projectId,
    required this.title,
    required this.version,
    required this.sandboxOrgId,
    required this.isSandbox,
    required this.mode,
    required this.orgId,
    this.published = false,
    this.unavailableReason = '',
    this.sourceConfirmed = true,
  });

  final String projectId;
  final String title;
  final String version;
  final String sandboxOrgId;
  final bool isSandbox;
  final OrgStudioSandboxMode mode;
  final bool published;
  final String unavailableReason;
  final String orgId;
  final bool sourceConfirmed;

  String get identityKey => '$projectId@$version';

  bool isIsolatedFor(String workingOrgId) {
    if (!sourceConfirmed ||
        !isSandbox ||
        mode != OrgStudioSandboxMode.active ||
        unavailableReason.trim().isNotEmpty) {
      return false;
    }
    final sb = sandboxOrgId.trim();
    if (sb.isEmpty) return false;
    if (workingOrgId.isNotEmpty && sb == workingOrgId) return false;
    if (orgId.isNotEmpty && sb == orgId) return false;
    return true;
  }

  String get modeLabel => switch (mode) {
    OrgStudioSandboxMode.active => 'Активна',
    OrgStudioSandboxMode.readOnly => 'Только чтение',
    OrgStudioSandboxMode.revoked => 'Доступ отозван',
  };
}

final class OrgStudioListResponse {
  const OrgStudioListResponse({
    required this.orgId,
    required this.canReadStudio,
    required this.canEditSandbox,
    required this.canPublishProd,
    required this.canChooseSample,
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final bool canReadStudio;
  final bool canEditSandbox;
  final bool canPublishProd;
  final bool canChooseSample;
  final bool complete;
  final String? nextCursor;
  final List<OrgStudioSandboxItem> items;
}

final class OrgStudioOpenResult {
  const OrgStudioOpenResult({
    required this.orgId,
    required this.sandbox,
    this.permissionsVersion = '',
    this.sampleFallbackAllowed,
  });

  final String orgId;
  final String permissionsVersion;
  final OrgStudioSandboxItem sandbox;
  final bool? sampleFallbackAllowed;
}

abstract interface class OrgAdminStudioDataSource {
  Future<OrgStudioListResponse> listSandboxes({
    required String orgId,
    String? cursor,
    int limit = 20,
  });

  Future<OrgStudioOpenResult> openSandbox({
    required String orgId,
    required String projectId,
    required String version,
    required String sandboxOrgId,
  });
}

/// Host-side state kept outside destroyed widgets across resizes
/// (1365 / 1366 / 1367 px) and immediately wiped on org switch, revocation (`p8`),
/// or app collapse.
final class OrgAdminStudioController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  OrgStudioStatus _status = OrgStudioStatus.idle;
  bool _canReadStudio = false;
  bool _canEditSandbox = false;
  bool _canPublishProd = false;
  bool _canChooseSample = false;
  bool _complete = false;
  String? _nextCursor;
  List<OrgStudioSandboxItem> _items = <OrgStudioSandboxItem>[];
  OrgStudioSandboxItem? _opened;
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  OrgStudioStatus get status => _status;
  bool get canReadStudio => _canReadStudio;
  bool get canEditSandbox => _canEditSandbox;
  bool get canPublishProd => _canPublishProd;
  bool get canChooseSample => _canChooseSample;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<OrgStudioSandboxItem> get items => List<OrgStudioSandboxItem>.unmodifiable(_items);
  OrgStudioSandboxItem? get opened => _opened;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  void _wipe({bool keepSamplePermission = false}) {
    _status = OrgStudioStatus.idle;
    _canReadStudio = false;
    _canEditSandbox = false;
    _canPublishProd = false;
    if (!keepSamplePermission) _canChooseSample = false;
    _complete = false;
    _nextCursor = null;
    _items = <OrgStudioSandboxItem>[];
    _opened = null;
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

  void clearOnRevocation({String message = kOrgStudioForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = OrgStudioStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = OrgStudioStatus.unconfigured;
    _errorMessage = kOrgStudioUnconfiguredMsg;
  }

  void closeOpenedSandbox() {
    _opened = null;
  }

  Future<void> load(
    OrgAdminStudioDataSource? source, {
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
    _status = loadMore ? OrgStudioStatus.loadingMore : OrgStudioStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listSandboxes(orgId: orgId, cursor: cursor);
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        _notice = 'Ответ относится к другой компании и отклонён.';
        _status = _items.isEmpty ? OrgStudioStatus.error : OrgStudioStatus.ok;
        _errorMessage = 'Контекст компании не совпадает.';
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте список проектов.');
        onChanged();
        return;
      }
      _canReadStudio = resp.canReadStudio;
      _canEditSandbox = resp.canEditSandbox;
      _canPublishProd = resp.canPublishProd;
      _canChooseSample = resp.canChooseSample;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!_canReadStudio) {
        _items = <OrgStudioSandboxItem>[];
        _opened = null;
        _status = OrgStudioStatus.forbidden;
        _errorMessage = kOrgStudioForbiddenMsg;
        onChanged();
        return;
      }
      final byKey = <String, OrgStudioSandboxItem>{
        if (loadMore)
          for (final existing in _items) existing.identityKey: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId) continue;
        byKey[item.identityKey] = item;
      }
      _items = byKey.values.toList(growable: false);
      if (_opened != null) {
        final refreshed = byKey[_opened!.identityKey];
        if (refreshed == null || !refreshed.isIsolatedFor(orgId)) {
          _opened = null;
          _notice = kOrgStudioRevokedMsg;
        } else {
          _opened = refreshed;
        }
      }
      _status = _items.isEmpty && _complete ? OrgStudioStatus.empty : OrgStudioStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kOrgStudioForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = OrgStudioStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить список песочниц.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }

  /// Opens an isolated sandbox strictly refusing working-org links or revoked targets.
  Future<void> openSandbox(
    OrgAdminStudioDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required OrgStudioSandboxItem item,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (!item.isSandbox || item.sandboxOrgId.trim() == orgId || item.sandboxOrgId.trim() == item.orgId) {
      _opened = null;
      _notice = kOrgStudioProdRefusedMsg;
      onChanged();
      return;
    }
    if (!item.isIsolatedFor(orgId)) {
      _opened = null;
      _notice = item.unavailableReason.isNotEmpty
          ? item.unavailableReason
          : kOrgStudioRevokedMsg;
      onChanged();
      return;
    }
    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _notice = '';
    _errorMessage = '';
    onChanged();

    try {
      final res = await source.openSandbox(
        orgId: orgId,
        projectId: item.projectId,
        version: item.version,
        sandboxOrgId: item.sandboxOrgId,
      );
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (res.orgId != orgId || res.sandbox.orgId != orgId) {
        _opened = null;
        _errorMessage = 'Ответ относится к другой компании и отклонён.';
        onChanged();
        return;
      }
      if (res.permissionsVersion.isNotEmpty &&
          permissionsVersion.isNotEmpty &&
          res.permissionsVersion != permissionsVersion) {
        clearOnRevocation(message: kOrgStudioRevokedMsg);
        onChanged();
        return;
      }
      if (res.sampleFallbackAllowed != null) {
        _canChooseSample = res.sampleFallbackAllowed!;
      }
      if (!res.sandbox.isIsolatedFor(orgId)) {
        _opened = null;
        _notice = res.sandbox.mode == OrgStudioSandboxMode.revoked
            ? kOrgStudioRevokedMsg
            : kOrgStudioProdRefusedMsg;
        if (res.sandbox.mode == OrgStudioSandboxMode.revoked) {
          _items = _items
              .where((e) => e.identityKey != res.sandbox.identityKey)
              .toList(growable: false);
        } else {
          _items = _items
              .map((e) => e.identityKey == res.sandbox.identityKey ? res.sandbox : e)
              .toList(growable: false);
        }
        onChanged();
        return;
      }
      _opened = res.sandbox;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        final keepSample = _canChooseSample;
        _wipe(keepSamplePermission: keepSample);
        _notice = kOrgStudioRevokedMsg;
        _errorMessage = kOrgStudioRevokedMsg;
        _supportRef = e.traceId;
        _status = OrgStudioStatus.forbidden;
        onChanged();
        return;
      }
      _opened = null;
      _notice = kOrgStudioRevokedMsg;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось открыть песочницу.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class OrgAdminStudioView extends StatelessWidget {
  const OrgAdminStudioView({
    super.key,
    required this.controller,
    required this.workingOrgId,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onChooseSample,
    required this.onOpenSandbox,
    required this.onCloseSandbox,
    required this.onOpenHelp,
  });

  final OrgAdminStudioController controller;
  final String workingOrgId;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onChooseSample;
  final ValueChanged<OrgStudioSandboxItem> onOpenSandbox;
  final VoidCallback onCloseSandbox;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final opened = controller.opened;
    return AfCard(
      key: const ValueKey('org_admin_studio_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Разработка и песочницы',
            key: ValueKey('org_admin_studio_heading'),
            softWrap: true,
          ),
          const Text(
            kOrgStudioGuardNote,
            key: ValueKey('org_admin_studio_guard_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: чтение studio.package.read — ${controller.canReadStudio ? 'да' : 'нет'}; правка studio.package.edit_sandbox — ${controller.canEditSandbox ? 'да' : 'нет'}; публикация studio.package.publish_prod — ${controller.canPublishProd ? 'да' : 'нет'}',
            key: const ValueKey('org_admin_studio_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('org_admin_studio_reload_btn'),
                onPressed: onReload,
                child: const Text('К списку проектов'),
              ),
              AfButton(
                key: const ValueKey('org_admin_studio_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
              if (controller.canChooseSample &&
                  (status == OrgStudioStatus.empty || status == OrgStudioStatus.forbidden || controller.notice.isNotEmpty))
                AfButton(
                  key: const ValueKey('org_admin_choose_sample_btn'),
                  onPressed: onChooseSample,
                  child: const Text('Выбрать образец'),
                ),
            ],
          ),
          if (status == OrgStudioStatus.unconfigured)
            AfCard(
              key: const ValueKey('org_admin_studio_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == OrgStudioStatus.loading || status == OrgStudioStatus.loadingMore)
            const Text(
              'Загрузка песочниц…',
              key: ValueKey('org_admin_studio_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('org_admin_studio_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == OrgStudioStatus.forbidden || status == OrgStudioStatus.error)
            AfCard(
              key: const ValueKey('org_admin_studio_error'),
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
          if (status == OrgStudioStatus.empty && !controller.canChooseSample)
            const AfCard(
              key: ValueKey('org_admin_studio_empty_readonly'),
              child: Text(kOrgStudioEmptyReadonlyMsg, softWrap: true),
            ),
          if (controller.items.isNotEmpty)
            Column(
              key: const ValueKey('org_admin_studio_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('org_studio_row_${item.projectId}_${item.version}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.title} (${item.version}) · ${item.modeLabel}', softWrap: true),
                        Text(
                          'Изолированная среда · ${item.isSandbox && item.sandboxOrgId != workingOrgId ? item.sandboxOrgId : 'не изолирована'}',
                          softWrap: true,
                        ),
                        if (item.unavailableReason.isNotEmpty)
                          Text('Причина недоступности · ${item.unavailableReason}', softWrap: true),
                        AfButton(
                          key: ValueKey('org_studio_open_${item.projectId}_${item.version}'),
                          focusNode: rowFocusFor(item.identityKey),
                          onPressed: item.isIsolatedFor(workingOrgId) ? () => onOpenSandbox(item) : null,
                          child: const Text('Открыть песочницу'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != OrgStudioStatus.loading &&
              status != OrgStudioStatus.loadingMore &&
              status != OrgStudioStatus.forbidden)
            AfButton(
              key: const ValueKey('org_admin_studio_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (opened != null)
            AfCard(
              key: ValueKey('org_studio_opened_${opened.projectId}_${opened.version}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Песочница · ${opened.title} (${opened.version})', softWrap: true),
                  Text(
                    'Изолированная организация · ${opened.sandboxOrgId}',
                    key: const ValueKey('org_studio_opened_sandbox_id'),
                    softWrap: true,
                  ),
                  const Text(
                    'Режим: изолированная среда (без перехода в рабочую базу, без публикации и без копирования документов).',
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('org_studio_close_btn'),
                    onPressed: onCloseSandbox,
                    child: const Text('Вернуться к списку проектов'),
                  ),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
