/// Read-only reconciliation view for `primary_accountant` (`L41a` / `Z207`).
///
/// Covers `aifina.primary_accountant.recon` + `compare`.
/// - Live backend route in `persona.rs` is `/api/v1/bank/statements/movements`
///   (bank movements only; contract settlement comparison source is injected via
///   [PrimaryReconDataSource] and otherwise fails closed without owner fallback).
/// - Strictly read-only (`org.party.read`, `doc.primary.read`, `bank.statement.read`):
///   only a confirmed basis (`R`) reduces rent debt (`18000000 -> 11000000` kopeks),
///   service (`U`) stays separate, and any disputed/unconfirmed link marks the
///   total as unconfirmed with zero writes or distribution changes.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kPrimaryReconScreenId = 'aifina.primary_accountant.recon';
const String kPrimaryReconCompareActionId = 'compare';

const String kPrimaryReconUnconfiguredMsg =
    'Источник сверки взаиморасчётов не подключён (граница поставки: persona.rs указывает только /api/v1/bank/statements/movements для primary_accountant.recon, а локальный мост не содержит роли primary_accountant). Действие «Сверить период» закрыто без подстановки владельца.';
const String kPrimaryReconForbiddenMsg =
    'Доступ к сверке закрыт или отозван (требуются org.party.read, doc.primary.read и bank.statement.read).';
const String kPrimaryReconBasisDeniedMsg =
    'Доступ к основанию платежа запрещён. Поля закрытого документа скрыты.';
const String kPrimaryReconRevokedMsg =
    'Права доступа изменились. Прежние строки сверки закрыты.';
const String kPrimaryReconEmptySelectLabel = 'Указать контрагента и период';
const String kPrimaryReconIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Итог задолженности не подтверждён.';

final _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');

String _safeProblemCode(Object e) {
  if (e is ProblemDetails && _kSafeCodeRe.hasMatch(e.code)) return e.code;
  return '';
}

String _safeSupportRef(Object e) {
  if (e is ProblemDetails && _kSafeRefRe.hasMatch(e.traceId.trim())) {
    return e.traceId.trim();
  }
  return '';
}

bool _isAuthFailure(Object e) =>
    e is ProblemDetails && (e.status == 401 || e.status == 403);

enum PrimaryReconStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class PrimaryReconLine {
  const PrimaryReconLine({
    required this.lineId,
    required this.orgId,
    required this.contractId,
    required this.counterpartyLabel,
    required this.label,
    required this.kind,
    required this.amountMinor,
    required this.basisConfirmed,
    this.basisAllowed = true,
    this.disputed = false,
    this.basisRef = '',
    this.separateFromContract = false,
  });

  final String lineId;
  final String orgId;
  final String contractId;
  final String counterpartyLabel;
  final String label;
  final String kind;
  final String amountMinor;
  final bool basisConfirmed;
  final bool basisAllowed;
  final bool disputed;
  final String basisRef;
  final bool separateFromContract;
}

final class PrimaryReconResponse {
  const PrimaryReconResponse({
    required this.orgId,
    required this.period,
    required this.contractId,
    required this.contractDebtMinor,
    required this.canReadParty,
    required this.canReadPrimaryDoc,
    required this.canReadBankStatement,
    required this.complete,
    required this.lines,
    this.permissionsVersion = '',
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final String contractId;
  final String contractDebtMinor;
  final bool canReadParty;
  final bool canReadPrimaryDoc;
  final bool canReadBankStatement;
  final bool complete;
  final List<PrimaryReconLine> lines;
  final String permissionsVersion;
  final String? nextCursor;
}

abstract interface class PrimaryReconDataSource {
  Future<PrimaryReconResponse> comparePeriod({
    required String orgId,
    required String period,
    String counterpartyFilter = '',
    String? cursor,
    int limit = 25,
  });
}

final class PrimaryReconController {
  PrimaryReconStatus status = PrimaryReconStatus.idle;
  String boundOrgId = '';
  String selectedPeriod = '';
  String counterpartyFilter = '';
  String contractId = '';
  String contractDebtMinor = '0';
  String boundPermissionsVersion = '';
  String errorMessage = '';
  String safeCode = '';
  String supportRef = '';
  String? nextCursor;
  bool complete = true;
  bool hasLoaded = false;
  bool canReadParty = false;
  bool canReadPrimaryDoc = false;
  bool canReadBankStatement = false;
  List<PrimaryReconLine> lines = const <PrimaryReconLine>[];
  String selectedLineId = '';
  bool showFilterPanel = false;
  int _seq = 0;

  bool get hasAccess => canReadParty && canReadPrimaryDoc && canReadBankStatement;
  bool get hasDetailOpen => selectedLineId.isNotEmpty || showFilterPanel;
  bool get isIncompleteSnapshot => hasLoaded && !complete;

  bool get hasDisputedOrUnconfirmedLink => lines.any(
    (l) => !l.separateFromContract && (!l.basisConfirmed || l.disputed || !l.basisAllowed),
  );

  bool get totalConfirmed => hasLoaded && complete && !hasDisputedOrUnconfirmedLink;

  /// Only confirmed, non-disputed, contract-scoped payments reduce contract debt (`Z207`).
  BigInt get confirmedAppliedMinor {
    var sum = BigInt.zero;
    for (final l in lines) {
      if (l.orgId == boundOrgId &&
          !l.separateFromContract &&
          l.basisAllowed &&
          l.basisConfirmed &&
          !l.disputed) {
        sum += BigInt.tryParse(l.amountMinor) ?? BigInt.zero;
      }
    }
    return sum;
  }

  BigInt get remainingDebtMinor {
    final debt = BigInt.tryParse(contractDebtMinor) ?? BigInt.zero;
    return debt - confirmedAppliedMinor;
  }

  PrimaryReconLine? get activeLine {
    if (selectedLineId.isEmpty) return null;
    for (final l in lines) {
      if (l.lineId == selectedLineId && l.orgId == boundOrgId) return l;
    }
    return null;
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _seq++;
    boundOrgId = orgId;
    selectedPeriod = period;
    counterpartyFilter = '';
    boundPermissionsVersion = permissionsVersion;
    _wipeData();
    status = PrimaryReconStatus.idle;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied'}) {
    _seq++;
    _wipeData();
    status = PrimaryReconStatus.forbidden;
    errorMessage = kPrimaryReconRevokedMsg;
    safeCode = code;
  }

  void _wipeData() {
    contractId = '';
    contractDebtMinor = '0';
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    nextCursor = null;
    complete = true;
    hasLoaded = false;
    canReadParty = false;
    canReadPrimaryDoc = false;
    canReadBankStatement = false;
    lines = const <PrimaryReconLine>[];
    selectedLineId = '';
    showFilterPanel = false;
  }

  void openFilterPanel() {
    if (!hasAccess || status == PrimaryReconStatus.forbidden) return;
    selectedLineId = '';
    showFilterPanel = true;
  }

  void updatePeriod(String p) => selectedPeriod = p.trim();
  void updateCounterparty(String c) => counterpartyFilter = c.trim();

  void openLine(PrimaryReconLine line) {
    if (!hasAccess || status == PrimaryReconStatus.forbidden) return;
    showFilterPanel = false;
    selectedLineId = line.lineId;
  }

  void closePanel() {
    selectedLineId = '';
    showFilterPanel = false;
  }

  bool _isStale(int seq, String orgId, String permissionsVersion) {
    if (seq != _seq) return true;
    if (boundOrgId != orgId) return true;
    if (permissionsVersion.isNotEmpty &&
        boundPermissionsVersion.isNotEmpty &&
        permissionsVersion != boundPermissionsVersion) {
      return true;
    }
    return false;
  }

  Future<void> comparePeriod(
    PrimaryReconDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    bool loadMore = false,
    required void Function() onChanged,
  }) async {
    if (orgId.isEmpty || source == null) {
      _seq++;
      _wipeData();
      boundOrgId = orgId;
      selectedPeriod = period;
      boundPermissionsVersion = permissionsVersion;
      status = PrimaryReconStatus.unconfigured;
      errorMessage = kPrimaryReconUnconfiguredMsg;
      onChanged();
      return;
    }

    if (boundOrgId != orgId ||
        (boundPermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            boundPermissionsVersion != permissionsVersion)) {
      clearOnContextChange(
        orgId: orgId,
        period: period,
        permissionsVersion: permissionsVersion,
      );
    }

    final effectivePeriod = period.trim().isNotEmpty ? period.trim() : selectedPeriod.trim();
    selectedPeriod = effectivePeriod;
    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final seq = ++_seq;
    status = loadMore ? PrimaryReconStatus.loadingMore : PrimaryReconStatus.loading;
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    onChanged();

    try {
      final resp = await source.comparePeriod(
        orgId: orgId,
        period: effectivePeriod,
        counterpartyFilter: counterpartyFilter,
        cursor: cursor,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (resp.orgId != orgId) return;
      if (resp.permissionsVersion.isNotEmpty &&
          boundPermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != boundPermissionsVersion) {
        clearOnRevocation();
        boundPermissionsVersion = resp.permissionsVersion;
        onChanged();
        return;
      }

      boundOrgId = orgId;
      if (resp.permissionsVersion.isNotEmpty) {
        boundPermissionsVersion = resp.permissionsVersion;
      }
      canReadParty = resp.canReadParty;
      canReadPrimaryDoc = resp.canReadPrimaryDoc;
      canReadBankStatement = resp.canReadBankStatement;
      complete = resp.complete;
      hasLoaded = true;

      if (!hasAccess) {
        _wipeData();
        status = PrimaryReconStatus.forbidden;
        errorMessage = kPrimaryReconForbiddenMsg;
        onChanged();
        return;
      }

      contractId = resp.contractId;
      contractDebtMinor = resp.contractDebtMinor;
      final scoped = resp.lines.where((l) => l.orgId == orgId);
      lines = List<PrimaryReconLine>.unmodifiable(<PrimaryReconLine>[
        if (loadMore) ...lines,
        ...scoped,
      ]);
      nextCursor = resp.nextCursor;
      if (selectedLineId.isNotEmpty && activeLine == null) {
        selectedLineId = '';
      }
      status = lines.isEmpty ? PrimaryReconStatus.empty : PrimaryReconStatus.ok;
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (_isAuthFailure(e)) {
        clearOnRevocation(
          code: _safeProblemCode(e).isNotEmpty
              ? _safeProblemCode(e)
              : 'aifina.auth.permission_denied',
        );
        supportRef = _safeSupportRef(e);
      } else {
        status = PrimaryReconStatus.error;
        errorMessage = 'Не удалось выполнить сверку периода.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }
}

final class PrimaryReconView extends StatelessWidget {
  const PrimaryReconView({
    super.key,
    required this.controller,
    required this.periodController,
    required this.counterpartyController,
    required this.onPeriodChanged,
    required this.onCounterpartyChanged,
    required this.onCompare,
    required this.onLoadMore,
    required this.onOpenFilter,
    required this.onOpenLine,
    required this.onClosePanel,
    required this.onOpenHelp,
  });

  final PrimaryReconController controller;
  final TextEditingController periodController;
  final TextEditingController counterpartyController;
  final ValueChanged<String> onPeriodChanged;
  final ValueChanged<String> onCounterpartyChanged;
  final VoidCallback onCompare;
  final VoidCallback onLoadMore;
  final VoidCallback onOpenFilter;
  final ValueChanged<PrimaryReconLine> onOpenLine;
  final VoidCallback onClosePanel;
  final VoidCallback onOpenHelp;

  @override
  Widget build(BuildContext context) {
    final status = controller.status;

    return AfCard(
      key: const ValueKey('primary_recon_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text('Сверка', key: ValueKey('primary_recon_heading'), softWrap: true),
          Text(
            'Допуск: org.party.read — ${controller.canReadParty ? 'да' : 'нет'}; '
            'doc.primary.read — ${controller.canReadPrimaryDoc ? 'да' : 'нет'}; '
            'bank.statement.read — ${controller.canReadBankStatement ? 'да' : 'нет'}',
            key: const ValueKey('primary_recon_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('primary_recon_compare_btn'),
                primary: true,
                onPressed: status == PrimaryReconStatus.unconfigured ? null : onCompare,
                child: const Text('Сверить период'),
              ),
              AfButton(
                key: const ValueKey('primary_recon_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == PrimaryReconStatus.unconfigured)
            AfCard(
              key: const ValueKey('primary_recon_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (controller.isIncompleteSnapshot)
            const AfCard(
              key: ValueKey('primary_recon_incomplete_banner'),
              child: Text(kPrimaryReconIncompleteNote, softWrap: true),
            ),
          if (status == PrimaryReconStatus.forbidden || status == PrimaryReconStatus.error)
            AfCard(
              key: const ValueKey('primary_recon_error'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == PrimaryReconStatus.ok && controller.contractId.isNotEmpty)
            AfCard(
              key: const ValueKey('primary_recon_summary'),
              child: Text(
                controller.totalConfirmed
                    ? 'Договор ${controller.contractId}: долг ${controller.contractDebtMinor} коп., '
                          'зачтено ${controller.confirmedAppliedMinor} коп., '
                          'остаток ${controller.remainingDebtMinor} коп. (итог подтверждён).'
                    : 'Договор ${controller.contractId}: итог не подтверждён (неполное чтение или спорная связь).',
                softWrap: true,
              ),
            ),
          if (status == PrimaryReconStatus.empty)
            AfCard(
              key: const ValueKey('primary_recon_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  const Text('Нет платежей и первички за выбранный период.', softWrap: true),
                  AfButton(
                    key: const ValueKey('primary_recon_filter_btn'),
                    onPressed: controller.hasAccess ? onOpenFilter : null,
                    child: const Text(kPrimaryReconEmptySelectLabel),
                  ),
                ],
              ),
            ),
          if (status != PrimaryReconStatus.forbidden && controller.lines.isNotEmpty)
            Column(
              key: const ValueKey('primary_recon_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final line in controller.lines)
                  AfCard(
                    key: ValueKey('primary_recon_row_${line.lineId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${line.label} · ${line.amountMinor} коп.', softWrap: true),
                        if (!line.basisAllowed)
                          const Text(kPrimaryReconBasisDeniedMsg, softWrap: true)
                        else if (line.separateFromContract)
                          const Text('Отдельно от аренды (услуга)', softWrap: true)
                        else if (line.disputed || !line.basisConfirmed)
                          const Text('Спорная связь — долг не уменьшен', softWrap: true)
                        else
                          Text('Подтверждённое основание: ${line.basisRef}', softWrap: true),
                        AfButton(
                          key: ValueKey('primary_recon_open_${line.lineId}'),
                          onPressed: () => onOpenLine(line),
                          child: const Text('Открыть строку'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != PrimaryReconStatus.loading &&
              status != PrimaryReconStatus.loadingMore &&
              status != PrimaryReconStatus.forbidden)
            AfButton(
              key: const ValueKey('primary_recon_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.showFilterPanel && status != PrimaryReconStatus.forbidden)
            AfCard(
              key: const ValueKey('primary_recon_filter_panel'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  AfTextField(
                    key: const ValueKey('primary_recon_period_field'),
                    controller: periodController,
                    label: 'Период (ГГГГ-ММ)',
                    onChanged: onPeriodChanged,
                  ),
                  AfTextField(
                    key: const ValueKey('primary_recon_counterparty_field'),
                    controller: counterpartyController,
                    label: 'Контрагент',
                    onChanged: onCounterpartyChanged,
                  ),
                  Wrap(
                    spacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('primary_recon_apply_filter_btn'),
                        primary: true,
                        onPressed: onCompare,
                        child: const Text('Показать сверку'),
                      ),
                      AfButton(
                        key: const ValueKey('primary_recon_panel_close_btn'),
                        onPressed: onClosePanel,
                        child: const Text('Закрыть'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          if (controller.activeLine != null && status != PrimaryReconStatus.forbidden)
            AfCard(
              key: ValueKey('primary_recon_detail_${controller.activeLine!.lineId}'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 6,
                children: [
                  Row(
                    children: [
                      Expanded(child: Text(controller.activeLine!.label, softWrap: true)),
                      AfButton(
                        key: const ValueKey('primary_recon_panel_close_btn'),
                        onPressed: onClosePanel,
                        child: const Text('Закрыть'),
                      ),
                    ],
                  ),
                  Text(
                    controller.activeLine!.basisAllowed
                        ? 'Сумма: ${controller.activeLine!.amountMinor} коп. · '
                              'Основание: ${controller.activeLine!.basisRef}'
                        : kPrimaryReconBasisDeniedMsg,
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
