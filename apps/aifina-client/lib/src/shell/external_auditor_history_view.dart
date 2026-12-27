/// Read-only version history comparison view for `external_auditor`.
///
/// Mirrors `L64a` (`Z230`, `aifina.external_auditor.audit_trail` + `compare_versions`).
/// - Strict canonical `BigInt` minor-unit diff calculation (`34050 -> 33550` = `-500` minor units;
///   zero `double`/`num`).
/// - Strips restricted personal/payroll fields and their prior values from **both** v1 and v2.
/// - Strict expiry boundary `nowUtcMs >= T` (even while `permissionsVersion` is still `p7`):
///   closes comparison, participant name, and export action immediately.
/// - Zero storno replay, zero edits, zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'external_auditor_docs_view.dart';

const String kAuditorHistoryScreenId = 'aifina.external_auditor.audit_trail';
const String kAuditorHistoryCompareActionId = 'compare_versions';
const String kAuditorHistoryUnconfiguredMsg =
    'Источник истории изменений не подключён. Действие «Сравнить версии» закрыто до подтверждения источника.';
const String kAuditorHistoryForbiddenMsg =
    'Доступ к истории изменений закрыт или срок назначения истёк (нужен отдельный допуск к истории объекта и полям обеих версий).';
const String kAuditorHistoryReadOnlyNote =
    'Режим внешнего аудитора: сравнение только открытых полей двух версий. Сторно и правка исключены.';
const String kAuditorHistoryEmptyReadonlyMsg =
    'Событий исправлений не найдено. Шаг «Уточнить фильтр» закрыт без права чтения истории.';
const String kAuditorHistoryBackendGapNote =
    'Отдельного маршрута сравнения версий для external_auditor в aifina-api нет (GET /api/v1/audit ограничен ролями org_admin/instance_admin).';

const Set<String> _kBlockedPersonalKeys = <String>{
  'personal',
  'passport',
  'snils',
  'phone',
  'email',
  'address',
  'личное',
  'паспорт',
  'снилс',
  'телефон',
  'адрес',
};

final _kCanonicalMinorRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');

bool isBlockedAuditorHistoryField(String rawKey) {
  if (isBlockedAuditorDocField(rawKey)) return true;
  final lower = rawKey.trim().toLowerCase();
  return _kBlockedPersonalKeys.any((k) => lower.contains(k));
}

Map<String, String> sanitizeAuditorHistoryFields(Map<String, String> raw) => <String, String>{
  for (final entry in raw.entries)
    if (!isBlockedAuditorHistoryField(entry.key)) entry.key: entry.value,
};

/// Computes canonical integer minor-unit difference `v2 - v1` without floating-point math.
String? computeMinorDelta(String? v1Minor, String? v2Minor) {
  if (v1Minor == null ||
      v2Minor == null ||
      !_kCanonicalMinorRe.hasMatch(v1Minor) ||
      !_kCanonicalMinorRe.hasMatch(v2Minor)) {
    return null;
  }
  final a = BigInt.tryParse(v1Minor);
  final b = BigInt.tryParse(v2Minor);
  if (a == null || b == null) return null;
  return (b - a).toString();
}

enum AuditorHistoryStatus {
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

final class AuditorHistoryEvent {
  const AuditorHistoryEvent({
    required this.eventId,
    required this.objectId,
    required this.orgId,
    required this.sliceLabel,
    required this.fromVersion,
    required this.toVersion,
    required this.participantLabel,
    required this.fromMinor,
    required this.toMinor,
    required this.currency,
    this.fromFields = const <String, String>{},
    this.toFields = const <String, String>{},
    this.canExport = false,
  });

  final String eventId;
  final String objectId;
  final String orgId;
  final String sliceLabel;
  final String fromVersion;
  final String toVersion;
  final String participantLabel;
  final String fromMinor;
  final String toMinor;
  final String currency;
  final Map<String, String> fromFields;
  final Map<String, String> toFields;
  final bool canExport;
}

final class AuditorHistoryResponse {
  const AuditorHistoryResponse({
    required this.orgId,
    required this.permissionsVersion,
    required this.canReadHistory,
    required this.canReadBothVersions,
    required this.complete,
    required this.events,
    this.expiresAtUtcMs,
    this.nextCursor,
  });

  final String orgId;
  final String permissionsVersion;
  final int? expiresAtUtcMs;
  final bool canReadHistory;
  final bool canReadBothVersions;
  final bool complete;
  final String? nextCursor;
  final List<AuditorHistoryEvent> events;
}

/// Strictly read-only data source for `external_auditor` history comparison.
/// Zero storno or mutation methods exist on this port.
abstract interface class ExternalAuditorHistoryDataSource {
  Future<AuditorHistoryResponse> loadHistory({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP stub backed by `GET /api/v1/audit` (which enforces admin-only 403
/// on current server; never fabricates version-diff records).
final class HttpExternalAuditorHistoryDataSource implements ExternalAuditorHistoryDataSource {
  const HttpExternalAuditorHistoryDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<AuditorHistoryResponse> loadHistory({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 20,
  }) async {
    final body = await _api.request('audit?scope=org');
    final respOrg = (body['orgId'] as String?) ?? orgId;
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:org_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kAuditorHistoryForbiddenMsg,
        retryable: false,
      );
    }
    return AuditorHistoryResponse(
      orgId: respOrg,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadHistory: false,
      canReadBothVersions: false,
      complete: true,
      events: const <AuditorHistoryEvent>[],
    );
  }
}

final class ExternalAuditorHistoryController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  int? _expiresAtUtcMs;
  AuditorHistoryStatus _status = AuditorHistoryStatus.idle;
  bool _canReadHistory = false;
  bool _canReadBothVersions = false;
  bool _complete = false;
  String? _nextCursor;
  List<AuditorHistoryEvent> _events = <AuditorHistoryEvent>[];
  AuditorHistoryEvent? _compared;
  String _errorMessage = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  AuditorHistoryStatus get status => _status;
  bool get canReadHistory => _canReadHistory;
  bool get canReadBothVersions => _canReadBothVersions;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<AuditorHistoryEvent> get events => List<AuditorHistoryEvent>.unmodifiable(_events);
  AuditorHistoryEvent? get compared => _compared;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;

  bool isExpiredAt(int nowUtcMs) {
    final exp = _expiresAtUtcMs;
    return exp != null && nowUtcMs >= exp;
  }

  void _wipe() {
    _status = AuditorHistoryStatus.idle;
    _canReadHistory = false;
    _canReadBothVersions = false;
    _complete = false;
    _nextCursor = null;
    _events = <AuditorHistoryEvent>[];
    _compared = null;
    _errorMessage = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
    int? expiresAtUtcMs,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeOrgId = orgId;
    _activePermissionsVersion = permissionsVersion;
    _expiresAtUtcMs = expiresAtUtcMs;
    _wipe();
  }

  void clearOnExpiryOrRevocation({
    bool expired = false,
    String message = kAuditorHistoryForbiddenMsg,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = expired ? AuditorHistoryStatus.expired : AuditorHistoryStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = AuditorHistoryStatus.unconfigured;
    _errorMessage = kAuditorHistoryUnconfiguredMsg;
  }

  void enforceExpiry(int nowUtcMs) {
    if (isExpiredAt(nowUtcMs) &&
        _status != AuditorHistoryStatus.expired &&
        (_events.isNotEmpty || _compared != null)) {
      clearOnExpiryOrRevocation(expired: true);
    }
  }

  void compareVersions(AuditorHistoryEvent event, {required int nowUtcMs}) {
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
      return;
    }
    if (!_canReadHistory || !_canReadBothVersions || event.orgId != _activeOrgId) {
      _compared = null;
      return;
    }
    _compared = AuditorHistoryEvent(
      eventId: event.eventId,
      objectId: event.objectId,
      orgId: event.orgId,
      sliceLabel: event.sliceLabel,
      fromVersion: event.fromVersion,
      toVersion: event.toVersion,
      participantLabel: event.participantLabel,
      fromMinor: event.fromMinor,
      toMinor: event.toMinor,
      currency: event.currency,
      fromFields: sanitizeAuditorHistoryFields(event.fromFields),
      toFields: sanitizeAuditorHistoryFields(event.toFields),
      canExport: event.canExport,
    );
  }

  Future<void> load(
    ExternalAuditorHistoryDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required int nowUtcMs,
    required int Function() clockNowUtcMs,
    required VoidCallback onChanged,
    String filter = '',
    int? expiresAtUtcMs,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (expiresAtUtcMs != null) _expiresAtUtcMs = expiresAtUtcMs;
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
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
    _status = loadMore ? AuditorHistoryStatus.loadingMore : AuditorHistoryStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadHistory(orgId: orgId, filter: filter, cursor: cursor);
      if (resp.expiresAtUtcMs != null) _expiresAtUtcMs = resp.expiresAtUtcMs;
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) return;
      if (resp.orgId != orgId) {
        clearOnExpiryOrRevocation(message: 'Ответ относится к другой компании и отклонён.');
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      _canReadHistory = resp.canReadHistory;
      _canReadBothVersions = resp.canReadBothVersions;
      if (!_canReadHistory) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      final byId = <String, AuditorHistoryEvent>{
        if (loadMore)
          for (final existing in _events) existing.eventId: existing,
      };
      for (final ev in resp.events) {
        if (ev.orgId != orgId) continue;
        byId[ev.eventId] = AuditorHistoryEvent(
          eventId: ev.eventId,
          objectId: ev.objectId,
          orgId: ev.orgId,
          sliceLabel: ev.sliceLabel,
          fromVersion: ev.fromVersion,
          toVersion: ev.toVersion,
          participantLabel: ev.participantLabel,
          fromMinor: ev.fromMinor,
          toMinor: ev.toMinor,
          currency: ev.currency,
          fromFields: sanitizeAuditorHistoryFields(ev.fromFields),
          toFields: sanitizeAuditorHistoryFields(ev.toFields),
          canExport: ev.canExport,
        );
      }
      _events = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _events.isEmpty && _complete
          ? AuditorHistoryStatus.empty
          : AuditorHistoryStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activeOrgId != orgId) return;
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnExpiryOrRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = AuditorHistoryStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось загрузить историю изменений.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class ExternalAuditorHistoryView extends StatelessWidget {
  const ExternalAuditorHistoryView({
    super.key,
    required this.controller,
    required this.nowUtcMs,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onCompare,
    required this.onRefineFilter,
    required this.onOpenOsvSection,
    required this.onOpenHelp,
  });

  final ExternalAuditorHistoryController controller;
  final int nowUtcMs;
  final FocusNode Function(String key) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<AuditorHistoryEvent> onCompare;
  final VoidCallback onRefineFilter;
  final VoidCallback onOpenOsvSection;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final expired = controller.isExpiredAt(nowUtcMs) ||
        controller.status == AuditorHistoryStatus.expired;
    final status = expired ? AuditorHistoryStatus.expired : controller.status;
    final compared = expired ? null : controller.compared;
    final delta = compared != null
        ? computeMinorDelta(compared.fromMinor, compared.toMinor)
        : null;
    final allFieldKeys = <String>{
      if (compared != null) ...compared.fromFields.keys,
      if (compared != null) ...compared.toFields.keys,
    }.toList(growable: false)..sort();

    return AfCard(
      key: const ValueKey('auditor_history_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'История изменений',
            key: ValueKey('auditor_history_heading'),
            softWrap: true,
          ),
          const Text(
            kAuditorHistoryReadOnlyNote,
            key: ValueKey('auditor_history_scope_note'),
            softWrap: true,
          ),
          if (!expired)
            Text(
              'Допуск: история объекта — ${controller.canReadHistory ? 'да' : 'нет'}; поля обеих версий — ${controller.canReadBothVersions ? 'да' : 'нет'}',
              key: const ValueKey('auditor_history_abilities'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('auditor_history_reload_btn'),
                onPressed: expired ? null : onReload,
                child: const Text('Обновить историю'),
              ),
              AfButton(
                key: const ValueKey('auditor_go_osv_btn'),
                onPressed: onOpenOsvSection,
                child: const Text('Вернуться к «ОСВ»'),
              ),
              AfButton(
                key: const ValueKey('auditor_history_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == AuditorHistoryStatus.unconfigured)
            AfCard(
              key: const ValueKey('auditor_history_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == AuditorHistoryStatus.loading ||
              status == AuditorHistoryStatus.loadingMore)
            const Text(
              'Загрузка истории изменений…',
              key: ValueKey('auditor_history_loading'),
              softWrap: true,
            ),
          if (status == AuditorHistoryStatus.expired ||
              status == AuditorHistoryStatus.forbidden ||
              status == AuditorHistoryStatus.error)
            AfCard(
              key: const ValueKey('auditor_history_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(expired ? kAuditorHistoryForbiddenMsg : controller.errorMessage, softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == AuditorHistoryStatus.empty)
            AfCard(
              key: const ValueKey('auditor_history_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadHistory
                        ? 'Событий исправлений по фильтру нет.'
                        : kAuditorHistoryEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('auditor_history_refine_btn'),
                    onPressed: controller.canReadHistory && !expired ? onRefineFilter : null,
                    child: const Text('Уточнить фильтр'),
                  ),
                ],
              ),
            ),
          if (!expired && controller.events.isNotEmpty)
            Column(
              key: const ValueKey('auditor_history_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final ev in controller.events)
                  AfCard(
                    key: ValueKey('auditor_hist_row_${ev.eventId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${ev.sliceLabel} · ${ev.fromVersion} → ${ev.toVersion}',
                          softWrap: true,
                        ),
                        AfButton(
                          key: ValueKey('auditor_hist_compare_${ev.eventId}'),
                          focusNode: rowFocusFor(ev.eventId),
                          onPressed: controller.canReadBothVersions ? () => onCompare(ev) : null,
                          child: const Text('Сравнить версии'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (!expired &&
              controller.nextCursor != null &&
              status != AuditorHistoryStatus.loading &&
              status != AuditorHistoryStatus.loadingMore &&
              status != AuditorHistoryStatus.forbidden)
            AfButton(
              key: const ValueKey('auditor_history_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (compared != null)
            AfCard(
              key: ValueKey('auditor_hist_diff_${compared.eventId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Сравнение · ${compared.fromVersion} → ${compared.toVersion} (${compared.sliceLabel})',
                    key: const ValueKey('auditor_hist_diff_header'),
                    softWrap: true,
                  ),
                  Text(
                    'Участник · ${compared.participantLabel}',
                    key: const ValueKey('auditor_hist_diff_participant'),
                    softWrap: true,
                  ),
                  Text(
                    'Сумма · ${compared.fromMinor} → ${compared.toMinor} коп. ${compared.currency}${delta != null ? ' (разница $delta коп.)' : ''}',
                    key: const ValueKey('auditor_hist_diff_amount'),
                    softWrap: true,
                  ),
                  for (final key in allFieldKeys)
                    Text(
                      '$key: ${compared.fromFields[key] ?? '—'} → ${compared.toFields[key] ?? '—'}',
                      softWrap: true,
                    ),
                  if (compared.canExport)
                    const AfButton(
                      key: ValueKey('auditor_hist_export_btn'),
                      onPressed: null,
                      child: Text('Выгрузка (отдельное право)'),
                    ),
                  const Text('Сторно не повторяется.', softWrap: true),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
