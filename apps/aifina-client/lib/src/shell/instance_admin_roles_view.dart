/// Read-only installation scope & operator assignment verification view for `instance_admin`.
///
/// Mirrors `L69a` / `L69b` (`Z235`, `aifina.instance_admin.roles` + `check_scope`).
/// - Backed by live `GET /api/v1/roles?scope=instance` (`crates/aifina-api/src/routes/admin_access.rs`).
/// - Requires confirmed [InstanceAdminRolesDataSource]; otherwise stays fail-closed.
/// - Strictly rejects `scopeKind != 'instance'`, non-null `orgId`, org-level `roles` links
///   from org A, and `trial_balance` / OSV links without separate membership.
/// - Zero role grants, zero financial fields, zero silent role substitution on expiry,
///   and zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kInstanceRolesScreenId = 'aifina.instance_admin.roles';
const String kInstanceRolesCheckActionId = 'check_scope';
const String kInstanceRolesUnconfiguredMsg =
    'Источник назначений установки не подключён. Действие «Проверить назначение» закрыто до подтверждения источника.';
const String kInstanceRolesForbiddenMsg =
    'Недостаточно прав для проверки назначений установки (требуются authz.role.read и подтверждённая область установки).';
const String kInstanceRolesExpiredMsg =
    'Срок назначения оператора установки истёк. Вернитесь к выбору установки без подмены роли.';
const String kInstanceRolesOrgLinkRefusedMsg =
    'Ссылка относится к компании (сотрудники А) и не открыта в области установки. Показаны только границы установки.';
const String kInstanceRolesOsvLinkRefusedMsg =
    'Ссылка на ОСВ требует отдельного членства в компании и не открыта. Финансовые данные недоступны.';
const String kInstanceRolesNoMutateNote =
    'Проверка выполняется только на чтение: видны граница установки и срок назначения без сотрудников компаний и финансовых данных.';
const String kInstanceRolesEmptyReadonlyMsg =
    'Назначений установки не найдено. Шаг «Проверить владельца установки» закрыт без права authz.role.read.';

enum InstanceRolesStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  expired,
  error,
}

final class InstanceRoleAssignmentItem {
  const InstanceRoleAssignmentItem({
    required this.id,
    required this.userId,
    required this.roleId,
    required this.validFromSecs,
    required this.active,
    required this.scopeKind,
    this.validToSecs,
  });

  final String id;
  final String userId;
  final String roleId;
  final int validFromSecs;
  final int? validToSecs;
  final bool active;
  final String scopeKind;

  bool get isInstanceScoped => scopeKind == 'instance';
}

final class InstanceRolesResponse {
  const InstanceRolesResponse({
    required this.scopeKind,
    required this.permissionsVersion,
    required this.canReadRoles,
    required this.financialData,
    required this.complete,
    required this.assignments,
    this.orgId,
    this.instanceId = '',
    this.nextCursor,
  });

  final String scopeKind;
  final String? orgId;
  final String instanceId;
  final String permissionsVersion;
  final bool canReadRoles;
  final bool financialData;
  final bool complete;
  final String? nextCursor;
  final List<InstanceRoleAssignmentItem> assignments;
}

abstract interface class InstanceAdminRolesDataSource {
  Future<InstanceRolesResponse> listAssignments({
    required String instanceId,
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP implementation matching `crates/aifina-api/src/routes/admin_access.rs`.
final class HttpInstanceAdminRolesDataSource implements InstanceAdminRolesDataSource {
  const HttpInstanceAdminRolesDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<InstanceRolesResponse> listAssignments({
    required String instanceId,
    String? cursor,
    int limit = 20,
  }) async {
    final query = <String>[
      'scope=instance',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('roles?$query');
    final scopeKind = (body['scopeKind'] as String?) ?? '';
    final rawOrg = body['orgId'];
    final orgId = rawOrg is String && rawOrg.isNotEmpty ? rawOrg : null;
    if (scopeKind != 'instance' || orgId != null) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:scope_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kInstanceRolesOrgLinkRefusedMsg,
        retryable: false,
      );
    }
    final rawAssignments = body['assignments'];
    if (rawAssignments is! List<Object?>) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_response',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Invalid server response',
        detail: 'Roles response is missing assignments array.',
        retryable: false,
      );
    }
    final items = <InstanceRoleAssignmentItem>[
      for (final raw in rawAssignments)
        if (raw is Map<Object?, Object?>)
          InstanceRoleAssignmentItem(
            id: (raw['id'] as String?) ?? '',
            userId: (raw['userId'] as String?) ?? '',
            roleId: (raw['roleId'] as String?) ?? '',
            validFromSecs: (raw['validFromSecs'] as num?)?.toInt() ?? 0,
            validToSecs: (raw['validToSecs'] as num?)?.toInt(),
            active: raw['active'] == true,
            scopeKind: (raw['scopeKind'] as String?) ?? '',
          ),
    ];
    final nextCursor = body['nextCursor'];
    return InstanceRolesResponse(
      scopeKind: scopeKind,
      orgId: orgId,
      instanceId: instanceId,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadRoles: true,
      financialData: body['financialData'] == true,
      complete: nextCursor == null,
      nextCursor: nextCursor is String && nextCursor.isNotEmpty ? nextCursor : null,
      assignments: items,
    );
  }
}

final class InstanceAdminRolesController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeInstanceId = '';
  String _activePermissionsVersion = '';
  InstanceRolesStatus _status = InstanceRolesStatus.idle;
  bool _canReadRoles = false;
  bool _scopeConfirmed = false;
  bool _complete = false;
  String? _nextCursor;
  List<InstanceRoleAssignmentItem> _items = <InstanceRoleAssignmentItem>[];
  InstanceRoleAssignmentItem? _selected;
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';
  bool _needsInstancePicker = false;

  int get contextEpoch => _contextEpoch;
  InstanceRolesStatus get status => _status;
  bool get canReadRoles => _canReadRoles;
  bool get scopeConfirmed => _scopeConfirmed;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<InstanceRoleAssignmentItem> get items => List<InstanceRoleAssignmentItem>.unmodifiable(_items);
  InstanceRoleAssignmentItem? get selected => _selected;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;
  bool get needsInstancePicker => _needsInstancePicker;

  void _wipe() {
    _status = InstanceRolesStatus.idle;
    _canReadRoles = false;
    _scopeConfirmed = false;
    _complete = false;
    _nextCursor = null;
    _items = <InstanceRoleAssignmentItem>[];
    _selected = null;
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
    _needsInstancePicker = false;
  }

  void clearOnContextChange({
    required String instanceId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeInstanceId = instanceId;
    _activePermissionsVersion = permissionsVersion;
    _wipe();
  }

  void clearOnRevocation({
    String message = kInstanceRolesForbiddenMsg,
    bool expired = false,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = expired ? InstanceRolesStatus.expired : InstanceRolesStatus.forbidden;
    _errorMessage = message;
    _needsInstancePicker = expired;
  }

  void markUnconfigured() {
    _wipe();
    _status = InstanceRolesStatus.unconfigured;
    _errorMessage = kInstanceRolesUnconfiguredMsg;
  }

  /// Strictly fences saved deep links from org A (`roles?scope=org`) or financial OSV links.
  void refuseForeignLink(String linkTarget) {
    final normalized = linkTarget.trim().toLowerCase();
    if (normalized.contains('trial_balance') || normalized.contains('osv')) {
      _notice = kInstanceRolesOsvLinkRefusedMsg;
    } else {
      _notice = kInstanceRolesOrgLinkRefusedMsg;
    }
    _selected = null;
  }

  void checkScope(InstanceRoleAssignmentItem item, {int? nowSecs}) {
    if (!_scopeConfirmed || !_canReadRoles || !item.isInstanceScoped) {
      _selected = null;
      _notice = kInstanceRolesOrgLinkRefusedMsg;
      return;
    }
    final isExpired =
        !item.active || (nowSecs != null && item.validToSecs != null && item.validToSecs! <= nowSecs);
    if (isExpired) {
      clearOnRevocation(message: kInstanceRolesExpiredMsg, expired: true);
      return;
    }
    _selected = item;
    _notice = '';
  }

  Future<void> load(
    InstanceAdminRolesDataSource? source, {
    required String instanceId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    bool loadMore = false,
    int? nowSecs,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (!loadMore && _activeInstanceId != instanceId) {
      _contextEpoch++;
      _wipe();
      _activeInstanceId = instanceId;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? InstanceRolesStatus.loadingMore : InstanceRolesStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listAssignments(instanceId: instanceId, cursor: cursor);
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeInstanceId != instanceId) {
        return;
      }
      if (resp.scopeKind != 'instance' ||
          resp.orgId != null ||
          resp.financialData ||
          (resp.instanceId.isNotEmpty && instanceId.isNotEmpty && resp.instanceId != instanceId)) {
        _notice = kInstanceRolesOrgLinkRefusedMsg;
        _selected = null;
        _items = <InstanceRoleAssignmentItem>[];
        _status = InstanceRolesStatus.forbidden;
        _errorMessage = kInstanceRolesOrgLinkRefusedMsg;
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте назначения установки.');
        onChanged();
        return;
      }
      _canReadRoles = resp.canReadRoles;
      _scopeConfirmed = true;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!_canReadRoles) {
        clearOnRevocation();
        onChanged();
        return;
      }

      final byId = <String, InstanceRoleAssignmentItem>{
        if (loadMore)
          for (final existing in _items) existing.id: existing,
      };
      for (final item in resp.assignments) {
        if (!item.isInstanceScoped) continue;
        byId[item.id] = item;
      }
      _items = byId.values.toList(growable: false);

      if (_selected != null) {
        final refreshed = byId[_selected!.id];
        if (refreshed == null ||
            !refreshed.active ||
            (nowSecs != null && refreshed.validToSecs != null && refreshed.validToSecs! <= nowSecs)) {
          clearOnRevocation(message: kInstanceRolesExpiredMsg, expired: true);
          onChanged();
          return;
        }
        _selected = refreshed;
      }

      _status = _items.isEmpty && _complete ? InstanceRolesStatus.empty : InstanceRolesStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeInstanceId != instanceId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kInstanceRolesForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = InstanceRolesStatus.error;
      _errorMessage =
          e is ProblemDetails ? e.detail : 'Не удалось загрузить назначения установки.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class InstanceAdminRolesView extends StatelessWidget {
  const InstanceAdminRolesView({
    super.key,
    required this.controller,
    required this.instanceId,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onCheckScope,
    required this.onCheckOwner,
    required this.onSelectInstance,
    required this.onOpenHelp,
  });

  final InstanceAdminRolesController controller;
  final String instanceId;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<InstanceRoleAssignmentItem> onCheckScope;
  final VoidCallback onCheckOwner;
  final VoidCallback onSelectInstance;
  final VoidCallback onOpenHelp;

  String _formatValidTo(int? secs) => secs == null ? 'без ограничения срока' : 'до $secs UTC';

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final selected = controller.selected;
    return AfCard(
      key: const ValueKey('instance_admin_roles_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Назначения установки',
            key: ValueKey('instance_admin_roles_heading'),
            softWrap: true,
          ),
          Text(
            'Граница · установка ${instanceId.isEmpty ? 'не выбрана' : instanceId}. $kInstanceRolesNoMutateNote',
            key: const ValueKey('instance_admin_roles_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: authz.role.read — ${controller.canReadRoles ? 'да' : 'нет'}; область установки подтверждена — ${controller.scopeConfirmed ? 'да' : 'нет'}',
            key: const ValueKey('instance_admin_roles_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('instance_admin_roles_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать назначения'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_roles_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
              if (controller.needsInstancePicker)
                AfButton(
                  key: const ValueKey('instance_admin_select_instance_btn'),
                  onPressed: onSelectInstance,
                  child: const Text('К выбору установки'),
                ),
            ],
          ),
          if (status == InstanceRolesStatus.unconfigured)
            AfCard(
              key: const ValueKey('instance_admin_roles_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == InstanceRolesStatus.loading || status == InstanceRolesStatus.loadingMore)
            const Text(
              'Загрузка назначений установки…',
              key: ValueKey('instance_admin_roles_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('instance_admin_roles_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == InstanceRolesStatus.forbidden ||
              status == InstanceRolesStatus.expired ||
              status == InstanceRolesStatus.error)
            AfCard(
              key: const ValueKey('instance_admin_roles_error'),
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
          if (status == InstanceRolesStatus.empty)
            AfCard(
              key: const ValueKey('instance_admin_roles_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadRoles && controller.scopeConfirmed
                        ? 'В установке пока нет назначений.'
                        : kInstanceRolesEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('instance_admin_check_owner_btn'),
                    onPressed: controller.canReadRoles && controller.scopeConfirmed
                        ? onCheckOwner
                        : null,
                    child: const Text('Проверить владельца установки'),
                  ),
                ],
              ),
            ),
          if (controller.items.isNotEmpty)
            Column(
              key: const ValueKey('instance_admin_roles_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('instance_role_row_${item.id}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.roleId} · ${item.userId}', softWrap: true),
                        Text(
                          'Граница · установка · ${_formatValidTo(item.validToSecs)} · ${item.active ? 'действует' : 'истекло'}',
                          softWrap: true,
                        ),
                        AfButton(
                          key: ValueKey('instance_role_check_${item.id}'),
                          focusNode: rowFocusFor(item.id),
                          onPressed: controller.scopeConfirmed ? () => onCheckScope(item) : null,
                          child: const Text('Проверить назначение'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != InstanceRolesStatus.loading &&
              status != InstanceRolesStatus.loadingMore &&
              status != InstanceRolesStatus.forbidden &&
              status != InstanceRolesStatus.expired)
            AfButton(
              key: const ValueKey('instance_admin_roles_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (selected != null)
            AfCard(
              key: ValueKey('instance_role_detail_${selected.id}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Назначение оператора · ${selected.roleId}', softWrap: true),
                  Text('Граница · установка ${instanceId.isEmpty ? '' : instanceId}'.trim(), softWrap: true),
                  Text('Срок · с ${selected.validFromSecs} UTC ${_formatValidTo(selected.validToSecs)}', softWrap: true),
                  const Text('Финансовые данные и сотрудники компаний не открыты.', softWrap: true),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
