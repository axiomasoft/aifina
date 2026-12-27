/// Read-only RSBU trial balance (OSV) review view for `external_auditor`.
///
/// Mirrors `L61a` / `L61b` (`Z227`, `aifina.external_auditor.trial_balance` + `trial_balance`).
/// - Requires confirmed [ExternalAuditorOsvDataSource]; otherwise stays fail-closed.
/// - Viewing requires both `report.statutory.read` and `ledger.entry.read` within
///   the active assignment scope and strictly before expiry timestamp `T`
///   (`nowUtcMs < assignmentExpiresAtUtcMs`, even when `permissionsVersion` is still `p7`).
/// - Zero writes, zero `double`/`num` money (strict canonical minor-unit decimal strings),
///   zero cross-org leakage, and zero `lastDraft` substitution.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kAuditorOsvScreenId = 'aifina.external_auditor.trial_balance';
const String kAuditorOsvActionId = 'trial_balance';
const String kAuditorOsvUnconfiguredMsg =
    'Источник ОСВ аудитора не подключён. Действие «Сформировать ОСВ» закрыто до подтверждения источника.';
const String kAuditorOsvForbiddenMsg =
    'Доступ к ОСВ закрыт или срок назначения истёк (требуются report.statutory.read и ledger.entry.read в пределах задания).';
const String kAuditorOsvClosedPeriodMsg =
    'Запрошенный период не входит в границы задания аудитора. Выберите разрешённый период.';
const String kAuditorOsvReadOnlyNote =
    'Режим внешнего аудитора: только чтение в пределах задания. Запись и проведение исключены.';
const String kAuditorOsvEmptyReadonlyMsg =
    'За период нет доступных строк. Шаг «Выбрать доступный период» закрыт без прав report.statutory.read и ledger.entry.read.';

final _kMinorStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');

enum AuditorOsvStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  periodClosed,
  forbidden,
  expired,
  error,
}

final class AuditorOsvMoney {
  const AuditorOsvMoney({
    required this.minor,
    required this.currency,
  });

  /// Canonical decimal string in minor units (ISO 4217), never double/num.
  final String minor;
  final String currency;

  bool get isValid => _kMinorStrRe.hasMatch(minor) && currency.length == 3;

  String get display => '$minor коп. $currency';
}

final class AuditorOsvRow {
  const AuditorOsvRow({
    required this.rowId,
    required this.accountCode,
    required this.openingDebit,
    required this.periodDebit,
    required this.periodCredit,
    required this.closingDebit,
    required this.closingCredit,
    required this.orgId,
    required this.period,
    this.sourceRef = '',
  });

  final String rowId;
  final String accountCode;
  final AuditorOsvMoney openingDebit;
  final AuditorOsvMoney periodDebit;
  final AuditorOsvMoney periodCredit;
  final AuditorOsvMoney closingDebit;
  final AuditorOsvMoney closingCredit;
  final String orgId;
  final String period;
  final String sourceRef;
}

final class AuditorOsvResponse {
  const AuditorOsvResponse({
    required this.orgId,
    required this.period,
    required this.allowedPeriods,
    required this.canReadStatutory,
    required this.canReadLedger,
    required this.complete,
    required this.rows,
    this.totalClosingDebit,
    this.totalClosingCredit,
    this.permissionsVersion = '',
    this.expiresAtUtcMs,
    this.snapshotLabel = '',
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final List<String> allowedPeriods;
  final String permissionsVersion;
  final int? expiresAtUtcMs;
  final bool canReadStatutory;
  final bool canReadLedger;
  final bool complete;
  final String snapshotLabel;
  final String? nextCursor;
  final List<AuditorOsvRow> rows;
  final AuditorOsvMoney? totalClosingDebit;
  final AuditorOsvMoney? totalClosingCredit;
}

/// Read-only data source for `external_auditor` trial balance.
///
/// Intentionally exposes zero write, post, or export mutators.
abstract interface class ExternalAuditorOsvDataSource {
  Future<AuditorOsvResponse> loadTrialBalance({
    required String orgId,
    required String period,
    String? cursor,
    int limit = 50,
  });
}

/// Host-side controller stored outside destroyed panel widgets so resizes
/// (1365 / 1366 / 1367 px) preserve the authorized report while expiry at `T`,
/// `p8` revocation, org switch, and app collapse wipe totals, continuations,
/// and links immediately — even if `permissionsVersion` is still `p7`.
final class ExternalAuditorOsvController {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activePeriod = '';
  String _activePermissionsVersion = '';
  int? _expiresAtUtcMs;
  List<String> _allowedPeriods = const <String>[];
  AuditorOsvStatus _status = AuditorOsvStatus.idle;
  bool _canReadStatutory = false;
  bool _canReadLedger = false;
  bool _complete = false;
  String _snapshotLabel = '';
  String? _nextCursor;
  List<AuditorOsvRow> _rows = <AuditorOsvRow>[];
  AuditorOsvMoney? _totalClosingDebit;
  AuditorOsvMoney? _totalClosingCredit;
  String _errorMessage = '';
  String _supportRef = '';

  int get contextEpoch => _contextEpoch;
  AuditorOsvStatus get status => _status;
  String get activePeriod => _activePeriod;
  int? get expiresAtUtcMs => _expiresAtUtcMs;
  List<String> get allowedPeriods => List<String>.unmodifiable(_allowedPeriods);
  bool get canReadStatutory => _canReadStatutory;
  bool get canReadLedger => _canReadLedger;
  bool get canSelectPeriod =>
      _canReadStatutory && _canReadLedger && _status != AuditorOsvStatus.expired;
  bool get complete => _complete;
  String get snapshotLabel => _snapshotLabel;
  String? get nextCursor => _nextCursor;
  List<AuditorOsvRow> get rows => List<AuditorOsvRow>.unmodifiable(_rows);
  AuditorOsvMoney? get totalClosingDebit => _totalClosingDebit;
  AuditorOsvMoney? get totalClosingCredit => _totalClosingCredit;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;

  bool isExpiredAt(int nowUtcMs) {
    final exp = _expiresAtUtcMs;
    return exp != null && nowUtcMs >= exp;
  }

  void _wipe() {
    _status = AuditorOsvStatus.idle;
    _canReadStatutory = false;
    _canReadLedger = false;
    _complete = false;
    _snapshotLabel = '';
    _nextCursor = null;
    _rows = <AuditorOsvRow>[];
    _totalClosingDebit = null;
    _totalClosingCredit = null;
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
    _activePeriod = period;
    _activePermissionsVersion = permissionsVersion;
    _expiresAtUtcMs = expiresAtUtcMs;
    _allowedPeriods = const <String>[];
    _wipe();
  }

  void clearOnExpiryOrRevocation({
    bool expired = false,
    String message = kAuditorOsvForbiddenMsg,
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = '';
    _allowedPeriods = const <String>[];
    _wipe();
    _status = expired ? AuditorOsvStatus.expired : AuditorOsvStatus.forbidden;
    _errorMessage = message;
  }

  void markUnconfigured() {
    _wipe();
    _status = AuditorOsvStatus.unconfigured;
    _errorMessage = kAuditorOsvUnconfiguredMsg;
  }

  /// Checks strict `nowUtcMs >= T` boundary before rendering protected rows/totals/links.
  void enforceExpiry(int nowUtcMs) {
    if (isExpiredAt(nowUtcMs) &&
        _status != AuditorOsvStatus.expired &&
        (_rows.isNotEmpty ||
            _totalClosingDebit != null ||
            _totalClosingCredit != null ||
            _nextCursor != null)) {
      clearOnExpiryOrRevocation(expired: true);
    }
  }

  Future<void> load(
    ExternalAuditorOsvDataSource? source, {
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
    if (expiresAtUtcMs != null) {
      _expiresAtUtcMs = expiresAtUtcMs;
    }
    if (isExpiredAt(nowUtcMs)) {
      clearOnExpiryOrRevocation(expired: true);
      onChanged();
      return;
    }
    if (!loadMore && (_activeOrgId != orgId || _activePeriod != period)) {
      _contextEpoch++;
      _rows = <AuditorOsvRow>[];
      _totalClosingDebit = null;
      _totalClosingCredit = null;
      _nextCursor = null;
      _snapshotLabel = '';
      _activeOrgId = orgId;
      _activePeriod = period;
    }
    _activePermissionsVersion = permissionsVersion;
    final cursor = loadMore ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_requestSeq;
    _status = loadMore ? AuditorOsvStatus.loadingMore : AuditorOsvStatus.loading;
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadTrialBalance(
        orgId: orgId,
        period: period,
        cursor: cursor,
      );
      final completedAtMs = clockNowUtcMs();
      if (resp.expiresAtUtcMs != null) {
        _expiresAtUtcMs = resp.expiresAtUtcMs;
      }
      // Z227: Even if `permissionsVersion` is still `p7`, arrival at `now >= T`
      // MUST hide totals, continuation cursor, rows, and links immediately.
      if (isExpiredAt(completedAtMs)) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeOrgId != orgId ||
          _activePeriod != period) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnExpiryOrRevocation(
          message: 'Ответ относится к другой компании и отклонён.',
        );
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
      _allowedPeriods = List<String>.unmodifiable(resp.allowedPeriods);
      _canReadStatutory = resp.canReadStatutory;
      _canReadLedger = resp.canReadLedger;
      if (!_canReadStatutory || !_canReadLedger) {
        clearOnExpiryOrRevocation();
        onChanged();
        return;
      }
      if (resp.allowedPeriods.isNotEmpty && !resp.allowedPeriods.contains(period)) {
        _rows = <AuditorOsvRow>[];
        _totalClosingDebit = null;
        _totalClosingCredit = null;
        _nextCursor = null;
        _snapshotLabel = '';
        _status = AuditorOsvStatus.periodClosed;
        _errorMessage = kAuditorOsvClosedPeriodMsg;
        onChanged();
        return;
      }
      final byId = <String, AuditorOsvRow>{
        if (loadMore)
          for (final existing in _rows) existing.rowId: existing,
      };
      for (final row in resp.rows) {
        if (row.orgId != orgId || row.period != period) continue;
        byId[row.rowId] = row;
      }
      _rows = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _snapshotLabel = resp.snapshotLabel;
      _totalClosingDebit = resp.totalClosingDebit;
      _totalClosingCredit = resp.totalClosingCredit;
      _status = _rows.isEmpty && _complete
          ? AuditorOsvStatus.empty
          : AuditorOsvStatus.ok;
      _errorMessage = '';
      onChanged();
    } catch (e) {
      if (isExpiredAt(clockNowUtcMs())) {
        clearOnExpiryOrRevocation(expired: true);
        onChanged();
        return;
      }
      if (reqEpoch != _contextEpoch ||
          reqSeq != _requestSeq ||
          _activeOrgId != orgId ||
          _activePeriod != period) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnExpiryOrRevocation();
        _supportRef = e.traceId;
        onChanged();
        return;
      }
      _status = AuditorOsvStatus.error;
      _errorMessage = e is ProblemDetails
          ? e.detail
          : 'Не удалось сформировать ОСВ. Выберите разрешённый период заново.';
      _supportRef = e is ProblemDetails ? e.traceId : '';
      onChanged();
    }
  }
}

final class ExternalAuditorOsvView extends StatelessWidget {
  const ExternalAuditorOsvView({
    super.key,
    required this.controller,
    required this.nowUtcMs,
    required this.rowFocusFor,
    required this.onGenerate,
    required this.onLoadMore,
    required this.onSelectPeriod,
    required this.onOpenHelp,
    required this.onOpenOsvSection,
    this.section = 'trial_balance',
    this.defaultPeriod = '2026-12',
    this.primaryDocsView,
    this.taxRegistersView,
    this.auditTrailView,
  });

  final ExternalAuditorOsvController controller;
  final int nowUtcMs;
  final FocusNode Function(String key) rowFocusFor;
  final ValueChanged<String> onGenerate;
  final VoidCallback onLoadMore;
  final VoidCallback onSelectPeriod;
  final VoidCallback onOpenHelp;
  final VoidCallback onOpenOsvSection;
  final String section;
  final String defaultPeriod;
  final Widget? primaryDocsView;
  final Widget? taxRegistersView;
  final Widget? auditTrailView;

  @override
  Widget build(BuildContext context) {
    if (section == 'primary_docs' && primaryDocsView != null) {
      return KeyedSubtree(
        key: const ValueKey('auditor_section_primary_docs'),
        child: primaryDocsView!,
      );
    }
    if (section == 'tax_registers' && taxRegistersView != null) {
      return KeyedSubtree(
        key: const ValueKey('auditor_section_tax_registers'),
        child: taxRegistersView!,
      );
    }
    if (section == 'audit_trail' && auditTrailView != null) {
      return KeyedSubtree(
        key: const ValueKey('auditor_section_audit_trail'),
        child: auditTrailView!,
      );
    }
    if (section != 'trial_balance') {
      final label = switch (section) {
        'primary_docs' => 'Документы задания (только чтение)',
        'tax_registers' => 'Налоговые регистры (только чтение)',
        'audit_trail' => 'Журнал чтения аудитора',
        _ => 'Раздел аудитора',
      };
      return AfCard(
        key: ValueKey('auditor_section_$section'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Text(label, softWrap: true),
            const Text(kAuditorOsvReadOnlyNote, softWrap: true),
            AfButton(
              key: const ValueKey('auditor_go_osv_btn'),
              onPressed: onOpenOsvSection,
              child: const Text('Перейти к «ОСВ»'),
            ),
          ],
        ),
      );
    }

    final expired = controller.isExpiredAt(nowUtcMs) ||
        controller.status == AuditorOsvStatus.expired;
    final status = expired ? AuditorOsvStatus.expired : controller.status;
    final showData = !expired &&
        status != AuditorOsvStatus.forbidden &&
        status != AuditorOsvStatus.periodClosed &&
        controller.rows.isNotEmpty;

    return AfCard(
      key: const ValueKey('auditor_osv_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'ОСВ за период задания',
            key: ValueKey('auditor_osv_heading'),
            softWrap: true,
          ),
          const Text(
            kAuditorOsvReadOnlyNote,
            key: ValueKey('auditor_osv_scope_note'),
            softWrap: true,
          ),
          if (!expired)
            Text(
              'Допуск: report.statutory.read — ${controller.canReadStatutory ? 'да' : 'нет'}; ledger.entry.read — ${controller.canReadLedger ? 'да' : 'нет'}',
              key: const ValueKey('auditor_osv_abilities'),
              softWrap: true,
            ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('auditor_osv_generate_btn'),
                onPressed: expired
                    ? null
                    : () => onGenerate(
                        controller.activePeriod.isNotEmpty
                            ? controller.activePeriod
                            : defaultPeriod,
                      ),
                child: const Text('Сформировать ОСВ'),
              ),
              AfButton(
                key: const ValueKey('auditor_osv_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == AuditorOsvStatus.unconfigured)
            AfCard(
              key: const ValueKey('auditor_osv_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == AuditorOsvStatus.loading ||
              status == AuditorOsvStatus.loadingMore)
            const Text(
              'Формирование ОСВ…',
              key: ValueKey('auditor_osv_loading'),
              softWrap: true,
            ),
          if (status == AuditorOsvStatus.expired ||
              status == AuditorOsvStatus.forbidden ||
              status == AuditorOsvStatus.periodClosed ||
              status == AuditorOsvStatus.error)
            AfCard(
              key: const ValueKey('auditor_osv_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    expired ? kAuditorOsvForbiddenMsg : controller.errorMessage,
                    softWrap: true,
                  ),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == AuditorOsvStatus.empty)
            AfCard(
              key: const ValueKey('auditor_osv_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canSelectPeriod
                        ? 'За выбранный период строк нет.'
                        : kAuditorOsvEmptyReadonlyMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('auditor_osv_select_period_btn'),
                    onPressed: controller.canSelectPeriod ? onSelectPeriod : null,
                    child: const Text('Выбрать доступный период'),
                  ),
                ],
              ),
            ),
          if (showData)
            Column(
              key: const ValueKey('auditor_osv_rows'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                if (controller.snapshotLabel.isNotEmpty)
                  Text(
                    'Срез: ${controller.snapshotLabel} · период ${controller.activePeriod}',
                    softWrap: true,
                  ),
                for (final row in controller.rows)
                  AfCard(
                    key: ValueKey('auditor_osv_row_${row.rowId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('Счёт ${row.accountCode} · период ${row.period}', softWrap: true),
                        Text('Дебет на начало · ${row.openingDebit.display}', softWrap: true),
                        Text('Оборот Дт · ${row.periodDebit.display}', softWrap: true),
                        Text('Оборот Кт · ${row.periodCredit.display}', softWrap: true),
                        Text(
                          'Конечный дебет · ${row.closingDebit.display}',
                          key: ValueKey('auditor_osv_closing_dt_${row.rowId}'),
                          softWrap: true,
                        ),
                        if (row.sourceRef.isNotEmpty)
                          AfButton(
                            key: ValueKey('auditor_osv_link_${row.rowId}'),
                            focusNode: rowFocusFor(row.rowId),
                            onPressed: expired ? null : () => onGenerate(row.period),
                            child: Text('Основание · ${row.sourceRef}'),
                          ),
                      ],
                    ),
                  ),
                if (controller.totalClosingDebit != null)
                  AfCard(
                    key: const ValueKey('auditor_osv_total'),
                    child: Text(
                      'Итого дебет · ${controller.totalClosingDebit!.display}',
                      softWrap: true,
                    ),
                  ),
              ],
            ),
          if (!expired &&
              controller.nextCursor != null &&
              status != AuditorOsvStatus.loading &&
              status != AuditorOsvStatus.loadingMore &&
              status != AuditorOsvStatus.forbidden &&
              status != AuditorOsvStatus.periodClosed)
            AfButton(
              key: const ValueKey('auditor_osv_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
        ],
      ),
    );
  }
}
