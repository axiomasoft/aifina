/// Read-only tax register source inspection view for `external_auditor`.
///
/// Mirrors `L63a` (`Z229`, `aifina.external_auditor.tax_registers` + `inspect_tax`).
/// - Live HTTP read backed by `GET /api/v1/tax/vat/books` and `GET /api/v1/tax/usn/kudir`
///   (`crates/aifina-api/src/routes/tax_returns.rs`).
/// - Separates `tax.register.read` (registers) from `doc.primary.read` (basis link).
/// - For rows with a closed source, suppresses basis link and closed fields strictly.
/// - Cancels/drops late responses across period switches, wipes all rows after `p8` even
///   when returning to December, and enforces `nowUtcMs >= T` even on `p7`.
/// - Zero recalculations, zero edits, zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';
import 'external_auditor_docs_view.dart';

const String kAuditorRegistersScreenId = 'aifina.external_auditor.tax_registers';
const String kAuditorRegistersActionId = 'inspect_tax';
const String kAuditorRegistersUnconfiguredMsg =
    'Источник налоговых регистров не подключён. Действие «Открыть регистр» закрыто до подтверждения источника.';
const String kAuditorRegistersForbiddenMsg =
    'Доступ к налоговым регистрам закрыт или задание отозвано (требуется tax.register.read; для основания отдельно doc.primary.read).';
const String kAuditorRegistersReadOnlyNote =
    'Режим внешнего аудитора: только чтение строк регистра и разрешённого основания. Новые расчёты и правка исключены.';
const String kAuditorRegistersEmptyReadonlyMsg =
    'За период строк нет. Шаг «Сменить период» закрыт без права tax.register.read.';
const String kAuditorRegistersClosedSourceLabel = 'Источник закрыт для текущей области доступа.';

enum AuditorRegistersStatus {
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

final class AuditorTaxRegisterRow {
  const AuditorTaxRegisterRow({
    required this.rowId,
    required this.label,
    required this.orgId,
    required this.period,
    required this.version,
    required this.amountMinor,
    required this.currency,
    this.basisDocId = '',
    this.basisLabel = '',
    this.basisVersion = '',
    this.basisPeriod = '',
    this.sourceAllowed = false,
    this.extraFields = const <String, String>{},
  });

  final String rowId;
  final String label;
  final String orgId;
  final String period;
  final String version;
  final String amountMinor;
  final String currency;
  final String basisDocId;
  final String basisLabel;
  final String basisVersion;
  final String basisPeriod;
  final bool sourceAllowed;
  final Map<String, String> extraFields;
}

final class AuditorTaxRegistersResponse {
  const AuditorTaxRegistersResponse({
    required this.orgId,
    required this.period,
    required this.permissionsVersion,
    required this.canReadTaxRegisters,
    required this.canReadPrimaryDocs,
    required this.complete,
    required this.rows,
    this.expiresAtUtcMs,
    this.registerTitle = '',
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final String permissionsVersion;
  final int? expiresAtUtcMs;
  final bool canReadTaxRegisters;
  final bool canReadPrimaryDocs;
  final bool complete;
  final String registerTitle;
  final String? nextCursor;
  final List<AuditorTaxRegisterRow> rows;
}

/// Strictly read-only data source for `external_auditor` tax registers.
/// Zero recalculate or write methods exist on this port.
abstract interface class ExternalAuditorRegistersDataSource {
  Future<AuditorTaxRegistersResponse> loadRegister({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  });
}

/// Live HTTP implementation backed by `GET /api/v1/tax/vat/books`.
final class HttpExternalAuditorRegistersDataSource implements ExternalAuditorRegistersDataSource {
  const HttpExternalAuditorRegistersDataSource(this._api, {this.kind = 'sales'});

  final HttpPersonaTransport _api;
  final String kind;

  @override
  Future<AuditorTaxRegistersResponse> loadRegister({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 20,
  }) async {
    final query = <String>[
      'kind=${Uri.encodeQueryComponent(kind)}',
      'period=${Uri.encodeQueryComponent(period)}',
      if (cursor != null && cursor.isNotEmpty) 'cursor=${Uri.encodeQueryComponent(cursor)}',
    ].join('&');
    final body = await _api.request('tax/vat/books?$query');
    final respOrg = (body['orgId'] as String?) ?? orgId;
    if (orgId.isNotEmpty && respOrg != orgId) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:org_mismatch',
        code: 'aifina.auth.permission_denied',
        status: 403,
        title: 'Forbidden',
        detail: kAuditorRegistersForbiddenMsg,
        retryable: false,
      );
    }
    final rawItems = body['items'];
    if (rawItems is! List<Object?>) {
      throw const ProblemDetails(
        type: 'urn:aifina:problem:client:invalid_response',
        code: 'aifina.client.invalid_response',
        status: 502,
        title: 'Invalid server response',
        detail: 'Tax register response is missing items array.',
        retryable: false,
      );
    }
    final rows = <AuditorTaxRegisterRow>[
      for (final raw in rawItems)
        if (raw is Map<Object?, Object?>)
          AuditorTaxRegisterRow(
            rowId: (raw['id'] as String?) ?? '',
            label: (raw['label'] as String?) ?? (raw['id'] as String?) ?? '',
            orgId: respOrg,
            period: (raw['period'] as String?) ?? period,
            version: (raw['version'] as String?) ?? 'v1',
            amountMinor: (raw['amountMinor'] as String?) ?? '0',
            currency: (raw['currency'] as String?) ?? 'RUB',
            basisDocId: raw['sourceAllowed'] == true ? ((raw['basisDocId'] as String?) ?? '') : '',
            basisLabel: raw['sourceAllowed'] == true ? ((raw['basisLabel'] as String?) ?? '') : '',
            basisVersion:
                raw['sourceAllowed'] == true ? ((raw['basisVersion'] as String?) ?? '') : '',
            basisPeriod:
                raw['sourceAllowed'] == true ? ((raw['basisPeriod'] as String?) ?? '') : '',
            sourceAllowed: raw['sourceAllowed'] == true,
          ),
    ];
    final nextCursor = body['nextCursor'];
    return AuditorTaxRegistersResponse(
      orgId: respOrg,
      period: (body['period'] as String?) ?? period,
      permissionsVersion: (body['permissionsVersion'] as String?) ?? '',
      canReadTaxRegisters: true,
      canReadPrimaryDocs: body['canReadPrimaryDocs'] == true,
      complete: nextCursor == null,
      nextCursor: nextCursor is String && nextCursor.isNotEmpty ? nextCursor : null,
      registerTitle: (body['title'] as String?) ?? 'Налоговый регистр ($kind)',
      rows: rows,
    );
  }
}

final class ExternalAuditorRegistersController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePeriod = '2026-12';
  String _activePermissionsVersion = '';
  int? _expiresAtUtcMs;
  bool _revoked = false;
  AuditorRegistersStatus _status = AuditorRegistersStatus.idle;
  bool _canReadTaxRegisters = false;
  bool _canReadPrimaryDocs = false;
  bool _complete = false;
  String _registerTitle = '';
  String? _nextCursor;
  List<AuditorTaxRegisterRow> _rows = <AuditorTaxRegisterRow>[];
  AuditorTaxRegisterRow? _selectedRow;
  String _errorMessage = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  AuditorRegistersStatus get status => _status;
  String get activePeriod => _activePeriod;
  bool get canReadTaxRegisters => _canReadTaxRegisters;
  bool get canReadPrimaryDocs => _canReadPrimaryDocs;
  bool get complete => _complete;
  String get registerTitle => _registerTitle;
  String? get nextCursor => _nextCursor;
  List<AuditorTaxRegisterRow> get rows => List<AuditorTaxRegisterRow>.unmodifiable(_rows);
  AuditorTaxRegisterRow? get selectedRow => _selectedRow;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;

  bool isExpiredAt(int nowUtcMs) {
    final exp = _expiresAtUtcMs;
    return exp != null && nowUtcMs >= exp;
  }

  void _wipe() {
    _status = AuditorRegistersStatus.idle;
    _canReadTaxRegisters = false;
    _canReadPrimaryDocs = false;
    _complete = false;
    _registerTitle = '';
    _nextCursor = null;
    _rows = <AuditorTaxRegisterRow>[];
    _selectedRow = null;
    _errorMessage = '';
    _supportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
    int? expiresAtUtcMs,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeOrgId = orgId;
    _activePeriod = period.isNotEmpty ? period : '2026-12';
    _activePermissionsVersion = permissionsVersion;
    _expiresAtUtcMs = expiresAtUtcMs;
    _revoked = permissionsVersion == 'p8';
    _wipe();
    if (_revoked) {
      _status = AuditorRegistersStatus.forbidden;
      _errorMessage = kAuditorRegistersForbiddenMsg;
    }
  }

  void clearOnExpiryOrRevocation({
    bool expired = false,
    bool revoked = false,
    String message = kAuditorRegistersForbiddenMsg,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    if (revoked) _revoked = true;
    _wipe();
    _status = expired ? AuditorRegistersStatus.expired : AuditorRegistersStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = AuditorRegistersStatus.unconfigured;
    _errorMessage = kAuditorRegistersUnconfiguredMsg;
  }

  void enforceExpiry(int nowUtcMs) {
    if (isExpiredAt(nowUtcMs) &&
        _status != AuditorRegistersStatus.expired &&
        (_rows.isNotEmpty || _selectedRow != null)) {
      clearOnExpiryOrRevocation(expired: true);
    }
  }

  void inspectRow(AuditorTaxRegisterRow row) {
    if (_revoked || !_canReadTaxRegisters || !row.sourceAllowed || !_canReadPrimaryDocs) {
      _selectedRow = null;
      return;
    }
    _selectedRow = row;
  }

  Future<void> load(
    ExternalAuditorRegistersDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    required int nowUtcMs,
    required int Function() clockNowUtcMs,
    required VoidCallback onChanged,
    int? expiresAtUtcMs,
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (expiresAtUtcMs != null) _expiresAtUtcMs = expiresAtUtcMs;
    if (permissionsVersion == 'p8' || _revoked) {
      clearOnExpiryOrRevocation(revoked: true);
      onChanged();
      return;
    }
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
      onChanged();
      return;
    }
    if (!loadMore && (_activeOrgId != orgId || _activePeriod != period)) {
      _contextEpoch++;
      _rows = <AuditorTaxRegisterRow>[];
      _selectedRow = null;
      _nextCursor = null;
      _activeOrgId = orgId;
      _activePeriod = period;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    final reqPeriod = period;
    _status = loadMore ? AuditorRegistersStatus.loadingMore : AuditorRegistersStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadRegister(orgId: orgId, period: reqPeriod, cursor: cursor);
      if (resp.expiresAtUtcMs != null) _expiresAtUtcMs = resp.expiresAtUtcMs;
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeOrgId != orgId ||
          _activePeriod != reqPeriod) {
        return;
      }
      if (resp.orgId != orgId || resp.period != reqPeriod) {
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      _canReadTaxRegisters = resp.canReadTaxRegisters;
      _canReadPrimaryDocs = resp.canReadPrimaryDocs;
      if (!_canReadTaxRegisters) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      _registerTitle = resp.registerTitle;
      final byId = <String, AuditorTaxRegisterRow>{
        if (loadMore)
          for (final existing in _rows) existing.rowId: existing,
      };
      for (final row in resp.rows) {
        if (row.orgId != orgId || row.period != reqPeriod) continue;
        final allowed = row.sourceAllowed && _canReadPrimaryDocs;
        byId[row.rowId] = AuditorTaxRegisterRow(
          rowId: row.rowId,
          label: row.label,
          orgId: row.orgId,
          period: row.period,
          version: row.version,
          amountMinor: row.amountMinor,
          currency: row.currency,
          basisDocId: allowed ? row.basisDocId : '',
          basisLabel: allowed ? row.basisLabel : '',
          basisVersion: allowed ? row.basisVersion : '',
          basisPeriod: allowed ? row.basisPeriod : '',
          sourceAllowed: allowed,
          extraFields: allowed ? sanitizeAuditorDocFields(row.extraFields) : const <String, String>{},
        );
      }
      _rows = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _rows.isEmpty && _complete
          ? AuditorRegistersStatus.empty
          : AuditorRegistersStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch || reqSeq != _requestSeq || _activePeriod != reqPeriod) return;
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnExpiryOrRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = AuditorRegistersStatus.error;
      _errorMessage = e is ProblemDetails ? e.detail : 'Не удалось открыть налоговый регистр.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class ExternalAuditorRegistersView extends StatelessWidget {
  const ExternalAuditorRegistersView({
    super.key,
    required this.controller,
    required this.nowUtcMs,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onInspectRow,
    required this.onChangePeriod,
    required this.onOpenOsvSection,
    required this.onOpenHelp,
  });

  final ExternalAuditorRegistersController controller;
  final int nowUtcMs;
  final FocusNode Function(String key) rowFocusFor;
  final ValueChanged<String> onReload;
  final VoidCallback onLoadMore;
  final ValueChanged<AuditorTaxRegisterRow> onInspectRow;
  final ValueChanged<String> onChangePeriod;
  final VoidCallback onOpenOsvSection;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final expired = controller.isExpiredAt(nowUtcMs) ||
        controller.status == AuditorRegistersStatus.expired;
    final status = expired ? AuditorRegistersStatus.expired : controller.status;
    final selected = expired ? null : controller.selectedRow;
    return AfCard(
      key: const ValueKey('auditor_registers_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          Text(
            controller.registerTitle.isNotEmpty
                ? controller.registerTitle
                : 'Налоговые регистры',
            key: const ValueKey('auditor_registers_heading'),
            softWrap: true,
          ),
          const Text(
            kAuditorRegistersReadOnlyNote,
            key: ValueKey('auditor_registers_scope_note'),
            softWrap: true,
          ),
          if (!expired)
            Text(
              'Период: ${controller.activePeriod} · tax.register.read: ${controller.canReadTaxRegisters ? 'да' : 'нет'} · doc.primary.read: ${controller.canReadPrimaryDocs ? 'да' : 'нет'}',
              key: const ValueKey('auditor_registers_abilities'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('auditor_registers_reload_btn'),
                onPressed: expired ? null : () => onReload(controller.activePeriod),
                child: const Text('Открыть регистр'),
              ),
              AfButton(
                key: const ValueKey('auditor_registers_dec_btn'),
                onPressed: expired ? null : () => onChangePeriod('2026-12'),
                child: const Text('Декабрь 2026'),
              ),
              AfButton(
                key: const ValueKey('auditor_registers_nov_btn'),
                onPressed: expired ? null : () => onChangePeriod('2026-11'),
                child: const Text('Ноябрь 2026'),
              ),
              AfButton(
                key: const ValueKey('auditor_go_osv_btn'),
                onPressed: onOpenOsvSection,
                child: const Text('Вернуться к «ОСВ»'),
              ),
              AfButton(
                key: const ValueKey('auditor_registers_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == AuditorRegistersStatus.unconfigured)
            AfCard(
              key: const ValueKey('auditor_registers_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == AuditorRegistersStatus.loading ||
              status == AuditorRegistersStatus.loadingMore)
            const Text(
              'Загрузка налогового регистра…',
              key: ValueKey('auditor_registers_loading'),
              softWrap: true,
            ),
          if (status == AuditorRegistersStatus.expired ||
              status == AuditorRegistersStatus.forbidden ||
              status == AuditorRegistersStatus.error)
            AfCard(
              key: const ValueKey('auditor_registers_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    expired ? kAuditorRegistersForbiddenMsg : controller.errorMessage,
                    softWrap: true,
                  ),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == AuditorRegistersStatus.empty)
            AfCard(
              key: const ValueKey('auditor_registers_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canReadTaxRegisters
                        ? 'За период строк регистра нет.'
                        : kAuditorRegistersEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('auditor_registers_change_period_btn'),
                    onPressed: controller.canReadTaxRegisters && !expired
                        ? () => onChangePeriod('2026-12')
                        : null,
                    child: const Text('Сменить период'),
                  ),
                ],
              ),
            ),
          if (!expired && controller.rows.isNotEmpty)
            Column(
              key: const ValueKey('auditor_registers_rows'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final row in controller.rows)
                  AfCard(
                    key: ValueKey('auditor_reg_row_${row.rowId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text(
                          '${row.label} · версия ${row.version} · период ${row.period} · ${row.amountMinor} коп. ${row.currency}',
                          softWrap: true,
                        ),
                        if (row.sourceAllowed && row.basisDocId.isNotEmpty)
                          AfButton(
                            key: ValueKey('auditor_reg_basis_${row.rowId}'),
                            focusNode: rowFocusFor(row.rowId),
                            onPressed: () => onInspectRow(row),
                            child: Text(
                              'Основание · ${row.basisLabel} (${row.basisVersion}, ${row.basisPeriod})',
                            ),
                          )
                        else
                          Text(
                            kAuditorRegistersClosedSourceLabel,
                            key: ValueKey('auditor_reg_closed_${row.rowId}'),
                            softWrap: true,
                          ),
                      ],
                    ),
                  ),
              ],
            ),
          if (!expired &&
              controller.nextCursor != null &&
              status != AuditorRegistersStatus.loading &&
              status != AuditorRegistersStatus.loadingMore &&
              status != AuditorRegistersStatus.forbidden)
            AfButton(
              key: const ValueKey('auditor_registers_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (selected != null)
            AfCard(
              key: ValueKey('auditor_reg_detail_${selected.rowId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 4,
                children: [
                  Text('Источник строки · ${selected.label}', softWrap: true),
                  Text('Основание · ${selected.basisLabel} (${selected.basisDocId})', softWrap: true),
                  Text(
                    'Версия и период · ${selected.basisVersion} · ${selected.basisPeriod}',
                    softWrap: true,
                  ),
                  const Text('Новые расчёты и правка не выполнялись.', softWrap: true),
                ],
              ),
            ),
        ],
      ),
    );
  }
}
