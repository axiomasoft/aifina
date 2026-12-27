/// Read-only installation licensing & seat occupancy view for `instance_admin`.
///
/// Mirrors `L70a` (`Z236`, `aifina.instance_admin.licensing` + `show_seats`).
/// - Backed by live `GET /api/v1/licensing/seats` (`crates/aifina-api/src/routes/licensing_seats.rs`)
///   and `GET /api/v1/org/entitlements` (`crates/aifina-api/src/routes/entitlements.rs`).
/// - Clearly distinguishes **pinned seats** (закреплённые) from **active leases** (активные аренды).
/// - When the backend omits pinned-seat counts (floating-only profile), displays
///   "не подтверждено" instead of fabricating `0`.
/// - On lost heartbeat/renewal response, enters `unknownOutcome` until re-read from coordinator.
/// - Zero limit changes, zero seat releases/evictions, zero financial fields, zero `lastDraft`.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kInstanceLicensingScreenId = 'aifina.instance_admin.licensing';
const String kInstanceLicensingActionId = 'show_seats';
const String kInstanceLicensingUnconfiguredMsg =
    'Источник состояния лицензии и мест не подключён. Действие «Показать занятые места» закрыто до подтверждения источника.';
const String kInstanceLicensingForbiddenMsg =
    'Недостаточно прав для просмотра лицензии и занятых мест установки (требуются lic.envelope.read и допуск к состоянию мест У).';
const String kInstanceLicensingUnknownOutcomeMsg =
    'Статус аренды неизвестен (потерян ответ о продлении). Перечитайте состояние у координатора и сверьте активные аренды.';
const String kInstanceLicensingMismatchMsg =
    'Ответ относится к другой установке или содержит финансовые данные и отклонён.';
const String kInstanceLicensingNoMutateNote =
    'Просмотр не меняет лимит, не освобождает место и не продлевает аренду.';
const String kInstanceLicensingPinnedUnsupportedMsg =
    'не подтверждено (нет источника закреплений — только плавающие места)';
const String kInstanceLicensingEmptyReadonlyMsg =
    'Активных аренд нет. Шаг «Проверить состояние лицензии» закрыт без права lic.envelope.read.';

enum InstanceLicensingStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  unknownOutcome,
  error,
}

final class SeatLeaseSummary {
  const SeatLeaseSummary({
    required this.leaseId,
    required this.clientKind,
    required this.expiresAtSecs,
  });

  final String leaseId;
  final String clientKind;
  final int expiresAtSecs;
}

final class InstanceLicensingSnapshot {
  const InstanceLicensingSnapshot({
    required this.instanceId,
    required this.permissionsVersion,
    required this.canReadEnvelope,
    required this.canReadSeats,
    required this.activeLeases,
    required this.complete,
    this.edition = '',
    this.planeAState = '',
    this.maxSeats,
    this.pinnedCount,
    this.pinnedSupported = false,
    this.financialData = false,
    this.nextCursor,
    this.checkedAtUtcSecs,
  });

  final String instanceId;
  final String permissionsVersion;
  final String edition;
  final String planeAState;
  final bool canReadEnvelope;
  final bool canReadSeats;
  final int? maxSeats;
  final int? pinnedCount;
  final bool pinnedSupported;
  final bool financialData;
  final bool complete;
  final String? nextCursor;
  final List<SeatLeaseSummary> activeLeases;
  final int? checkedAtUtcSecs;
}

abstract interface class InstanceAdminLicensingDataSource {
  Future<InstanceLicensingSnapshot> fetchLicensingState({
    required String instanceId,
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP implementation matching `licensing_seats.rs` and `entitlements.rs`.
/// Strictly read-only: never calls acquire/heartbeat/release/evict.
final class HttpInstanceAdminLicensingDataSource implements InstanceAdminLicensingDataSource {
  const HttpInstanceAdminLicensingDataSource(this._api);

  final HttpPersonaTransport _api;

  @override
  Future<InstanceLicensingSnapshot> fetchLicensingState({
    required String instanceId,
    String? cursor,
    int limit = 20,
  }) async {
    final entBody = await _api.request('org/entitlements');
    final seatsBody = await _api.request('licensing/seats');
    if (entBody['financialData'] == true || seatsBody['financialData'] == true) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:scope_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kInstanceLicensingMismatchMsg,
        retryable: false,
      );
    }
    final rawItems = seatsBody['items'];
    if (rawItems is! List<Object?>) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_response',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Invalid server response',
        detail: 'Seat lease response is missing items array.',
        retryable: false,
      );
    }
    final leases = <SeatLeaseSummary>[
      for (final raw in rawItems)
        if (raw is Map<Object?, Object?>)
          SeatLeaseSummary(
            leaseId: (raw['leaseId'] as String?) ?? '',
            clientKind: (raw['clientKind'] as String?) ?? '',
            expiresAtSecs: (raw['expiresAtSecs'] as int?) ?? 0,
          ),
    ];
    final rawMax = entBody['maxConcurrentSeats'];
    final rawPinned = entBody['pinnedCount'];
    final pinnedSupported = rawPinned is int;
    final rawCursor = seatsBody['nextCursor'];
    final rawInstance = (entBody['instanceId'] as String?) ?? instanceId;
    return InstanceLicensingSnapshot(
      instanceId: rawInstance,
      permissionsVersion: (entBody['permissionsVersion'] as String?) ?? '',
      edition: (entBody['edition'] as String?) ?? '',
      planeAState: (entBody['planeAState'] as String?) ?? '',
      canReadEnvelope: true,
      canReadSeats: true,
      maxSeats: rawMax is int ? rawMax : null,
      pinnedCount: pinnedSupported ? rawPinned : null,
      pinnedSupported: pinnedSupported,
      financialData: false,
      complete: rawCursor == null,
      nextCursor: rawCursor is String && rawCursor.isNotEmpty ? rawCursor : null,
      activeLeases: leases,
      checkedAtUtcSecs: entBody['serverTimeSecs'] as int?,
    );
  }
}

/// Host-owned state kept outside destroyed panel widgets so resizes
/// (1365 / 1366 / 1367 px) and unknown-outcome interruptions preserve status safely
/// while context switches, revocation (`p8`), and app collapse wipe all closed text.
final class InstanceAdminLicensingController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeInstanceId = '';
  String _activePermissionsVersion = '';
  InstanceLicensingStatus _status = InstanceLicensingStatus.idle;
  bool _canReadEnvelope = false;
  bool _canReadSeats = false;
  String _edition = '';
  String _planeAState = '';
  int? _maxSeats;
  int? _pinnedCount;
  bool _pinnedSupported = false;
  bool _complete = false;
  String? _nextCursor;
  List<SeatLeaseSummary> _activeLeases = <SeatLeaseSummary>[];
  bool _seatsExpanded = false;
  int? _checkedAtUtcSecs;
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  InstanceLicensingStatus get status => _status;
  bool get canReadEnvelope => _canReadEnvelope;
  bool get canReadSeats => _canReadSeats;
  String get edition => _edition;
  String get planeAState => _planeAState;
  int? get maxSeats => _maxSeats;
  int? get pinnedCount => _pinnedCount;
  bool get pinnedSupported => _pinnedSupported;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<SeatLeaseSummary> get activeLeases => List<SeatLeaseSummary>.unmodifiable(_activeLeases);
  bool get seatsExpanded => _seatsExpanded;
  int? get checkedAtUtcSecs => _checkedAtUtcSecs;
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  void _wipe() {
    _status = InstanceLicensingStatus.idle;
    _canReadEnvelope = false;
    _canReadSeats = false;
    _edition = '';
    _planeAState = '';
    _maxSeats = null;
    _pinnedCount = null;
    _pinnedSupported = false;
    _complete = false;
    _nextCursor = null;
    _activeLeases = <SeatLeaseSummary>[];
    _seatsExpanded = false;
    _checkedAtUtcSecs = null;
    _errorMessage = '';
    _notice = '';
    _supportRef = '';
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

  void clearOnRevocation({String message = kInstanceLicensingForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = InstanceLicensingStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = InstanceLicensingStatus.unconfigured;
    _errorMessage = kInstanceLicensingUnconfiguredMsg;
  }

  /// Marks lease state uncertain when a renewal/heartbeat response is lost.
  /// Preserves pinned metadata if already confirmed; active lease count becomes unknown
  /// until re-read from the coordinator.
  void markUnknownOutcome({String message = kInstanceLicensingUnknownOutcomeMsg}) {
    _requestSeq++;
    _activeLeases = <SeatLeaseSummary>[];
    _seatsExpanded = false;
    _status = InstanceLicensingStatus.unknownOutcome;
    _errorMessage = message;
  }

  void refuseForeignLink(String linkTarget) {
    final normalized = linkTarget.trim().toLowerCase();
    _seatsExpanded = false;
    if (normalized.contains('trial_balance') || normalized.contains('osv')) {
      _notice = 'Финансовые ссылки недоступны в разделе лицензий установки.';
    } else {
      _notice = kInstanceLicensingMismatchMsg;
    }
  }

  void showSeats() {
    if (!_canReadEnvelope || !_canReadSeats) {
      _seatsExpanded = false;
      _notice = kInstanceLicensingForbiddenMsg;
      return;
    }
    if (_status == InstanceLicensingStatus.unknownOutcome) {
      _seatsExpanded = false;
      _notice = kInstanceLicensingUnknownOutcomeMsg;
      return;
    }
    _seatsExpanded = true;
    _notice = '';
  }

  Future<void> load(
    InstanceAdminLicensingDataSource? source, {
    required String instanceId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    bool loadMore = false,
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
    _status = loadMore
        ? InstanceLicensingStatus.loadingMore
        : InstanceLicensingStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final snap = await source.fetchLicensingState(
        instanceId: instanceId,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId) {
        return;
      }
      if (snap.financialData ||
          (instanceId.isNotEmpty &&
              snap.instanceId.isNotEmpty &&
              snap.instanceId != instanceId)) {
        _wipe();
        _status = InstanceLicensingStatus.forbidden;
        _errorMessage = kInstanceLicensingMismatchMsg;
        onChanged();
        return;
      }
      if (snap.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          snap.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте состояние лицензии.');
        onChanged();
        return;
      }
      _canReadEnvelope = snap.canReadEnvelope;
      _canReadSeats = snap.canReadSeats;
      if (!_canReadEnvelope) {
        clearOnRevocation();
        onChanged();
        return;
      }
      _edition = snap.edition;
      _planeAState = snap.planeAState;
      _maxSeats = snap.maxSeats;
      _pinnedSupported = snap.pinnedSupported;
      _pinnedCount = snap.pinnedSupported ? snap.pinnedCount : null;
      _complete = snap.complete;
      _nextCursor = snap.nextCursor;
      _checkedAtUtcSecs = snap.checkedAtUtcSecs;

      final byId = <String, SeatLeaseSummary>{
        if (loadMore)
          for (final existing in _activeLeases) existing.leaseId: existing,
      };
      for (final lease in snap.activeLeases) {
        byId[lease.leaseId] = lease;
      }
      _activeLeases = byId.values.toList(growable: false);
      _status = _activeLeases.isEmpty && _complete
          ? InstanceLicensingStatus.empty
          : InstanceLicensingStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      final isLost = e is ProblemDetails &&
          (e.status == 0 || e.status == 408 || e.status >= 500 || e.retryable);
      if (isLost) {
        markUnknownOutcome(
          message: e.detail.isNotEmpty ? e.detail : kInstanceLicensingUnknownOutcomeMsg,
        );
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = InstanceLicensingStatus.error;
      _errorMessage =
          e is ProblemDetails ? e.detail : 'Не удалось перечитать состояние лицензии и мест.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class InstanceAdminLicensingView extends StatelessWidget {
  const InstanceAdminLicensingView({
    super.key,
    required this.controller,
    required this.instanceId,
    required this.actionFocusNode,
    required this.onReload,
    required this.onLoadMore,
    required this.onShowSeats,
    required this.onCheckLicense,
    required this.onOpenHelp,
  });

  final InstanceAdminLicensingController controller;
  final String instanceId;
  final FocusNode actionFocusNode;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onShowSeats;
  final VoidCallback onCheckLicense;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final pinnedLabel = controller.pinnedSupported && controller.pinnedCount != null
        ? '${controller.pinnedCount}'
        : kInstanceLicensingPinnedUnsupportedMsg;
    final occupiedLabel = status == InstanceLicensingStatus.unknownOutcome
        ? 'неизвестно (нужна сверка с координатором)'
        : '${controller.activeLeases.length}';
    return AfCard(
      key: const ValueKey('instance_admin_licensing_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Лицензии и места',
            key: ValueKey('instance_admin_licensing_heading'),
            softWrap: true,
          ),
          Text(
            'Установка · ${instanceId.isEmpty ? 'не выбрана' : instanceId}. $kInstanceLicensingNoMutateNote',
            key: const ValueKey('instance_admin_licensing_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: lic.envelope.read — ${controller.canReadEnvelope ? 'да' : 'нет'}; состояние мест У — ${controller.canReadSeats ? 'да' : 'нет'}',
            key: const ValueKey('instance_admin_licensing_abilities'),
            softWrap: true,
          ),
          if (status != InstanceLicensingStatus.unconfigured &&
              status != InstanceLicensingStatus.forbidden &&
              status != InstanceLicensingStatus.idle)
            AfCard(
              key: const ValueKey('instance_admin_licensing_summary'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  if (controller.edition.isNotEmpty)
                    Text('Редакция · ${controller.edition}', softWrap: true),
                  if (controller.planeAState.isNotEmpty)
                    Text('Состояние конверта · ${controller.planeAState}', softWrap: true),
                  Text(
                    'Лимит мест · ${controller.maxSeats != null ? '${controller.maxSeats}' : 'не передан источником'}',
                    key: const ValueKey('instance_admin_licensing_limit'),
                    softWrap: true,
                  ),
                  Text(
                    'Закреплено (постоянные назначения) · $pinnedLabel',
                    key: const ValueKey('instance_admin_licensing_pinned'),
                    softWrap: true,
                  ),
                  Text(
                    'Занято (активные аренды) · $occupiedLabel',
                    key: const ValueKey('instance_admin_licensing_occupied'),
                    softWrap: true,
                  ),
                ],
              ),
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('instance_admin_show_seats_btn'),
                focusNode: actionFocusNode,
                onPressed: controller.canReadEnvelope &&
                        controller.canReadSeats &&
                        status != InstanceLicensingStatus.unknownOutcome
                    ? onShowSeats
                    : null,
                child: const Text('Показать занятые места'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_licensing_reload_btn'),
                onPressed: onReload,
                child: const Text('Перечитать состояние'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_licensing_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == InstanceLicensingStatus.unconfigured)
            AfCard(
              key: const ValueKey('instance_admin_licensing_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == InstanceLicensingStatus.loading ||
              status == InstanceLicensingStatus.loadingMore)
            const Text(
              'Загрузка состояния мест…',
              key: ValueKey('instance_admin_licensing_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('instance_admin_licensing_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == InstanceLicensingStatus.unknownOutcome)
            AfCard(
              key: const ValueKey('instance_admin_licensing_unknown'),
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
          if (status == InstanceLicensingStatus.forbidden ||
              status == InstanceLicensingStatus.error)
            AfCard(
              key: const ValueKey('instance_admin_licensing_error'),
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
          if (status == InstanceLicensingStatus.empty)
            AfCard(
              key: const ValueKey('instance_admin_licensing_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadEnvelope
                        ? 'Активных аренд нет.'
                        : kInstanceLicensingEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('instance_admin_check_license_btn'),
                    onPressed: controller.canReadEnvelope ? onCheckLicense : null,
                    child: const Text('Проверить состояние лицензии'),
                  ),
                ],
              ),
            ),
          if (controller.seatsExpanded &&
              controller.activeLeases.isNotEmpty &&
              status != InstanceLicensingStatus.unknownOutcome)
            Column(
              key: const ValueKey('instance_admin_seats_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final lease in controller.activeLeases)
                  AfCard(
                    key: ValueKey('instance_seat_row_${lease.leaseId}'),
                    child: Text(
                      'Аренда ${lease.leaseId} · клиент ${lease.clientKind} · до ${lease.expiresAtSecs} UTC',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != InstanceLicensingStatus.loading &&
              status != InstanceLicensingStatus.loadingMore &&
              status != InstanceLicensingStatus.forbidden &&
              status != InstanceLicensingStatus.unknownOutcome)
            AfButton(
              key: const ValueKey('instance_admin_licensing_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
        ],
      ),
    );
  }
}
