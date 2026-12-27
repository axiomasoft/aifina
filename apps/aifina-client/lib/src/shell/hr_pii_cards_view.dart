/// Read-only masked employee/PII review view for `hr_payroll`.
///
/// Covers `L49a` (`Z215`, `aifina.hr_payroll.pii_cards` + `open_employee`).
/// - Requires confirmed [HrPiiCardsDataSource]; otherwise stays fail-closed.
/// - Viewing requires `hr.employee.read` and `pii.subject.read`; revealing a single
///   field requires an explicit purpose-bound read grant and is strictly ephemeral.
/// - On `p7` -> `p8` revocation, 401/403, org switch, or collapse, every revealed value
///   is wiped immediately from the card, history, search hints, and preview — and late
///   responses are dropped by epoch/seq/org/permissionsVersion fencing.
/// - Error banners expose only safe codes and support references, never personal data.
library;

import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kHrPiiScreenId = 'aifina.hr_payroll.pii_cards';
const String kHrOpenEmployeeActionId = 'open_employee';
const String kHrPiiUnconfiguredMsg =
    'Источник карточек сотрудников не подключён. Действие «Открыть карточку» закрыто до подтверждения источника.';
const String kHrPiiForbiddenMsg =
    'Доступ к персональным полям закрыт или отозван (требуются hr.employee.read и pii.subject.read).';
const String kHrPiiRevealDeniedMsg =
    'Раскрытие поля отклонено. Отображается только маскированная карточка без закрытых значений.';
const String kHrPiiReadOnlyNote =
    'Режим «Кадры и расчёт»: карточки сотрудников отображаются с маскированием. Раскрытие выполняется отдельным запросом по цели.';
const String kHrEmptyFilterLabel = 'Изменить фильтр';
const String kHrEmptyNoAccessMsg =
    'Нет доступных карточек. Шаг «Изменить фильтр» закрыт без прав hr.employee.read и pii.subject.read.';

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

enum HrPiiStatus { idle, unconfigured, loading, loadingMore, ok, empty, forbidden, error }

final class HrEmployeeSummary {
  const HrEmployeeSummary({
    required this.employeeId,
    required this.orgId,
    required this.maskedLabel,
    required this.departmentLabel,
    required this.maskedIdentifier,
  });

  final String employeeId;
  final String orgId;
  final String maskedLabel;
  final String departmentLabel;
  final String maskedIdentifier;
}

final class HrEmployeesResponse {
  const HrEmployeesResponse({
    required this.orgId,
    required this.canReadEmployee,
    required this.canReadPii,
    required this.complete,
    required this.items,
    this.permissionsVersion = '',
    this.filterApplied = '',
    this.nextCursor,
  });

  final String orgId;
  final bool canReadEmployee;
  final bool canReadPii;
  final bool complete;
  final String permissionsVersion;
  final String filterApplied;
  final String? nextCursor;
  final List<HrEmployeeSummary> items;
}

final class HrEmployeeCardResponse {
  const HrEmployeeCardResponse({
    required this.employeeId,
    required this.orgId,
    required this.canReadEmployee,
    required this.canReadPii,
    required this.maskedName,
    required this.maskedIdentifier,
    this.permissionsVersion = '',
    this.revealAllowed = false,
    this.revealedFieldLabel = '',
    this.revealedFieldValue = '',
    this.historyEntries = const <String>[],
    this.searchHints = const <String>[],
    this.previewText = '',
  });

  final String employeeId;
  final String orgId;
  final bool canReadEmployee;
  final bool canReadPii;
  final String permissionsVersion;
  final String maskedName;
  final String maskedIdentifier;
  final bool revealAllowed;
  final String revealedFieldLabel;
  final String revealedFieldValue;
  final List<String> historyEntries;
  final List<String> searchHints;
  final String previewText;
}

/// Strictly read-only data source for `hr_payroll` masked employee cards.
abstract interface class HrPiiCardsDataSource {
  Future<HrEmployeesResponse> loadEmployees({
    required String orgId,
    String filter = '',
    String? cursor,
    int limit = 50,
  });

  Future<HrEmployeeCardResponse> openEmployeeCard({
    required String orgId,
    required String employeeId,
    String? revealPurpose,
  });
}

/// Host-side controller stored outside destroyed panel widgets so resizes preserve
/// authorized masked state while `p8` revocation, org switch, and collapse wipe
/// every revealed field from card, history, search hints, and preview immediately.
final class HrPiiCardsController {
  int _contextEpoch = 0;
  int _listReqSeq = 0;
  int _cardReqSeq = 0;
  String _activeOrgId = '';
  String _activePermissionsVersion = '';
  String _activeFilter = '';
  String _selectedEmployeeId = '';
  HrPiiStatus _status = HrPiiStatus.idle;
  HrPiiStatus _cardStatus = HrPiiStatus.idle;
  bool _canReadEmployee = false;
  bool _canReadPii = false;
  bool _complete = false;
  bool _revealDenied = false;
  String? _nextCursor;
  List<HrEmployeeSummary> _items = const <HrEmployeeSummary>[];
  HrEmployeeCardResponse? _card;
  List<String> _historyEntries = const <String>[];
  List<String> _searchHints = const <String>[];
  String _previewText = '';
  String _errorMessage = '';
  String _safeCode = '';
  String _supportRef = '';

  String get activeOrgId => _activeOrgId;
  String get activeFilter => _activeFilter;
  String get selectedEmployeeId => _selectedEmployeeId;
  HrPiiStatus get status => _status;
  HrPiiStatus get cardStatus => _cardStatus;
  bool get canReadEmployee => _canReadEmployee;
  bool get canReadPii => _canReadPii;
  bool get canChangeFilter =>
      _canReadEmployee && _status != HrPiiStatus.forbidden;
  bool get complete => _complete;
  bool get revealDenied => _revealDenied;
  bool get hasCardOpen => _selectedEmployeeId.isNotEmpty;
  String? get nextCursor => _nextCursor;
  List<HrEmployeeSummary> get items => List<HrEmployeeSummary>.unmodifiable(_items);
  HrEmployeeCardResponse? get card => _card;
  List<String> get historyEntries => List<String>.unmodifiable(_historyEntries);
  List<String> get searchHints => List<String>.unmodifiable(_searchHints);
  String get previewText => _previewText;
  String get errorMessage => _errorMessage;
  String get safeCode => _safeCode;
  String get supportRef => _supportRef;

  void _wipeRevealedAndCard() {
    _selectedEmployeeId = '';
    _cardStatus = HrPiiStatus.idle;
    _revealDenied = false;
    _card = null;
    _historyEntries = const <String>[];
    _searchHints = const <String>[];
    _previewText = '';
  }

  void _wipeAll() {
    _status = HrPiiStatus.idle;
    _canReadEmployee = false;
    _canReadPii = false;
    _complete = false;
    _nextCursor = null;
    _items = const <HrEmployeeSummary>[];
    _errorMessage = '';
    _safeCode = '';
    _supportRef = '';
    _wipeRevealedAndCard();
  }

  void clearOnContextChange({
    required String orgId,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _listReqSeq++;
    _cardReqSeq++;
    _activeOrgId = orgId;
    _activePermissionsVersion = permissionsVersion;
    _activeFilter = '';
    _wipeAll();
  }

  void clearOnRevocation({
    String message = kHrPiiForbiddenMsg,
    String code = '',
    String supportRef = '',
  }) {
    _contextEpoch++;
    _listReqSeq++;
    _cardReqSeq++;
    _activePermissionsVersion = '';
    _wipeAll();
    _status = HrPiiStatus.forbidden;
    _errorMessage = message;
    _safeCode = code;
    _supportRef = supportRef;
  }

  void closeCard() {
    _cardReqSeq++;
    _wipeRevealedAndCard();
  }

  void markUnconfigured() {
    _wipeAll();
    _status = HrPiiStatus.unconfigured;
    _errorMessage = kHrPiiUnconfiguredMsg;
  }

  Future<void> loadEmployees(
    HrPiiCardsDataSource? source, {
    required String orgId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    String filter = '',
    bool loadMore = false,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    final contextChanged = _activeOrgId != orgId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion);
    if (contextChanged) {
      clearOnContextChange(
        orgId: orgId,
        permissionsVersion: permissionsVersion,
      );
    } else if (!loadMore) {
      _activeOrgId = orgId;
      _activePermissionsVersion = permissionsVersion;
    }
    _activeFilter = filter;
    final cursor = loadMore && !contextChanged ? _nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_listReqSeq;
    _status = loadMore ? HrPiiStatus.loadingMore : HrPiiStatus.loading;
    _errorMessage = '';
    _safeCode = '';
    _supportRef = '';
    onChanged();

    try {
      final resp = await source.loadEmployees(
        orgId: orgId,
        filter: filter,
        cursor: cursor,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _listReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      if (resp.orgId != orgId) {
        clearOnRevocation(
          message: 'Ответ относится к другой организации и отклонён.',
          code: 'aifina.auth.permission_denied',
        );
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (!resp.canReadEmployee || !resp.canReadPii) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      _canReadEmployee = true;
      _canReadPii = true;
      final byId = <String, HrEmployeeSummary>{
        if (loadMore && !contextChanged)
          for (final existing in _items) existing.employeeId: existing,
      };
      for (final item in resp.items) {
        if (item.orgId != orgId) continue;
        byId[item.employeeId] = item;
      }
      _items = byId.values.toList(growable: false);
      _complete = resp.complete;
      _nextCursor = resp.nextCursor;
      _status = _items.isEmpty && _complete ? HrPiiStatus.empty : HrPiiStatus.ok;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _listReqSeq ||
          _activeOrgId != orgId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        clearOnRevocation(
          code: _safeProblemCode(e),
          supportRef: _safeSupportRef(e),
        );
        onChanged();
        return;
      }
      _wipeRevealedAndCard();
      _status = HrPiiStatus.error;
      _errorMessage = 'Не удалось загрузить список карточек сотрудников.';
      _safeCode = _safeProblemCode(e);
      _supportRef = _safeSupportRef(e);
      onChanged();
    }
  }

  Future<void> openEmployee(
    HrPiiCardsDataSource? source, {
    required String orgId,
    required String employeeId,
    required String permissionsVersion,
    required VoidCallback onChanged,
    String? revealPurpose,
  }) async {
    if (source == null) {
      markUnconfigured();
      onChanged();
      return;
    }
    if (_activeOrgId != orgId ||
        (_activePermissionsVersion.isNotEmpty &&
            permissionsVersion.isNotEmpty &&
            _activePermissionsVersion != permissionsVersion)) {
      clearOnRevocation(code: 'aifina.auth.permission_denied');
      onChanged();
      return;
    }
    _selectedEmployeeId = employeeId;
    _cardStatus = HrPiiStatus.loading;
    _revealDenied = false;
    _errorMessage = '';
    _safeCode = '';
    _supportRef = '';
    if (revealPurpose == null) {
      _card = null;
      _historyEntries = const <String>[];
      _searchHints = const <String>[];
      _previewText = '';
    }
    onChanged();

    final reqEpoch = _contextEpoch;
    final reqSeq = ++_cardReqSeq;
    try {
      final resp = await source.openEmployeeCard(
        orgId: orgId,
        employeeId: employeeId,
        revealPurpose: revealPurpose,
      );
      if (reqEpoch != _contextEpoch ||
          reqSeq != _cardReqSeq ||
          _activeOrgId != orgId ||
          _selectedEmployeeId != employeeId) {
        return;
      }
      if (resp.orgId != orgId || resp.employeeId != employeeId) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (resp.permissionsVersion.isNotEmpty &&
          _activePermissionsVersion.isNotEmpty &&
          resp.permissionsVersion != _activePermissionsVersion) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      if (!resp.canReadEmployee || !resp.canReadPii) {
        clearOnRevocation(code: 'aifina.auth.permission_denied');
        onChanged();
        return;
      }
      // Never retain plaintext field value when reveal was not explicitly authorized.
      final allowReveal = revealPurpose != null && resp.revealAllowed;
      _revealDenied = revealPurpose != null && !resp.revealAllowed;
      _card = HrEmployeeCardResponse(
        employeeId: resp.employeeId,
        orgId: resp.orgId,
        canReadEmployee: resp.canReadEmployee,
        canReadPii: resp.canReadPii,
        permissionsVersion: resp.permissionsVersion,
        maskedName: resp.maskedName,
        maskedIdentifier: resp.maskedIdentifier,
        revealAllowed: allowReveal,
        revealedFieldLabel: allowReveal ? resp.revealedFieldLabel : '',
        revealedFieldValue: allowReveal ? resp.revealedFieldValue : '',
        historyEntries: allowReveal ? resp.historyEntries : const <String>[],
        searchHints: allowReveal ? resp.searchHints : const <String>[],
        previewText: allowReveal ? resp.previewText : '',
      );
      _historyEntries = List<String>.unmodifiable(
        allowReveal ? resp.historyEntries : const <String>[],
      );
      _searchHints = List<String>.unmodifiable(
        allowReveal ? resp.searchHints : const <String>[],
      );
      _previewText = allowReveal ? resp.previewText : '';
      _cardStatus = HrPiiStatus.ok;
      onChanged();
    } catch (e) {
      if (reqEpoch != _contextEpoch ||
          reqSeq != _cardReqSeq ||
          _activeOrgId != orgId ||
          _selectedEmployeeId != employeeId) {
        return;
      }
      final isAuth = e is ProblemDetails && (e.status == 401 || e.status == 403);
      if (isAuth) {
        // Z215: Wipe card, history, search hints, preview; surface only safe code & ref.
        clearOnRevocation(
          code: _safeProblemCode(e),
          supportRef: _safeSupportRef(e),
        );
        onChanged();
        return;
      }
      _wipeRevealedAndCard();
      _status = HrPiiStatus.error;
      _errorMessage = 'Не удалось открыть карточку сотрудника. Повторите запрос без раскрытия.';
      _safeCode = _safeProblemCode(e);
      _supportRef = _safeSupportRef(e);
      onChanged();
    }
  }
}

final class HrPiiCardsView extends StatelessWidget {
  const HrPiiCardsView({
    super.key,
    required this.controller,
    required this.section,
    required this.rowFocusFor,
    required this.onReload,
    required this.onLoadMore,
    required this.onChangeFilter,
    required this.onOpenEmployee,
    required this.onRevealField,
    required this.onCloseCard,
    required this.onOpenPiiSection,
    required this.onOpenHelp,
    this.onOpenHrOrders,
    this.onOpenTimesheets,
  });

  final HrPiiCardsController controller;
  final String section;
  final FocusNode Function(String employeeId) rowFocusFor;
  final VoidCallback onReload;
  final VoidCallback onLoadMore;
  final VoidCallback onChangeFilter;
  final ValueChanged<HrEmployeeSummary> onOpenEmployee;
  final VoidCallback onRevealField;
  final VoidCallback onCloseCard;
  final VoidCallback onOpenPiiSection;
  final VoidCallback onOpenHelp;
  final VoidCallback? onOpenHrOrders;
  final VoidCallback? onOpenTimesheets;

  @override
  Widget build(BuildContext context) {
    if (section != 'pii_cards') {
      final label = switch (section) {
        'hr_orders' => 'Кадровые документы',
        'timesheets' => 'Табели (только чтение)',
        'payroll_runs' => 'Расчёт зарплаты (только чтение)',
        _ => 'Раздел «Кадры и расчёт»',
      };
      return AfCard(
        key: ValueKey('hr_section_$section'),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          spacing: 8,
          children: [
            Text(label, softWrap: true),
            const Text(kHrPiiReadOnlyNote, softWrap: true),
            if (onOpenHrOrders != null && section != 'hr_orders')
              AfButton(
                key: const ValueKey('hr_go_orders_btn'),
                primary: section == 'payroll_runs',
                onPressed: onOpenHrOrders,
                child: const Text('Перейти к «Кадровые документы»'),
              ),
            if (onOpenTimesheets != null && section != 'timesheets')
              AfButton(
                key: const ValueKey('hr_go_timesheets_btn'),
                onPressed: onOpenTimesheets,
                child: const Text('Перейти к «Табели»'),
              ),
            AfButton(
              key: const ValueKey('hr_go_pii_cards_btn'),
              onPressed: onOpenPiiSection,
              child: const Text('Перейти к «Сотрудники»'),
            ),
          ],
        ),
      );
    }

    final status = controller.status;
    final showItems = status != HrPiiStatus.forbidden && controller.items.isNotEmpty;

    return AfCard(
      key: const ValueKey('hr_pii_cards_view'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Сотрудники (с маскированием)',
            key: ValueKey('hr_pii_heading'),
            softWrap: true,
          ),
          const Text(
            kHrPiiReadOnlyNote,
            key: ValueKey('hr_pii_scope_note'),
            softWrap: true,
          ),
          Text(
            'Допуск: hr.employee.read — ${controller.canReadEmployee ? 'да' : 'нет'}; pii.subject.read — ${controller.canReadPii ? 'да' : 'нет'}',
            key: const ValueKey('hr_pii_abilities'),
            softWrap: true,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('hr_pii_reload_btn'),
                onPressed: onReload,
                child: const Text('Обновить список'),
              ),
              AfButton(
                key: const ValueKey('hr_pii_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (status == HrPiiStatus.unconfigured)
            AfCard(
              key: const ValueKey('hr_pii_unconfigured'),
              child: Text(controller.errorMessage, softWrap: true),
            ),
          if (status == HrPiiStatus.loading || status == HrPiiStatus.loadingMore)
            const Text(
              'Загрузка карточек…',
              key: ValueKey('hr_pii_loading'),
              softWrap: true,
            ),
          if (status == HrPiiStatus.forbidden || status == HrPiiStatus.error)
            AfCard(
              key: const ValueKey('hr_pii_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(controller.errorMessage, softWrap: true),
                  if (controller.safeCode.isNotEmpty)
                    Text('Код ошибки · ${controller.safeCode}', softWrap: true),
                  if (controller.supportRef.isNotEmpty)
                    Text('Код обращения · ${controller.supportRef}', softWrap: true),
                ],
              ),
            ),
          if (status == HrPiiStatus.empty)
            AfCard(
              key: const ValueKey('hr_pii_empty'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    controller.canChangeFilter
                        ? 'Подходящих карточек не найдено.'
                        : kHrEmptyNoAccessMsg,
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('hr_change_filter_btn'),
                    onPressed: controller.canChangeFilter ? onChangeFilter : null,
                    child: const Text(kHrEmptyFilterLabel),
                  ),
                ],
              ),
            ),
          if (showItems)
            Column(
              key: const ValueKey('hr_pii_items'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in controller.items)
                  AfCard(
                    key: ValueKey('hr_employee_row_${item.employeeId}'),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      spacing: 4,
                      children: [
                        Text('${item.maskedLabel} · ${item.departmentLabel}', softWrap: true),
                        Text('Маска · ${item.maskedIdentifier}', softWrap: true),
                        AfButton(
                          key: ValueKey('hr_open_employee_${item.employeeId}'),
                          focusNode: rowFocusFor(item.employeeId),
                          onPressed: () => onOpenEmployee(item),
                          child: const Text('Открыть карточку'),
                        ),
                      ],
                    ),
                  ),
              ],
            ),
          if (controller.nextCursor != null &&
              status != HrPiiStatus.loading &&
              status != HrPiiStatus.loadingMore &&
              status != HrPiiStatus.forbidden)
            AfButton(
              key: const ValueKey('hr_pii_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (controller.hasCardOpen && status != HrPiiStatus.forbidden)
            _employeeCard(),
        ],
      ),
    );
  }

  Widget _employeeCard() {
    final c = controller.card;
    return AfCard(
      key: ValueKey('hr_card_panel_${controller.selectedEmployeeId}'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 6,
        children: [
          Row(
            children: [
              Expanded(
                child: Text(
                  'Карточка сотрудника ${controller.selectedEmployeeId}',
                  key: const ValueKey('hr_card_heading'),
                  softWrap: true,
                ),
              ),
              AfButton(
                key: const ValueKey('hr_card_close_btn'),
                onPressed: onCloseCard,
                child: const Text('Закрыть карточку'),
              ),
            ],
          ),
          if (controller.cardStatus == HrPiiStatus.loading)
            const Text('Загрузка карточки…', softWrap: true),
          if (controller.revealDenied)
            const AfCard(
              key: ValueKey('hr_card_reveal_denied'),
              child: Text(kHrPiiRevealDeniedMsg, softWrap: true),
            ),
          if (c != null) ...[
            Text('Сотрудник · ${c.maskedName}', key: const ValueKey('hr_card_masked_name'), softWrap: true),
            Text('Маска · ${c.maskedIdentifier}', key: const ValueKey('hr_card_masked_id'), softWrap: true),
            AfButton(
              key: const ValueKey('hr_reveal_field_btn'),
              onPressed: onRevealField,
              child: const Text('Раскрыть поле по цели'),
            ),
            if (c.revealAllowed && c.revealedFieldValue.isNotEmpty)
              Text(
                '${c.revealedFieldLabel} · ${c.revealedFieldValue}',
                key: const ValueKey('hr_card_revealed_value'),
                softWrap: true,
              ),
            if (controller.historyEntries.isNotEmpty)
              Text(
                'История · ${controller.historyEntries.join(', ')}',
                key: const ValueKey('hr_card_history'),
                softWrap: true,
              ),
            if (controller.searchHints.isNotEmpty)
              Text(
                'Подсказки · ${controller.searchHints.join(', ')}',
                key: const ValueKey('hr_card_hints'),
                softWrap: true,
              ),
            if (controller.previewText.isNotEmpty)
              Text(
                'Предпросмотр · ${controller.previewText}',
                key: const ValueKey('hr_card_preview'),
                softWrap: true,
              ),
          ],
        ],
      ),
    );
  }
}
