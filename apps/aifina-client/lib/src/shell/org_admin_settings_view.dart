/// Read-only company profile & pre-save comparison view for `org_admin`.
///
/// Mirrors `L68a` / `L68b` (`Z234`, `aifina.org_admin.org_settings` + `edit_profile`).
/// - Requires confirmed [OrgAdminSettingsDataSource]; otherwise stays fail-closed.
/// - Viewing requires `org.profile.read`; preparing comparison requires separate
///   `org.profile.update`. Zero saves/writes are issued from this preview view.
/// - Host-side state lives outside destroyed widgets so width switches
///   (1365 / 1366 / 1367 px) preserve the prepared diff, while org/role switches,
///   revocation (`p8`), and app collapse wipe all closed text immediately.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kOrgSettingsScreenId = 'aifina.org_admin.org_settings';
const String kOrgSettingsEditActionId = 'edit_profile';
const String kOrgSettingsUnconfiguredMsg =
    'Источник реквизитов компании не подключён. Действие «Изменить реквизиты» закрыто до подтверждения источника.';
const String kOrgSettingsForbiddenMsg =
    'Недостаточно прав для просмотра реквизитов компании (требуется org.profile.read).';
const String kOrgSettingsNoSaveNote =
    'Предпросмотр изменений без сохранения: до подтверждённой записи показаны исходные и предложенные значения (0 сохранений).';
const String kOrgSettingsEmptyReadonlyMsg =
    'Реквизиты компании не заполнены. Шаг «Заполнить реквизиты» закрыт без права org.profile.update.';

enum OrgSettingsStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class OrgSettingsRow {
  const OrgSettingsRow({
    required this.rowId,
    required this.category,
    required this.label,
    required this.value,
    required this.orgId,
  });

  final String rowId;
  final String category; // 'direction' | 'setting'
  final String label;
  final String value;
  final String orgId;
}

final class OrgProfileSnapshot {
  const OrgProfileSnapshot({
    required this.profileId,
    required this.orgId,
    required this.name,
    required this.version,
    this.inn = '',
    this.kpp = '',
    this.sourceConfirmed = true,
  });

  final String profileId;
  final String orgId;
  final String name;
  final int version;
  final String inn;
  final String kpp;
  final bool sourceConfirmed;
}

final class OrgSettingsResponse {
  const OrgSettingsResponse({
    required this.orgId,
    required this.canReadProfile,
    required this.canUpdateProfile,
    required this.complete,
    required this.rows,
    this.profile,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final bool canReadProfile;
  final bool canUpdateProfile;
  final bool complete;
  final String? nextCursor;
  final OrgProfileSnapshot? profile;
  final List<OrgSettingsRow> rows;
}

final class OrgProfileCompareDraft {
  const OrgProfileCompareDraft({
    required this.profileId,
    required this.orgId,
    required this.baseName,
    required this.baseVersion,
    required this.proposedName,
    this.latestServerName,
    this.latestServerVersion,
  });

  final String profileId;
  final String orgId;
  final String baseName;
  final int baseVersion;
  final String proposedName;
  final String? latestServerName;
  final int? latestServerVersion;

  bool get isStale =>
      latestServerVersion != null && latestServerVersion! != baseVersion;

  OrgProfileCompareDraft copyWith({
    String? proposedName,
    String? latestServerName,
    int? latestServerVersion,
  }) => OrgProfileCompareDraft(
    profileId: profileId,
    orgId: orgId,
    baseName: baseName,
    baseVersion: baseVersion,
    proposedName: proposedName ?? this.proposedName,
    latestServerName: latestServerName ?? this.latestServerName,
    latestServerVersion: latestServerVersion ?? this.latestServerVersion,
  );
}

/// Strictly read-only data source contract for `org_admin` `org_settings`.
/// Exposes zero write/save methods so the preview path cannot mutate org data.
abstract interface class OrgAdminSettingsDataSource {
  Future<OrgSettingsResponse> loadSettings({
    required String orgId,
    String? cursor,
    int limit = 20,
  });
}

final class OrgAdminSettingsController {
  final TextEditingController proposedNameController = TextEditingController();

  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  OrgSettingsStatus _status = OrgSettingsStatus.idle;
  bool _canReadProfile = false;
  bool _canUpdateProfile = false;
  bool _complete = false;
  String? _nextCursor;
  OrgProfileSnapshot? _profile;
  List<OrgSettingsRow> _rows = <OrgSettingsRow>[];
  OrgProfileCompareDraft? _compareDraft;
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  OrgSettingsStatus get status => _status;
  bool get canReadProfile => _canReadProfile;
  bool get canUpdateProfile => _canUpdateProfile;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  OrgProfileSnapshot? get profile => _profile;
  List<OrgSettingsRow> get rows => List<OrgSettingsRow>.unmodifiable(_rows);
  OrgProfileCompareDraft? get compareDraft => _compareDraft;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  bool get canPrepareEdit =>
      _status != OrgSettingsStatus.unconfigured &&
      _status != OrgSettingsStatus.forbidden &&
      _canReadProfile &&
      _canUpdateProfile &&
      (_profile?.sourceConfirmed ?? false);

  void dispose() {
    proposedNameController.dispose();
  }

  void _wipe() {
    _status = OrgSettingsStatus.idle;
    _canReadProfile = false;
    _canUpdateProfile = false;
    _complete = false;
    _nextCursor = null;
    _profile = null;
    _rows = <OrgSettingsRow>[];
    _compareDraft = null;
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
    proposedNameController.clear();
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

  void clearOnRevocation({String message = kOrgSettingsForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = OrgSettingsStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = OrgSettingsStatus.unconfigured;
    _errorMessage = kOrgSettingsUnconfiguredMsg;
  }

  void startCompare({String initialProposed = ''}) {
    final p = _profile;
    if (p == null) {
      if (_status == OrgSettingsStatus.empty && _canReadProfile && _canUpdateProfile) {
        proposedNameController.text = initialProposed;
        _compareDraft = OrgProfileCompareDraft(
          profileId: 'new_profile',
          orgId: _activeOrgId,
          baseName: '',
          baseVersion: 0,
          proposedName: initialProposed,
        );
        _notice = '';
        return;
      }
      _notice = 'Подготовка изменений закрыта: требуется право org.profile.update и подтверждённый источник.';
      return;
    }
    if (!canPrepareEdit) {
      _notice = 'Подготовка изменений закрыта: требуется право org.profile.update и подтверждённый источник.';
      return;
    }
    final nextText = initialProposed.isNotEmpty ? initialProposed : p.name;
    proposedNameController.text = nextText;
    _compareDraft = OrgProfileCompareDraft(
      profileId: p.profileId,
      orgId: p.orgId,
      baseName: p.name,
      baseVersion: p.version,
      proposedName: nextText,
    );
    _notice = '';
  }

  void updateProposedName(String value) {
    final draft = _compareDraft;
    if (draft == null) return;
    _compareDraft = draft.copyWith(proposedName: value);
  }

  void cancelCompare() {
    _compareDraft = null;
    proposedNameController.clear();
    _notice = '';
  }

  Future<void> load(
    OrgAdminSettingsDataSource? source, {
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
    _status = loadMore ? OrgSettingsStatus.loadingMore : OrgSettingsStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadSettings(orgId: orgId, cursor: cursor);
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        _notice = 'Ответ относится к другой компании и отклонён.';
        _status = (_profile == null && _rows.isEmpty)
            ? OrgSettingsStatus.error
            : OrgSettingsStatus.ok;
        _errorMessage = 'Контекст компании не совпадает.';
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте реквизиты компании.');
        onChanged();
        return;
      }
      _canReadProfile = resp.canReadProfile;
      _canUpdateProfile = resp.canUpdateProfile;
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      if (!_canReadProfile) {
        _wipe();
        _status = OrgSettingsStatus.forbidden;
        _errorMessage = kOrgSettingsForbiddenMsg;
        onChanged();
        return;
      }

      final nextProfile = (resp.profile != null && resp.profile!.orgId == orgId)
          ? resp.profile
          : (loadMore ? _profile : null);
      _profile = nextProfile;

      final byId = <String, OrgSettingsRow>{
        if (loadMore)
          for (final existing in _rows) existing.rowId: existing,
      };
      for (final row in resp.rows) {
        if (row.orgId != orgId) continue;
        byId[row.rowId] = row;
      }
      _rows = byId.values.toList(growable: false);

      // Z234: keep prepared comparison visible with explicit staleness marker
      // when another employee updated the server version while preview is open.
      final draft = _compareDraft;
      if (draft != null && nextProfile != null) {
        if (nextProfile.version != draft.baseVersion) {
          _compareDraft = draft.copyWith(
            latestServerName: nextProfile.name,
            latestServerVersion: nextProfile.version,
          );
          _notice =
              'Данные компании обновились (v${nextProfile.version}). Подготовленное сравнение устарело — отмените и перечитайте.';
        }
      }

      final hasContent = _profile != null || _rows.isNotEmpty;
      _status = !hasContent && _complete ? OrgSettingsStatus.empty : OrgSettingsStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(message: kOrgSettingsForbiddenMsg);
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = OrgSettingsStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить реквизиты компании.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class OrgAdminSettingsView extends StatelessWidget {
  const OrgAdminSettingsView({
    super.key,
    required this.controller,
    required this.actionFocusNode,
    required this.loadMoreFocusNode,
    required this.onReload,
    required this.onLoadMore,
    required this.onStartEdit,
    required this.onCancelCompareAndReload,
    required this.onProposedNameChanged,
    required this.onOpenHelp,
  });

  final OrgAdminSettingsController controller;
  final FocusNode actionFocusNode;
  final FocusNode loadMoreFocusNode;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onStartEdit;
  final VoidCallback onCancelCompareAndReload;
  final ValueChanged<String> onProposedNameChanged;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final profile = controller.profile;
    final draft = controller.compareDraft;
    return AfCard(
      key: const ValueKey('org_admin_settings_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text('Компания', key: ValueKey('org_admin_settings_heading'), softWrap: true),
          const Text(
            kOrgSettingsNoSaveNote,
            key: ValueKey('org_admin_settings_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: чтение org.profile.read — ${controller.canReadProfile ? 'да' : 'нет'}; подготовка org.profile.update — ${controller.canUpdateProfile ? 'да' : 'нет'}',
            key: const ValueKey('org_admin_settings_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('org_admin_settings_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать реквизиты'),
              ),
              AfButton(
                key: const ValueKey('org_admin_edit_profile_btn'),
                focusNode: actionFocusNode,
                onPressed: controller.canPrepareEdit ? onStartEdit : null,
                child: const Text('Изменить реквизиты'),
              ),
              AfButton(
                key: const ValueKey('org_admin_settings_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == OrgSettingsStatus.unconfigured)
            AfCard(
              key: const ValueKey('org_admin_settings_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == OrgSettingsStatus.loading || status == OrgSettingsStatus.loadingMore)
            const Text(
              'Загрузка реквизитов компании…',
              key: ValueKey('org_admin_settings_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('org_admin_settings_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == OrgSettingsStatus.forbidden || status == OrgSettingsStatus.error)
            AfCard(
              key: const ValueKey('org_admin_settings_error'),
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
          if (status == OrgSettingsStatus.empty)
            AfCard(
              key: const ValueKey('org_admin_settings_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canUpdateProfile
                        ? 'Реквизиты, направления и настройки пока не заполнены.'
                        : kOrgSettingsEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('org_admin_fill_profile_btn'),
                    onPressed: controller.canUpdateProfile ? onStartEdit : null,
                    child: const Text('Заполнить реквизиты'),
                  ),
                ],
              ),
            ),
          if (profile != null)
            AfCard(
              key: const ValueKey('org_admin_profile_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Наименование · ${profile.name} (v${profile.version})',
                    key: const ValueKey('org_admin_profile_name'),
                    softWrap: true,
                  ),
                  if (profile.inn.isNotEmpty) Text('ИНН · ${profile.inn}', softWrap: true),
                  if (profile.kpp.isNotEmpty) Text('КПП · ${profile.kpp}', softWrap: true),
                ],
              ),
            ),
          if (draft != null)
            AfCard(
              key: const ValueKey('org_settings_compare_card'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  const Text('Сравнение до сохранения (без записи)', softWrap: true),
                  if (draft.isStale)
                    Text(
                      'Устарело: текущая версия v${draft.latestServerVersion} (${draft.latestServerName ?? ''}), подготовлено на v${draft.baseVersion}',
                      key: const ValueKey('org_settings_stale_badge'),
                      softWrap: true,
                    ),
                  Text(
                    'Исходное имя (v${draft.baseVersion}) · ${draft.baseName}',
                    key: const ValueKey('org_settings_compare_old'),
                    softWrap: true,
                  ),
                  AfTextField(
                    key: const ValueKey('org_settings_proposed_name_input'),
                    controller: controller.proposedNameController,
                    label: 'Предложенное имя',
                    onChanged: onProposedNameChanged,
                  ),
                  Text(
                    'Предложено · ${draft.proposedName}',
                    key: const ValueKey('org_settings_compare_new'),
                    softWrap: true,
                  ),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('org_settings_recheck_btn'),
                        onPressed: onReload,
                        child: const Text('Сверить версию'),
                      ),
                      AfButton(
                        key: const ValueKey('org_settings_cancel_compare_btn'),
                        onPressed: onCancelCompareAndReload,
                        child: const Text('Отменить сравнение'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          if (controller.rows.isNotEmpty)
            Column(
              key: const ValueKey('org_admin_settings_rows'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final row in controller.rows)
                  AfCard(
                    key: ValueKey('org_setting_row_${row.rowId}'),
                    child: Text(
                      '${row.category == 'direction' ? 'Направление' : 'Настройка'} · ${row.label}: ${row.value}',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != OrgSettingsStatus.loading &&
              status != OrgSettingsStatus.loadingMore &&
              status != OrgSettingsStatus.forbidden)
            AfButton(
              key: const ValueKey('org_admin_settings_load_more_btn'),
              focusNode: loadMoreFocusNode,
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
        ],
      ),
    );
  }
}
