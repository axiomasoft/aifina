/// Read-only installation node status & backup timestamp metadata view for `instance_admin`.
///
/// Mirrors `L72a` (`Z238`, `aifina.instance_admin.system` + `show_status`).
/// - Backed by live root probes `GET /healthz` and `GET /readyz`
///   (`crates/aifina-api/src/router/endpoints.rs`).
/// - Explicitly reports missing fields (`version`, `lagSecs`, `lastBackupUtc`) when absent
///   from live probes instead of fabricating values.
/// - Never displays backup contents, financial amounts, or any restore trigger.
/// - On connection loss (`unknownOutcome`), marks state unknown while retaining only the
///   dated label of the previously confirmed backup snapshot and safe recovery help path.
/// - Zero `lastDraft` substitution; clears closed state immediately on context switch, `p8`,
///   or app collapse.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kInstanceSystemScreenId = 'aifina.instance_admin.system';
const String kInstanceSystemActionId = 'show_status';
const String kInstanceSystemUnconfiguredMsg =
    'Источник состояния узла не подключён. Действие «Проверить состояние» закрыто до подтверждения источника.';
const String kInstanceSystemForbiddenMsg =
    'Недостаточно прав для чтения состояния узла У (отдельное право без доступа к содержимому копии).';
const String kInstanceSystemUnknownMsg =
    'Связь с узлом потеряна: текущее состояние неизвестно. Содержимое копии, суммы и запуск восстановления недоступны.';
const String kInstanceSystemMismatchMsg =
    'Ответ относится к другой установке или содержит финансовые данные и отклонён.';
const String kInstanceSystemNoMutateNote =
    'Просмотр показывает только метаданные состояния узла и дату последней копии. Содержимое копии, суммы и запуск восстановления здесь недоступны.';
const String kInstanceSystemEmptyReadonlyMsg =
    'Данных о службах узла пока нет. Шаг «Уточнить подключение узла» закрыт без права чтения состояния.';
const String kInstanceSystemFieldGapNote =
    'Текущие /healthz и /readyz не передают версию сборки, задержку репликации и дату резервной копии; отсутствующие поля помечены как «не передано узлом».';

enum InstanceSystemStatus {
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

final class NodeServiceStatusItem {
  const NodeServiceStatusItem({
    required this.serviceId,
    required this.label,
    required this.state,
    this.detail = '',
  });

  final String serviceId;
  final String label;
  final String state;
  final String detail;
}

final class InstanceSystemSnapshot {
  const InstanceSystemSnapshot({
    required this.instanceId,
    required this.permissionsVersion,
    required this.canReadNodeStatus,
    required this.services,
    required this.complete,
    this.nodeVersion = '',
    this.lagSecs,
    this.lastBackupUtc = '',
    this.checkedAtUtc = '',
    this.financialData = false,
    this.backupContentIncluded = false,
    this.nextCursor,
  });

  final String instanceId;
  final String permissionsVersion;
  final bool canReadNodeStatus;
  final String nodeVersion;
  final int? lagSecs;
  final String lastBackupUtc;
  final String checkedAtUtc;
  final bool financialData;
  final bool backupContentIncluded;
  final bool complete;
  final String? nextCursor;
  final List<NodeServiceStatusItem> services;
}

abstract interface class InstanceAdminSystemDataSource {
  Future<InstanceSystemSnapshot> fetchStatus({
    required String instanceId,
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP implementation backed by `GET /healthz` and `GET /readyz`.
final class HttpInstanceAdminSystemDataSource implements InstanceAdminSystemDataSource {
  const HttpInstanceAdminSystemDataSource(this._api, {this.clock});

  final HttpPersonaTransport _api;
  final DateTime Function()? clock;

  @override
  Future<InstanceSystemSnapshot> fetchStatus({
    required String instanceId,
    String? cursor,
    int limit = 20,
  }) async {
    final health = await _api.probeRoot('/healthz');
    final ready = await _api.probeRoot('/readyz');
    if (health['financialData'] == true ||
        ready['financialData'] == true ||
        health.containsKey('backupContent') ||
        ready.containsKey('backupContent')) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:scope_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kInstanceSystemMismatchMsg,
        retryable: false,
      );
    }
    final serviceName = (health['service'] as String?) ?? 'aifina-server';
    final healthStatus = (health['status'] as String?) ?? 'unknown';
    final isReady = ready['ready'] == true;
    final wasmReady = ready['wasmReady'] == true;
    final nowIso = (clock?.call() ?? DateTime.now()).toUtc().toIso8601String();
    final services = <NodeServiceStatusItem>[
      NodeServiceStatusItem(
        serviceId: serviceName,
        label: 'Служба API ($serviceName)',
        state: healthStatus == 'ok' ? 'ok' : healthStatus,
      ),
      NodeServiceStatusItem(
        serviceId: 'readiness',
        label: 'Готовность узла (/readyz)',
        state: isReady ? 'ready' : 'not_ready',
      ),
      NodeServiceStatusItem(
        serviceId: 'wasm',
        label: 'WASM runtime',
        state: wasmReady ? 'ready' : 'not_ready',
      ),
    ];
    final rawLag = ready['lagSecs'];
    return InstanceSystemSnapshot(
      instanceId: instanceId,
      permissionsVersion: (ready['permissionsVersion'] as String?) ?? '',
      canReadNodeStatus: true,
      nodeVersion: (ready['version'] as String?) ?? '',
      lagSecs: rawLag is int ? rawLag : null,
      lastBackupUtc: (ready['lastBackupUtc'] as String?) ?? '',
      checkedAtUtc: (ready['checkedAtUtc'] as String?) ?? nowIso,
      financialData: false,
      backupContentIncluded: false,
      complete: true,
      services: services,
    );
  }
}

/// Host-owned state preserved across layout resizes (1365/1366/1367 px) and
/// connection losses (keeping only dated backup label); wiped immediately on
/// context switches, `p8`, or app collapse.
final class InstanceAdminSystemController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeInstanceId = '';
  String _activePermissionsVersion = '';
  InstanceSystemStatus _status = InstanceSystemStatus.idle;
  bool _canReadNodeStatus = false;
  String _nodeVersion = '';
  int? _lagSecs;
  String _lastBackupUtc = '';
  String _checkedAtUtc = '';
  bool _detailsExpanded = false;
  bool _complete = false;
  String? _nextCursor;
  List<NodeServiceStatusItem> _services = <NodeServiceStatusItem>[];
  String _errorMessage = '';
  String _notice = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  InstanceSystemStatus get status => _status;
  bool get canReadNodeStatus => _canReadNodeStatus;
  String get nodeVersion => _nodeVersion;
  int? get lagSecs => _lagSecs;
  String get lastBackupUtc => _lastBackupUtc;
  String get checkedAtUtc => _checkedAtUtc;
  bool get detailsExpanded => _detailsExpanded;
  bool get complete => _complete;
  String? get nextCursor => _nextCursor;
  List<NodeServiceStatusItem> get services => List<NodeServiceStatusItem>.unmodifiable(_services);
  String get errorMessage => _errorMessage;
  String get notice => _notice;
  String get supportRef => _supportRef;

  void _wipe({bool keepBackupDateLabel = false}) {
    final savedBackupDate = keepBackupDateLabel ? _lastBackupUtc : '';
    final savedCheckedAt = keepBackupDateLabel ? _checkedAtUtc : '';
    _status = InstanceSystemStatus.idle;
    _canReadNodeStatus = false;
    _nodeVersion = '';
    _lagSecs = null;
    _lastBackupUtc = savedBackupDate;
    _checkedAtUtc = savedCheckedAt;
    _detailsExpanded = false;
    _complete = false;
    _nextCursor = null;
    _services = <NodeServiceStatusItem>[];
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

  void clearOnRevocation({String message = kInstanceSystemForbiddenMsg}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _wipe();
    _status = InstanceSystemStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = InstanceSystemStatus.unconfigured;
    _errorMessage = kInstanceSystemUnconfiguredMsg;
  }

  void markUnknownConnection({String message = kInstanceSystemUnknownMsg}) {
    _requestSeq++;
    final savedCanRead = _canReadNodeStatus;
    _wipe(keepBackupDateLabel: true);
    _canReadNodeStatus = savedCanRead;
    _status = InstanceSystemStatus.unknownOutcome;
    _errorMessage = message;
  }

  void showStatus() {
    if (!_canReadNodeStatus) {
      _detailsExpanded = false;
      _notice = kInstanceSystemForbiddenMsg;
      return;
    }
    if (_status == InstanceSystemStatus.unknownOutcome) {
      _detailsExpanded = false;
      _notice = kInstanceSystemUnknownMsg;
      return;
    }
    _detailsExpanded = true;
    _notice = '';
  }

  void refuseForeignLink(String linkTarget) {
    final normalized = linkTarget.trim().toLowerCase();
    _detailsExpanded = false;
    if (normalized.contains('trial_balance') || normalized.contains('osv')) {
      _notice = 'Финансовые данные недоступны в состоянии системы.';
    } else {
      _notice = kInstanceSystemMismatchMsg;
    }
  }

  Future<void> load(
    InstanceAdminSystemDataSource? source, {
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
    _status = loadMore ? InstanceSystemStatus.loadingMore : InstanceSystemStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final snap = await source.fetchStatus(instanceId: instanceId, cursor: cursor);
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeInstanceId != instanceId) {
        return;
      }
      if (snap.financialData ||
          snap.backupContentIncluded ||
          (instanceId.isNotEmpty &&
              snap.instanceId.isNotEmpty &&
              snap.instanceId != instanceId)) {
        _wipe();
        _status = InstanceSystemStatus.forbidden;
        _errorMessage = kInstanceSystemMismatchMsg;
        onChanged();
        return;
      }
      if (snap.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          snap.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(message: 'Права изменились. Перечитайте состояние узла.');
        onChanged();
        return;
      }
      _canReadNodeStatus = snap.canReadNodeStatus;
      if (!_canReadNodeStatus) {
        clearOnRevocation();
        onChanged();
        return;
      }
      _nodeVersion = snap.nodeVersion;
      _lagSecs = snap.lagSecs;
      _lastBackupUtc = snap.lastBackupUtc;
      _checkedAtUtc = snap.checkedAtUtc;
      _complete = snap.complete;
      _nextCursor = snap.nextCursor;

      final byId = <String, NodeServiceStatusItem>{
        if (loadMore)
          for (final existing in _services) existing.serviceId: existing,
      };
      for (final item in snap.services) {
        byId[item.serviceId] = item;
      }
      _services = byId.values.toList(growable: false);
      _status = _services.isEmpty && _complete
          ? InstanceSystemStatus.empty
          : InstanceSystemStatus.ok;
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
        markUnknownConnection(
          message: e.detail.isNotEmpty ? e.detail : kInstanceSystemUnknownMsg,
        );
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = InstanceSystemStatus.error;
      _errorMessage =
          e is ProblemDetails ? e.detail : 'Не удалось проверить состояние узла.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class InstanceAdminSystemView extends StatelessWidget {
  const InstanceAdminSystemView({
    super.key,
    required this.controller,
    required this.instanceId,
    required this.actionFocusNode,
    required this.onReload,
    required this.onLoadMore,
    required this.onShowStatus,
    required this.onCheckConnection,
    required this.onOpenPluginsSection,
    required this.onOpenHelp,
  });

  final InstanceAdminSystemController controller;
  final String instanceId;
  final FocusNode actionFocusNode;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onShowStatus;
  final VoidCallback onCheckConnection;
  final VoidCallback onOpenPluginsSection;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;
    final isUnknown = status == InstanceSystemStatus.unknownOutcome;
    final hasAnyBackupDate = controller.lastBackupUtc.isNotEmpty;
    final missingProbeFields = status == InstanceSystemStatus.ok &&
        (controller.nodeVersion.isEmpty ||
            controller.lagSecs == null ||
            controller.lastBackupUtc.isEmpty);
    return AfCard(
      key: const ValueKey('instance_admin_system_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Состояние системы',
            key: ValueKey('instance_admin_system_heading'),
            softWrap: true,
          ),
          Text(
            'Узел · ${instanceId.isEmpty ? 'не выбран' : instanceId}. $kInstanceSystemNoMutateNote',
            key: const ValueKey('instance_admin_system_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: чтение состояния узла У — ${controller.canReadNodeStatus ? 'да' : 'нет'} (без доступа к содержимому копии)',
            key: const ValueKey('instance_admin_system_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('instance_admin_show_status_btn'),
                focusNode: actionFocusNode,
                onPressed: controller.canReadNodeStatus && !isUnknown
                    ? onShowStatus
                    : null,
                child: const Text('Проверить состояние'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_system_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить статус'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_go_plugins_btn'),
                onPressed: onOpenPluginsSection,
                child: const Text('Перейти к «Пакетам установки»'),
              ),
              AfButton(
                key: const ValueKey('instance_admin_system_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь по восстановлению'),
              ),
            ],
          ),
          if (status == InstanceSystemStatus.ok || isUnknown)
            AfCard(
              key: const ValueKey('instance_admin_system_summary'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text(
                    'Состояние связи · ${isUnknown ? 'неизвестно' : 'подтверждено'}',
                    key: const ValueKey('instance_admin_system_conn_state'),
                    softWrap: true,
                  ),
                  if (!isUnknown) ...[
                    Text(
                      'Версия узла · ${controller.nodeVersion.isNotEmpty ? controller.nodeVersion : 'не передано узлом'}',
                      key: const ValueKey('instance_admin_system_version'),
                      softWrap: true,
                    ),
                    Text(
                      'Задержка · ${controller.lagSecs != null ? '${controller.lagSecs} с' : 'не передано узлом'}',
                      key: const ValueKey('instance_admin_system_lag'),
                      softWrap: true,
                    ),
                  ],
                  Text(
                    isUnknown
                        ? (hasAnyBackupDate
                            ? 'Прежняя копия (помечена датой) · ${controller.lastBackupUtc} (содержимое недоступно)'
                            : 'Прежняя копия · дата не подтверждена')
                        : 'Последняя копия · ${hasAnyBackupDate ? controller.lastBackupUtc : 'не передано узлом'}',
                    key: const ValueKey('instance_admin_system_backup_date'),
                    softWrap: true,
                  ),
                  if (controller.checkedAtUtc.isNotEmpty)
                    Text(
                      'Время проверки · ${controller.checkedAtUtc}',
                      key: const ValueKey('instance_admin_system_checked_at'),
                      softWrap: true,
                    ),
                ],
              ),
            ),
          if (missingProbeFields)
            const Text(
              kInstanceSystemFieldGapNote,
              key: ValueKey('instance_admin_system_field_gap'),
              softWrap: true,
            ),
          if (status == InstanceSystemStatus.unconfigured)
            AfCard(
              key: const ValueKey('instance_admin_system_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == InstanceSystemStatus.loading ||
              status == InstanceSystemStatus.loadingMore)
            const Text(
              'Проверка состояния узла…',
              key: ValueKey('instance_admin_system_loading'),
              softWrap: true,
            ),
          if (controller.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('instance_admin_system_notice'),
              child: Text(controller.notice, softWrap: true),
            ),
          if (status == InstanceSystemStatus.unknownOutcome)
            AfCard(
              key: const ValueKey('instance_admin_system_unknown'),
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
          if (status == InstanceSystemStatus.forbidden ||
              status == InstanceSystemStatus.error)
            AfCard(
              key: const ValueKey('instance_admin_system_error'),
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
          if (status == InstanceSystemStatus.empty)
            AfCard(
              key: const ValueKey('instance_admin_system_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadNodeStatus
                        ? 'Нет активных записей о службах узла.'
                        : kInstanceSystemEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('instance_admin_check_connection_btn'),
                    onPressed: controller.canReadNodeStatus ? onCheckConnection : null,
                    child: const Text('Уточнить подключение узла'),
                  ),
                ],
              ),
            ),
          if (controller.services.isNotEmpty && !isUnknown)
            Column(
              key: const ValueKey('instance_admin_services_list'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final svc in controller.services)
                  AfCard(
                    key: ValueKey('instance_service_row_${svc.serviceId}'),
                    child: Text(
                      '${svc.label} · ${svc.state}${svc.detail.isNotEmpty ? ' · ${svc.detail}' : ''}',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (controller.detailsExpanded && !isUnknown)
            const AfCard(
              key: ValueKey('instance_admin_system_details'),
              child: Text(
                'Проверка выполнена только по метаданным. Содержимое копии, суммы и запуск восстановления не выполнялись.',
                softWrap: true,
              ),
            ),
          if (controller.nextCursor != null &&
              status != InstanceSystemStatus.loading &&
              status != InstanceSystemStatus.loadingMore &&
              status != InstanceSystemStatus.forbidden &&
              !isUnknown)
            AfButton(
              key: const ValueKey('instance_admin_system_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
        ],
      ),
    );
  }
}
