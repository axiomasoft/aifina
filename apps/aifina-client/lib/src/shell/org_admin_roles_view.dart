/// Read-only organization staff, roles, and assignment expiry review view for `org_admin`.
///
/// Mirrors `L65a` (`Z231`, `aifina.org_admin.roles` + `review_grant`).
/// - Backed by live `GET /api/v1/roles?scope=org` (`crates/aifina-api/src/routes/admin_access.rs`).
/// - Requires confirmed [OrgAdminRolesDataSource]; otherwise stays fail-closed.
/// - Separates `authz.role.read` (view) from `authz.role.grant` (separate action, not executed here).
/// - Strictly rejects `scopeKind != 'org'`, mismatched `orgId` (`org B`), `financialData == true`,
///   and stale `permissionsVersion` (`p7 != p8`).
/// - Zero role grants, zero invitations, zero OSV reads, and zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kOrgRolesScreenId = 'aifina.org_admin.roles';
const String kOrgRolesReviewActionId = 'review_grant';
const String kOrgRolesUnconfiguredMsg =
    'Источник назначений компании не подключён. Действие «Проверить доступ» закрыто до подтверждения источника.';
const String kOrgRolesForbiddenMsg =
    'Недостаточно прав для просмотра назначений компании (требуется authz.role.read в активной компании).';
const String kOrgRolesScopeMismatchMsg =
    'Ответ относится к другой компании или области установки и отклонён. Показаны только назначения активной компании.';
const String kOrgRolesNoMutateNote =
    'Просмотр выполняется только на чтение: видны назначения и срок доступа компании. Выдача прав (authz.role.grant), приглашения и чтение ОСВ выполняются отдельно и здесь не запускаются.';
const String kOrgRolesEmptyAllowedMsg =
    'В компании пока нет назначений. Следующий шаг «Пригласить сотрудника при наличии права» доступен только при наличии отдельного права выдачи.';
const String kOrgRolesEmptyReadonlyMsg =
    'В компании пока нет назначений. Шаг «Пригласить сотрудника при наличии права» закрыт без права authz.role.grant.';
const String kOrgRolesRevocationGapNote =
    'История отозванных назначений не возвращается текущим /api/v1/roles (удаляется из реестра); отображаются только подтверждённые записи ответа.';
const String kOrgRolesInviteNotWiredMsg =
    'Приглашение сотрудников выполняется отдельной подтверждённой операцией и не запускается из проверки доступа.';
const String kOrgRolesOsvRefusedMsg =
    'Переход к ОСВ закрыт для администратора организации. Финансовые данные недоступны.';

enum OrgRolesStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class OrgRoleDefinition {
  const OrgRoleDefinition({
    required this.id,
    required this.key,
    required this.kind,
    required this.title,
    required this.persona,
    required this.abilityCount,
  });

  final String id;
  final String key;
  final String kind;
  final String title;
  final String persona;
  final int abilityCount;
}

final class OrgRoleAssignmentItem {
  const OrgRoleAssignmentItem({
    required this.id,
    required this.userId,
    required this.roleId,
    required this.orgId,
    required this.validFromSecs,
    required this.active,
    required this.scopeKind,
    this.validToSecs,
    this.revoked = false,
    this.revokedAtSecs,
    this.seatLabel = '',
    this.sourceConfirmed = true,
  });

  final String id;
  final String userId;
  final String roleId;
  final String orgId;
  final int validFromSecs;
  final int? validToSecs;
  final bool active;
  final String scopeKind;
  final bool revoked;
  final int? revokedAtSecs;
  final String seatLabel;
  final bool sourceConfirmed;

  bool get isOrgScoped => scopeKind == 'org';

  bool isExpiredAt(int? nowSecs) =>
      !active ||
      revoked ||
      (nowSecs != null && validToSecs != null && validToSecs! <= nowSecs);

  String statusLabelAt(int? nowSecs) {
    if (revoked) {
      return revokedAtSecs != null ? 'отозвано ($revokedAtSecs UTC)' : 'отозвано';
    }
    if (isExpiredAt(nowSecs)) return 'истекло';
    return 'действует';
  }
}

final class OrgRoleRevocationEntry {
  const OrgRoleRevocationEntry({
    required this.assignmentId,
    required this.userId,
    required this.roleId,
    required this.orgId,
    required this.revokedAtSecs,
    this.validToSecs,
    this.reason = '',
  });

  final String assignmentId;
  final String userId;
  final String roleId;
  final String orgId;
  final int revokedAtSecs;
  final int? validToSecs;
  final String reason;
}

final class OrgRolesResponse {
  const OrgRolesResponse({
    required this.scopeKind,
    required this.orgId,
    required this.permissionsVersion,
    required this.canReadRoles,
    required this.canGrantRole,
    required this.canCloneEdit,
    required this.financialData,
    required this.complete,
    required this.roles,
    required this.assignments,
    this.revocationHistory = const <OrgRoleRevocationEntry>[],
    this.nextCursor,
  });

  final String scopeKind;
  final String orgId;
  final String permissionsVersion;
  final bool canReadRoles;
  final bool canGrantRole;
  final bool canCloneEdit;
  final bool financialData;
  final bool complete;
  final String? nextCursor;
  final List<OrgRoleDefinition> roles;
  final List<OrgRoleAssignmentItem> assignments;
  final List<OrgRoleRevocationEntry> revocationHistory;
}

abstract interface class OrgAdminRolesDataSource {
  Future<OrgRolesResponse> listRoles({
    required String orgId,
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP implementation matching `crates/aifina-api/src/routes/admin_access.rs`.
final class HttpOrgAdminRolesDataSource implements OrgAdminRolesDataSource {
  const HttpOrgAdminRolesDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<OrgRolesResponse> listRoles({
    required String orgId,
    String? cursor,
    int limit = 20,
  }) async {
    final query = <String>[
      'scope=org',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('roles?$query');
    final scopeKind = (body['scopeKind'] as String?) ?? '';
    final respOrg = (body['orgId'] as String?) ?? '';
    if (scopeKind != 'org' ||
        respOrg.isEmpty ||
        (orgId.isNotEmpty && respOrg != orgId) ||
        body['financialData'] == true) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:scope_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kOrgRolesScopeMismatchMsg,
        retryable: false,
      );
    }
    final rawRoles = body['roles'];
    final rawAssignments = body['assignments'];
    if (rawRoles is! List<Object?> || rawAssignments is! List<Object?>) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_response',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Invalid server response',
        detail: 'Roles response is missing roles or assignments array.',
        retryable: false,
      );
    }
    final roles = <OrgRoleDefinition>[
      for (final raw in rawRoles)
        if (raw is Map<Object?, Object?>)
          OrgRoleDefinition(
            id: (raw['id'] as String?) ?? '',
            key: (raw['key'] as String?) ?? '',
            kind: (raw['kind'] as String?) ?? '',
            title: (raw['title'] as String?) ?? '',
            persona: (raw['persona'] as String?) ?? '',
            abilityCount: (raw['abilityCount'] as int?) ?? 0,
          ),
    ];
    final assignments = <OrgRoleAssignmentItem>[
      for (final raw in rawAssignments)
        if (raw is Map<Object?, Object?>)
          OrgRoleAssignmentItem(
            id: (raw['id'] as String?) ?? '',
            userId: (raw['userId'] as String?) ?? '',
            roleId: (raw['roleId'] as String?) ?? '',
            orgId: respOrg,
            validFromSecs: (raw['validFromSecs'] as int?) ?? 0,
            validToSecs: raw['validToSecs'] as int?,
            active: raw['active'] == true,
            scopeKind: (raw['scopeKind'] as String?) ?? '',
            revoked: raw['revoked'] == true,
            revokedAtSecs: raw['revokedAtSecs'] as int?,
            seatLabel: (raw['seatLabel'] as String?) ?? '',
          ),
    ];
    final rawHistory = body['revocationHistory'];
    final history = rawHistory is List<Object?>
        ? <OrgRoleRevocationEntry>[
            for (final raw in rawHistory)
              if (raw is Map<Object?, Object?> &&
                  ((raw['orgId'] as String?) ?? respOrg) == respOrg)
                OrgRoleRevocationEntry(
                  assignmentId: (raw['assignmentId'] as String?) ?? '',
                  userId: (raw['userId'] as String?) ?? '',
                  roleId: (raw['roleId'] as String?) ?? '',
                  orgId: respOrg,
                  revokedAtSecs: (raw['revokedAtSecs'] as int?) ?? 0,
                  validToSecs: raw['validToSecs'] as int?,
                  reason: (raw['reason'] as String?) ?? '',
                ),
          ]
        : const <OrgRoleRevocationEntry>[];
    final nextCursor = body['nextCursor'];
    return OrgRolesResponse(
      scopeKind: scopeKind,
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadRoles: true,
      canGrantRole: body['canGrantRole'] == true,
      canCloneEdit: body['canCloneEdit'] == true,
      financialData: body['financialData'] == true,
      complete: nextCursor == null,
      nextCursor: nextCursor is String && nextCursor.isNotEmpty ? nextCursor : null,
      roles: roles,
      assignments: assignments,
      revocationHistory: history,
    );
  }
}

/// Host-owned state preserved across layout resizes (1365/1366/1367 px) and
/// wiped immediately on org switch, role switch, revocation (`p8`), or app pause.
final class OrgAdminRolesController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  OrgRolesStatus _status = OrgRolesStatus.idle;
  bool _canReadRoles = false;
  bool _canGrantRole = false;
  bool _canCloneEdit = false;
  bool _complete = false;
  String? _nextCursor;
  List<OrgRoleDefinition> _roles = <OrgRoleDefinition>[];
  List<OrgRoleAssignmentItem> _items = <OrgRoleAssignmentItem>[];
  List<OrgRoleRevocationEntry> _revocationHistory = <OrgRoleRevocationEntry>[];
  OrgRoleAssignmentItem? _selected;
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';
  int? _lastNowSecs;

  int get contextEpoch => _contextEpoch;
  OrgRolesStatus get status => _status;
  bool get canReadRoles => _canReadRoles;
  bool get canGrantRole => _canGrantRole;
  bool get canCloneEdit => _canCloneEdit;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<OrgRoleDefinition> get roles => List<OrgRoleDefinition>.unmodifiable(_roles);
  List<OrgRoleAssignmentItem> get items => List<OrgRoleAssignmentItem>.unmodifiable(_items);
  List<OrgRoleRevocationEntry> get revocationHistory =>
      List<OrgRoleRevocationEntry>.unmodifiable(_revocationHistory);
  OrgRoleAssignmentItem? get selected => _selected;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;
  int? get lastNowSecs => _lastNowSecs;

  String roleTitleFor(String roleId) {
    for (final role in _roles) {
      if (role.id == roleId || role.key == roleId) return role.title;
    }
    return roleId;
  }

  void _wipe() {
    _status = OrgRolesStatus.idle;
    _canReadRoles = false;
    _canGrantRole = false;
    _canCloneEdit = false;
    _complete = false;
    _nextCursor = null;
    _roles = <OrgRoleDefinition>[];
    _items = <OrgRoleAssignmentItem>[];
    _revocationHistory = <OrgRoleRevocationEntry>[];
    _selected = null;
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
    _lastNowSecs = null;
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

  void clearOnRevocation({String message = kOrgRolesForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = OrgRolesStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = OrgRolesStatus.unconfigured;
    _errorMessage = kOrgRolesUnconfiguredMsg;
  }

  void refuseForeignLink(String linkTarget) {
    final normalized = linkTarget.trim().toLowerCase();
    _selected = null;
    if (normalized.contains('trial_balance') || normalized.contains('osv')) {
      _notice = kOrgRolesOsvRefusedMsg;
    } else {
      _notice = kOrgRolesScopeMismatchMsg;
    }
  }

  void noteInviteStep() {
    _notice = _canReadRoles && _canGrantRole
        ? kOrgRolesInviteNotWiredMsg
        : kOrgRolesEmptyReadonlyMsg;
  }

  void reviewGrant(
    OrgRoleAssignmentItem item, {
    required String orgId,
    int? nowSecs,
  }) {
    _lastNowSecs = nowSecs ?? _lastNowSecs;
    if (!_canReadRoles || !item.isOrgScoped || item.orgId != orgId || !item.sourceConfirmed) {
      _selected = null;
      _notice = kOrgRolesScopeMismatchMsg;
      return;
    }
    _selected = item;
    if (item.revoked) {
      _notice = 'Доступ по назначению ${item.id} прекращён (отозвано).';
    } else if (item.isExpiredAt(_lastNowSecs)) {
      _notice = 'Срок назначения ${item.id} истёк.';
    } else {
      _notice = '';
    }
  }

  Future<void> load(
    OrgAdminRolesDataSource? source, {
    required String orgId,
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
    if (!loadMore && _activeOrgId != orgId) {
      _contextEpoch++;
      _wipe();
      _activeOrgId = orgId;
    }
    _activePermissionsVersion = permissionsVersion;
    _lastNowSecs = nowSecs;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? OrgRolesStatus.loadingMore : OrgRolesStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.listRoles(orgId: orgId, cursor: cursor);
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (resp.scopeKind != 'org' || resp.orgId != orgId || resp.financialData) {
        _selected = null;
        _items = <OrgRoleAssignmentItem>[];
        _revocationHistory = <OrgRoleRevocationEntry>[];
        _status = OrgRolesStatus.forbidden;
        _errorMessage = kOrgRolesScopeMismatchMsg;
        _notice = kOrgRolesScopeMismatchMsg;
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте назначения компании.');
        onChanged();
        return;
      }
      _canReadRoles = resp.canReadRoles;
      _canGrantRole = resp.canGrantRole;
      _canCloneEdit = resp.canCloneEdit;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!_canReadRoles) {
        clearOnRevocation();
        onChanged();
        return;
      }
      _roles = resp.roles;
      final byId = <String, OrgRoleAssignmentItem>{
        if (loadMore)
          for (final existing in _items) existing.id: existing,
      };
      for (final item in resp.assignments) {
        if (!item.isOrgScoped || item.orgId != orgId) continue;
        byId[item.id] = item;
      }
      _items = byId.values.toList(growable: false);

      final historyById = <String, OrgRoleRevocationEntry>{
        if (loadMore)
          for (final h in _revocationHistory) h.assignmentId: h,
      };
      for (final h in resp.revocationHistory) {
        if (h.orgId != orgId) continue;
        historyById[h.assignmentId] = h;
      }
      _revocationHistory = historyById.values.toList(growable: false);

      if (_selected != null) {
        final refreshed = byId[_selected!.id];
        if (refreshed == null) {
          final rev = historyById[_selected!.id];
          _notice = rev != null
              ? 'Доступ по назначению ${rev.assignmentId} прекращён (отозвано).'
              : 'Выбранное назначение больше не активно в списке компании.';
          _selected = null;
        } else {
          _selected = refreshed;
          if (refreshed.revoked) {
            _notice = 'Доступ по назначению ${refreshed.id} прекращён (отозвано).';
          } else if (refreshed.isExpiredAt(_lastNowSecs)) {
            _notice = 'Срок назначения ${refreshed.id} истёк.';
          }
        }
      }

      _status = _items.isEmpty && _complete ? OrgRolesStatus.empty : OrgRolesStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kOrgRolesForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = OrgRolesStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить назначения компании.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class OrgAdminRolesView extends StatelessWidget {
  const OrgAdminRolesView({
    super.key,
    required this.controller,
    required this.orgId,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onReviewGrant,
    required this.onInviteStep,
    required this.onOpenPluginsSection,
    required this.onOpenHelp,
  });

  final OrgAdminRolesController controller;
  final String orgId;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<OrgRoleAssignmentItem> onReviewGrant;
  final VoidCallback onInviteStep;
  final VoidCallback onOpenPluginsSection;
  final VoidCallback onOpenHelp;

  String _formatValidTo(int? secs) => secs == null ? 'без ограничения срока' : 'до $secs UTC';

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final selected = controller.selected;
    final nowSecs = controller.lastNowSecs;
    return AfCard(
      key: const ValueKey('org_admin_roles_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Сотрудники и доступ',
            key: ValueKey('org_admin_roles_heading'),
            softWrap: true,
          ),
          Text(
            'Компания · ${orgId.isEmpty ? 'не выбрана' : orgId}. $kOrgRolesNoMutateNote',
            key: const ValueKey('org_admin_roles_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: чтение authz.role.read — ${controller.canReadRoles ? 'да' : 'нет'}; выдача authz.role.grant — ${controller.canGrantRole ? 'да' : 'нет'} (отдельное действие)',
            key: const ValueKey('org_admin_roles_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('org_admin_roles_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать назначения'),
              ),
              AfButton(
                key: const ValueKey('org_admin_go_plugins_btn'),
                onPressed: onOpenPluginsSection,
                child: const Text('Перейти в «Расширения»'),
              ),
              AfButton(
                key: const ValueKey('org_admin_roles_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == OrgRolesStatus.unconfigured)
            AfCard(
              key: const ValueKey('org_admin_roles_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == OrgRolesStatus.loading || status == OrgRolesStatus.loadingMore)
            const Text(
              'Загрузка назначений компании…',
              key: ValueKey('org_admin_roles_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('org_admin_roles_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == OrgRolesStatus.forbidden || status == OrgRolesStatus.error)
            AfCard(
              key: const ValueKey('org_admin_roles_error'),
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
          if (status == OrgRolesStatus.empty)
            AfCard(
              key: const ValueKey('org_admin_roles_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadRoles && controller.canGrantRole
                        ? kOrgRolesEmptyAllowedMsg
                        : kOrgRolesEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('org_admin_invite_employee_btn'),
                    onPressed: controller.canReadRoles && controller.canGrantRole
                        ? onInviteStep
                        : null,
                    child: const Text('Пригласить сотрудника при наличии права'),
                  ),
                ],
              ),
            ),
          if (controller.items.isNotEmpty)
            Column(
              key: const ValueKey('org_admin_roles_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('org_role_row_${item.id}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${controller.roleTitleFor(item.roleId)} (${item.roleId}) · ${item.userId}',
                          softWrap: true,
                        ),
                        Text(
                          'Компания ${item.orgId} · ${_formatValidTo(item.validToSecs)} · ${item.statusLabelAt(nowSecs)}${item.seatLabel.isNotEmpty ? ' · место: ${item.seatLabel}' : ''}',
                          key: ValueKey('org_role_status_${item.id}'),
                          softWrap: true,
                        ),
                        AfButton(
                          key: ValueKey('org_role_review_${item.id}'),
                          focusNode: rowFocusFor(item.id),
                          onPressed: controller.canReadRoles && item.sourceConfirmed
                              ? () => onReviewGrant(item)
                              : null,
                          child: const Text('Проверить доступ'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != OrgRolesStatus.loading &&
              status != OrgRolesStatus.loadingMore &&
              status != OrgRolesStatus.forbidden)
            AfButton(
              key: const ValueKey('org_admin_roles_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (selected != null)
            AfCard(
              key: ValueKey('org_role_detail_${selected.id}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Проверка доступа · ${controller.roleTitleFor(selected.roleId)} · ${selected.userId}',
                    softWrap: true,
                  ),
                  Text('Компания · ${selected.orgId}', softWrap: true),
                  Text(
                    'Срок · с ${selected.validFromSecs} UTC ${_formatValidTo(selected.validToSecs)} · ${selected.statusLabelAt(nowSecs)}',
                    softWrap: true,
                  ),
                  if (selected.seatLabel.isNotEmpty)
                    Text('Назначенное место · ${selected.seatLabel}', softWrap: true),
                  const Text(
                    'Разрешённый следующий шаг: просмотр завершён; выдача, приглашения и чтение ОСВ не выполнены.',
                    softWrap: true,
                  ),
                ],
              ),
            ),
          if (controller.revocationHistory.isNotEmpty)
            AfCard(
              key: const ValueKey('org_admin_roles_revocation_history'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  const Text('История прекращения доступа', softWrap: true),
                  for (final entry in controller.revocationHistory)
                    Text(
                      '${entry.assignmentId} · ${entry.userId} · ${controller.roleTitleFor(entry.roleId)} · отозвано ${entry.revokedAtSecs} UTC${entry.reason.isNotEmpty ? ' · ${entry.reason}' : ''}',
                      key: ValueKey('org_role_revoked_${entry.assignmentId}'),
                      softWrap: true,
                    ),
                ],
              ),
            )
          else if (status == OrgRolesStatus.ok || status == OrgRolesStatus.empty)
            const Text(
              kOrgRolesRevocationGapNote,
              key: ValueKey('org_admin_roles_history_gap'),
              softWrap: true,
            ),
        ],
      ),
    );
  }
}
