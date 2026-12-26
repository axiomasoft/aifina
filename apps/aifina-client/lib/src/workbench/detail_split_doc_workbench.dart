import 'dart:async';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../cockpit/af_owner_cockpit_view.dart';
import '../grid/grid_edit_session.dart';
import '../transport/aifina_transport.dart';
import 'queue_helpers.dart';
import 'supplier_picker.dart';
import 'unsaved_receipt_form.dart';

export 'queue_helpers.dart'
    show ChiefWorkbenchSessionState, PostAttempt, PostAttemptStatus, postAttemptRequestInstance;

typedef _PostAttemptStatus = PostAttemptStatus;
typedef _PostAttempt = PostAttempt;

sealed class _FailedQueueOp {
  const _FailedQueueOp();
}

final class _FailedOpen extends _FailedQueueOp {
  const _FailedOpen(this.docId, this.label);
  final String docId;
  final String label;
}

final class _FailedRefresh extends _FailedQueueOp {
  const _FailedRefresh();
}

final class _FailedSearch extends _FailedQueueOp {
  const _FailedSearch(this.term);
  final String term;
}

class DetailSplitDocWorkbench extends StatefulWidget {
  const DetailSplitDocWorkbench({
    super.key,
    required this.page,
    required this.api,
    required this.bookmark,
    required this.active,
    this.postTarget,
    this.orgId,
    this.orgTitle = '',
    this.period = '',
    this.initialFilter = '',
    this.preferredDocId,
    this.expectExactDocOnRestore = false,
    this.restoreBaseReloaded = false,
    this.onFilterChange,
    this.knownSentIds = const <String>{},
    this.sessionState,
    this.onSentIdAdded,
    this.onSentIdRemoved,
  });

  final PersonaJson page;
  final PersonaTransport api;
  final bool active;
  final FocusNode? postTarget;
  final ValueChanged<String> bookmark;
  final String? orgId;
  final String orgTitle;
  final String period;
  final String initialFilter;
  final String? preferredDocId;
  final bool expectExactDocOnRestore;
  final bool restoreBaseReloaded;
  final ValueChanged<String>? onFilterChange;
  final Set<String> knownSentIds;
  final ChiefWorkbenchSessionState? sessionState;
  final ValueChanged<String>? onSentIdAdded;
  final ValueChanged<String>? onSentIdRemoved;

  @override
  State<DetailSplitDocWorkbench> createState() => _Workbench();
}

class _Workbench extends State<DetailSplitDocWorkbench> {
  final ChiefWorkbenchSessionState _localSession = ChiefWorkbenchSessionState();
  ChiefWorkbenchSessionState get _session => widget.sessionState ?? _localSession;
  late List<PersonaJson> queue;
  Set<String> get sent => _session.sentIds;
  Map<String, String> get statuses => _session.statuses;
  Map<String, _PostAttempt> get attempts => _session.attempts;
  final host = FocusNode(), date = FocusNode(), number = FocusNode();
  final filterFocus = FocusNode(), detailPaneFocus = FocusNode();
  final _rowFocusNodes = <String, FocusNode>{};
  final _lineFocusById = <String, FocusNode>{};
  final _groupOriginFocusByDoc = <String, FocusNode>{};
  final _filterController = TextEditingController();
  final _tsvController = TextEditingController();
  final _unsavedNumber = TextEditingController();
  final _unsavedDate = TextEditingController();
  final _unsavedCounterparty = TextEditingController();
  final _unsavedSum = TextEditingController();
  final _unsavedNote = TextEditingController();
  final _supplierName = TextEditingController();
  final _supplierFingerprint = TextEditingController();

  List<PersonaJson> get results => _session.results;
  set results(List<PersonaJson> value) => _session.results = value;
  String? get searchedFilter => _session.searchedFilter;
  set searchedFilter(String? value) => _session.searchedFilter = value;
  String get selectedId => _session.selectedId;
  set selectedId(String value) => _session.selectedId = value;
  String get highlightedId => _session.highlightedId;
  set highlightedId(String value) => _session.highlightedId = value;
  bool get inDetailView => _session.inDetailView;
  set inDetailView(bool value) => _session.inDetailView = value;
  String _activeTsvKey = '';
  bool palette = false, lookup = false, chord = false;
  final _focusedLineByDocRev = <String, String>{};
  final _tsvOpenByDocRev = <String, bool>{};
  final _tsvTextByDocRev = <String, String>{};
  final _dirtyDraftIds = <String>{};
  Map<String, Map<String, String>> get _lineErrors => _session.lineErrorsByDoc;
  Map<String, Set<String>> get _retiredKeysByDoc => _session.retiredKeysByDoc;
  Set<String> get _needsFreshAttempt => _session.needsFreshAttempt;
  final _refreshingAttempt = <String>{};
  bool loading = false, hasDraftsArray = false, _queueNeedsBaseRefresh = false;
  bool get unsavedOpen => _session.unsavedOpen;
  set unsavedOpen(bool value) => _session.unsavedOpen = value;
  bool get supplierPickerOpen => _session.supplierPickerOpen;
  set supplierPickerOpen(bool value) => _session.supplierPickerOpen = value;
  SupplierAttemptState get supplierAttempt {
    final raw = _session.supplierAttemptState;
    return raw is SupplierAttemptState ? raw : const SupplierAttemptState();
  }
  set supplierAttempt(SupplierAttemptState value) => _session.supplierAttemptState = value;
  String get _draftInstanceId {
    if (_session.unsavedDraftInstanceId.isEmpty) {
      _session.unsavedDraftInstanceId = _newSupplierPrefixedId('drf');
    }
    return _session.unsavedDraftInstanceId;
  }
  int get _counterpartyFieldVersion => _session.unsavedCounterpartyVersion;
  int supplierEpoch = 0;
  int? queueCount, attentionCount;
  bool? queueEmptyConfirmedFlag, queueComplete, turnoverZero, canCreateDraft;
  String queueAsOf = '', accessRequestNotice = '';
  String section = '', error = '', errorSupportRef = '', missingNotice = '';
  QueueErrorKind errorKind = QueueErrorKind.none;
  _FailedQueueOp? lastFailedOp;
  String get filter => _session.filter;
  set filter(String value) => _session.filter = value;
  UnsavedReceiptDraft get unsavedDraft => _session.unsavedDraft;
  set unsavedDraft(UnsavedReceiptDraft value) => _session.unsavedDraft = value;
  List<QueueRouteState> get historyBack => _session.historyBack;
  List<QueueRouteState> get historyForward => _session.historyForward;
  int searchEpoch = 0, queueEpoch = 0, _orgEpoch = 0;

  PersonaJson get screen => widget.page['screen'] as PersonaJson;
  PersonaJson get schema => (screen['document'] as PersonaJson)['schemaJson'] as PersonaJson;
  List<PersonaJson> get nodes => screenNodes(schema['root'] as PersonaJson).toList();
  bool get canPost => nodes.any((n) => n['id'] == 'posting_toolbar');

  PersonaJson? get _currentDraft {
    if (!inDetailView) return null;
    if (selectedId.isNotEmpty) {
      for (final d in queue) {
        if (d['id'] == selectedId) return d;
      }
    }
    return queue.isEmpty ? null : queue.first;
  }

  FocusNode _rowFocus(String id) => _rowFocusNodes.putIfAbsent(id, FocusNode.new);
  FocusNode _lineFocusNode(String lineId, int lineNo) =>
      _lineFocusById.putIfAbsent(lineId.isNotEmpty ? lineId : '#$lineNo', FocusNode.new);
  FocusNode _groupOriginFocus(String docId) =>
      _groupOriginFocusByDoc.putIfAbsent(docId, FocusNode.new);

  PersonaJson _mutableResourcesOf(PersonaJson d) {
    final existing = d['resources'];
    if (existing is PersonaJson) return existing;
    final created = <String, Object?>{};
    d['resources'] = created;
    return created;
  }

  String _docRevKey(PersonaJson d) => '${d['id']}@${d['revision']}';

  String _focusedLineForDraft(PersonaJson d) {
    final stored = _focusedLineByDocRev[_docRevKey(d)] ?? '';
    if (stored.isEmpty) return '';
    return draftLinesOf(d).any((line) => line['id'] == stored) ? stored : '';
  }

  void _setFocusedLineForDraft(PersonaJson d, String lineId) {
    final k = _docRevKey(d);
    if (lineId.isEmpty) {
      _focusedLineByDocRev.remove(k);
    } else {
      _focusedLineByDocRev[k] = lineId;
    }
  }

  bool _isTsvOpenForDraft(PersonaJson d) => _tsvOpenByDocRev[_docRevKey(d)] ?? false;

  void _setTsvOpenForDraft(PersonaJson d, bool open) {
    final k = _docRevKey(d);
    if (open) {
      _tsvOpenByDocRev[k] = true;
    } else {
      _tsvOpenByDocRev.remove(k);
    }
  }

  void _syncTsvControllerForActiveDraft() {
    if (_activeTsvKey.isNotEmpty) {
      final current = _tsvController.text;
      if (current.isEmpty) {
        _tsvTextByDocRev.remove(_activeTsvKey);
      } else {
        _tsvTextByDocRev[_activeTsvKey] = current;
      }
    }
    final active = _currentDraft;
    final nextKey = active == null ? '' : _docRevKey(active);
    _activeTsvKey = nextKey;
    final nextText = nextKey.isEmpty ? '' : (_tsvTextByDocRev[nextKey] ?? '');
    if (_tsvController.text != nextText) {
      _tsvController.value = TextEditingValue(
        text: nextText,
        selection: TextSelection.collapsed(offset: nextText.length),
      );
    }
  }

  bool _isDefinitiveFieldRejection(
    Object failure, {
    required PersonaJson snapshot,
    required String expectedInstance,
  }) {
    if (failure is! ProblemDetails ||
        failure.status != 422 ||
        failure.code != 'aifina.validation.invalid_payload' ||
        failure.retryable ||
        failure.fieldErrors.isEmpty) {
      return false;
    }
    final instance = failure.instance.trim();
    if (instance.isEmpty || instance != expectedInstance) {
      return false;
    }
    final lineIds = draftLinesOf(snapshot)
        .map((line) => (line['id'] as String?) ?? '')
        .where((id) => id.isNotEmpty)
        .toSet();
    var matchedTarget = false;
    for (final v in failure.fieldErrors) {
      final ptr = v.fieldPointer.trim();
      if (ptr == '/resources') {
        matchedTarget = true;
      } else if (ptr.startsWith('/resources/')) {
        final lineId = ptr.substring('/resources/'.length);
        if (lineId.isEmpty || lineId.contains('/') || !lineIds.contains(lineId)) {
          return false;
        }
        matchedTarget = true;
      } else {
        return false;
      }
    }
    return matchedTarget;
  }

  void _revokeAdmission(String message, {Object? failure}) {
    _session.revokeAdmission();
    if (widget.api is HttpPersonaTransport) {
      (widget.api as HttpPersonaTransport).resetSupplierMatchCapability();
    }
    ++queueEpoch;
    ++searchEpoch;
    loading = false;
    _clearScopedData(clearUnsaved: true, clearNavigation: true);
    lastFailedOp = const _FailedRefresh();
    errorKind = QueueErrorKind.auth;
    errorSupportRef = failure == null ? '' : safeQueueSupportRef(failure);
    error = message;
  }

  bool _isIdempotencyConflict(Object failure) =>
      failure is ProblemDetails &&
      (failure.status == 409 ||
          failure.code.contains('idempotency.payload_mismatch') ||
          failure.code.contains('idempotency.fingerprint_mismatch'));

  Future<bool> _refreshAttemptIdentity(
    String docId, {
    required PersonaJson draft,
  }) async {
    if (!_refreshingAttempt.add(docId)) return false;
    final org = widget.orgId;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final expectedRev = draft['revision'];
    final startEpoch = queueEpoch;
    final retired = _retiredKeysByDoc[docId] ?? const <String>{};
    try {
      final data = await widget.api.load('studio.chief_workbench', '=$docId');
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return false;
      if (!matchesExpectedOrg(data, org)) {
        if (_session.admissionEpoch != startAdmissionEpoch) return false;
        setState(() {
          _revokeAdmission(
            'Контекст компании не совпадает с выбранной областью. Документ закрыт.',
          );
        });
        return false;
      }
      if (queueEpoch != startEpoch || _session.admissionEpoch != startAdmissionEpoch) return false;
      final fresh = extractQueueDrafts(data)
          .where((item) => item['id'] == docId && item['revision'] == expectedRev)
          .firstOrNull;
      if (fresh == null) return false;
      final newCmd = ((fresh['cmdId'] as String?) ?? '').trim();
      final newKey = ((fresh['idempotencyKey'] as String?) ?? '').trim();
      final candidateKey = newKey.isNotEmpty ? newKey : newCmd;
      if (newCmd.isEmpty || candidateKey.isEmpty || retired.contains(candidateKey)) {
        return false;
      }
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          queueEpoch != startEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return false;
      }
      final idx = queue.indexWhere((item) => item['id'] == docId && item['revision'] == expectedRev);
      if (idx < 0) return false;
      setState(() {
        queue[idx] = {...queue[idx], 'cmdId': newCmd, 'idempotencyKey': candidateKey};
        _needsFreshAttempt.remove(docId);
        _session.rejectedDraftsByDoc.remove(docId);
      });
      return true;
    } catch (e) {
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return false;
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return false;
        setState(() {
          _revokeAdmission(describeQueueError(e), failure: e);
        });
      }
      return false;
    } finally {
      _refreshingAttempt.remove(docId);
    }
  }

  MoneyDto? _sumLineAmounts(List<PersonaJson> lines) {
    if (lines.isEmpty) return null;
    BigInt sum = BigInt.zero;
    String? currency;
    for (final line in lines) {
      final raw = line['amount'];
      if (raw is! PersonaJson) return null;
      final dto = MoneyDto.fromJson(raw);
      if (currency == null) {
        currency = dto.currency;
      } else if (currency != dto.currency) {
        return null;
      }
      final parsed = BigInt.tryParse(dto.minorString);
      if (parsed == null) return null;
      sum += parsed;
    }
    if (currency == null) return null;
    try {
      return MoneyDto.fromJson({'minor': sum.toString(), 'currency': currency});
    } on FormatException {
      return null;
    }
  }

  Map<String, String> _extractLineFieldErrors(Object failure) {
    final out = <String, String>{};
    if (failure is! ProblemDetails) return out;
    for (final v in failure.fieldErrors) {
      final ptr = v.fieldPointer.trim();
      if (ptr.startsWith('/resources/')) {
        final lineId = ptr.substring('/resources/'.length);
        if (lineId.isNotEmpty && !lineId.contains('/')) {
          out[lineId] = v.message.trim().isNotEmpty ? v.message.trim() : 'Ошибка склада';
        }
      }
    }
    return out;
  }

  String _warehouseErrorForLine(
    String docId,
    PersonaJson line,
    PersonaJson resources,
    bool anyLineHasWarehouse,
  ) {
    final lineId = (line['id'] as String?) ?? '';
    final serverErr = _lineErrors[docId]?[lineId];
    if (serverErr != null && serverErr.isNotEmpty) return serverErr;
    final entry = resources[lineId];
    if (entry is PersonaJson) {
      final wh = entry['warehouseId'];
      if (wh is! String || wh.trim().isEmpty) return 'Не указан склад';
      final sku = entry['itemVariantId'];
      if (sku is! String || sku.trim().isEmpty) return 'Не указан товар';
      return '';
    }
    if (anyLineHasWarehouse) return 'Не указан склад';
    return '';
  }

  void _applyDimensionTsv(PersonaJson d) {
    final docId = d['id'] as String;
    final lines = draftLinesOf(d);
    final byId = <String, (int, PersonaJson)>{
      for (var i = 0; i < lines.length; i++)
        if (lines[i]['id'] case final String lid) lid: (lineNumberOf(lines[i], i), lines[i]),
    };
    final raw = _tsvController.text.trim();
    if (raw.isEmpty) {
      setState(() {
        error = 'Вставьте строки TSV в формате lineId\\twarehouseId\\titemVariantId.';
        errorKind = QueueErrorKind.other;
      });
      return;
    }
    final updates = <String, PersonaJson>{};
    final rowErrors = <String, String>{};
    String? focusLineId;
    int focusLineNo = 0;
    for (final rawLine in raw.split(RegExp(r'\r?\n'))) {
      final trimmed = rawLine.trim();
      if (trimmed.isEmpty) continue;
      final cols = rawLine.split('\t');
      if (cols.length < 3) {
        final maybeId = cols.first.trim();
        if (byId.containsKey(maybeId)) {
          rowErrors[maybeId] = 'Ожидаются 3 колонки TSV: строка, склад, товар';
          focusLineId ??= maybeId;
          focusLineNo = byId[maybeId]!.$1;
        } else {
          setState(() {
            error = 'Неверный формат TSV: ожидаются 3 колонки (lineId\\twarehouseId\\titemVariantId).';
            errorKind = QueueErrorKind.other;
          });
          return;
        }
        continue;
      }
      final lineId = cols[0].trim();
      final warehouseId = cols[1].trim();
      final itemVariantId = cols[2].trim();
      final matched = byId[lineId];
      if (matched == null) {
        setState(() {
          error = 'Неизвестный ключ строки в TSV: $lineId';
          errorKind = QueueErrorKind.other;
        });
        return;
      }
      if (warehouseId.isEmpty) {
        rowErrors[lineId] = 'Не указан склад';
        focusLineId ??= lineId;
        focusLineNo = matched.$1;
        continue;
      }
      if (itemVariantId.isEmpty) {
        rowErrors[lineId] = 'Не указан товар';
        focusLineId ??= lineId;
        focusLineNo = matched.$1;
        continue;
      }
      updates[lineId] = {
        'scopeKind': 'STOCK_SKU',
        'warehouseId': warehouseId,
        'itemVariantId': itemVariantId,
      };
    }
    setState(() {
      if (rowErrors.isNotEmpty) {
        final map = _lineErrors.putIfAbsent(docId, () => <String, String>{});
        map.addAll(rowErrors);
        error = 'Исправьте ошибки склада в указанных строках TSV.';
        errorKind = QueueErrorKind.other;
        _setFocusedLineForDraft(d, focusLineId ?? '');
        return;
      }
      final res = _mutableResourcesOf(d);
      for (final entry in updates.entries) {
        res[entry.key] = entry.value;
        _lineErrors[docId]?.remove(entry.key);
      }
      if (updates.isNotEmpty) _dirtyDraftIds.add(docId);
      if (_lineErrors[docId]?.isEmpty ?? false) _lineErrors.remove(docId);
      if (errorKind == QueueErrorKind.other) error = '';
      errorKind = QueueErrorKind.none;
    });
    if (focusLineId != null) {
      final targetId = focusLineId;
      final targetNo = focusLineNo;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || !inDetailView || selectedId != docId) return;
        _lineFocusNode(targetId, targetNo).requestFocus();
      });
    }
  }

  void _syncMeta(PersonaJson payload) {
    hasDraftsArray = payload['drafts'] is List<Object?>;
    queueCount = parseOptionalCount(payload['queueCount']);
    attentionCount = parseOptionalCount(payload['attentionCount']);
    final rawEmpty = payload['queueEmptyConfirmed'];
    queueEmptyConfirmedFlag = rawEmpty is bool ? rawEmpty : null;
    final rawComplete = payload['queueComplete'];
    queueComplete = rawComplete is bool ? rawComplete : null;
    final rawZero = payload['turnoverZero'];
    turnoverZero = rawZero is bool ? rawZero : null;
    final rawCreate = payload['canCreateDraft'];
    canCreateDraft = rawCreate is bool ? rawCreate : null;
    queueAsOf = '';
    for (final k in const ['asOf', 'updatedAt', 'freshness']) {
      final v = payload[k];
      if (v is String && v.trim().isNotEmpty) {
        queueAsOf = v.trim();
        break;
      }
    }
  }

  int get _blockingAttemptsCount => attempts.values
      .where((a) => a.status == _PostAttemptStatus.pending || a.status == _PostAttemptStatus.uncertain)
      .length;

  void _requestAccess({
    String? supportRef,
    String ability = 'doc.primary.draft / doc.primary.read',
  }) {
    final effectiveRef = (supportRef ?? errorSupportRef).trim();
    final ref = effectiveRef.isNotEmpty ? ' · Код обращения · $effectiveRef' : '';
    setState(() {
      accessRequestNotice =
          'Запрос на доступ зафиксирован локально без смены роли$ref. '
          'Обратитесь к администратору для выдачи права $ability.';
    });
  }

  void _resetSupplierState() {
    ++supplierEpoch;
    supplierPickerOpen = false;
    supplierAttempt = const SupplierAttemptState();
    _supplierName.clear();
    _supplierFingerprint.clear();
  }

  void _resetUnsavedControllers() {
    _unsavedNumber.clear();
    _unsavedDate.clear();
    _unsavedCounterparty.clear();
    _unsavedSum.clear();
    _unsavedNote.clear();
    unsavedDraft = const UnsavedReceiptDraft();
    _session.unsavedDraftInstanceId = _newSupplierPrefixedId('drf');
    _session.unsavedCounterpartyVersion++;
  }

  void _clearScopedData({
    required bool clearUnsaved,
    bool clearRetired = false,
    bool clearNavigation = false,
  }) {
    queue = <PersonaJson>[];
    results = <PersonaJson>[];
    searchedFilter = null;
    selectedId = '';
    highlightedId = '';
    if (clearNavigation) {
      filter = '';
      _filterController.clear();
      historyBack.clear();
      historyForward.clear();
    }
    _activeTsvKey = '';
    _focusedLineByDocRev.clear();
    _tsvOpenByDocRev.clear();
    _tsvTextByDocRev.clear();
    _tsvController.clear();
    _lineErrors.clear();
    _dirtyDraftIds.clear();
    inDetailView = false;
    missingNotice = '';
    palette = false;
    lookup = false;
    chord = false;
    hasDraftsArray = false;
    _queueNeedsBaseRefresh = false;
    queueCount = null;
    attentionCount = null;
    queueEmptyConfirmedFlag = null;
    queueComplete = null;
    turnoverZero = null;
    canCreateDraft = null;
    queueAsOf = '';
    if (clearRetired) {
      _retiredKeysByDoc.clear();
      _needsFreshAttempt.clear();
      _refreshingAttempt.clear();
    }
    if (clearUnsaved) {
      unsavedOpen = false;
      _resetUnsavedControllers();
      _resetSupplierState();
    }
  }

  String? _pendingRestoreMissingDocId;
  bool _pendingRestoreReloadBase = false;

  void _hydrateFromPage(PersonaJson page, {required List<PersonaJson> previous}) {
    if (!matchesExpectedOrg(page, widget.orgId)) {
      _revokeAdmission(
        'Контекст компании не совпадает с выбранной областью. Документы не открыты.',
      );
      return;
    }
    _syncMeta(page);
    queue = extractQueueDrafts(page).where((d) {
      final id = d['id'];
      if (id is String && (sent.contains(id) || _session.postedIds.contains(id))) return false;
      if (id is String && attempts.containsKey(id)) return false;
      return widget.orgId == null || widget.orgId!.isEmpty || d['orgId'] == null || d['orgId'] == widget.orgId;
    }).map((d) {
      final id = d['id'];
      final saved = previous
          .where((v) => v['id'] == d['id'] && v['orgId'] == d['orgId'] && v['revision'] == d['revision'])
          .firstOrNull;
      final recovered = saved ??
          (id is String ? _session.rejectedDraftsByDoc[id] : null);
      if (recovered != null &&
          recovered['orgId'] == d['orgId'] &&
          recovered['revision'] == d['revision']) {
        return mergeDraftResources(cloneWorkbenchJson(d), cloneWorkbenchJson(recovered));
      }
      return cloneWorkbenchJson(d);
    }).toList();
    _pendingRestoreMissingDocId = null;
    _pendingRestoreReloadBase = false;
    final preferred = widget.preferredDocId?.trim() ?? '';
    if (preferred.isNotEmpty) {
      final target = queue.where((d) => d['id'] == preferred).firstOrNull;
      if (target != null) {
        selectedId = target['id'] as String;
        highlightedId = selectedId;
        inDetailView = true;
        unsavedOpen = false;
        missingNotice = '';
      } else {
        selectedId = '';
        highlightedId = '';
        inDetailView = false;
        unsavedOpen = false;
        if (widget.expectExactDocOnRestore) {
          final activeFilter = filter.trim();
          missingNotice =
              'Документ $preferred больше не найден в очереди. '
              'Показаны оставшиеся задачи${activeFilter.isNotEmpty ? ' по текущему фильтру' : ''}.';
          _pendingRestoreMissingDocId = preferred;
          _pendingRestoreReloadBase = queue.isEmpty && !widget.restoreBaseReloaded;
          if (_pendingRestoreReloadBase) {
            _queueNeedsBaseRefresh = true;
          }
        }
      }
    } else if (queue.isNotEmpty) {
      final stayingInList =
          !inDetailView && selectedId.isEmpty && (filter.trim().isNotEmpty || searchedFilter != null);
      if (stayingInList) {
        unsavedOpen = false;
      } else {
        final keep = queue.where((d) => d['id'] == selectedId).firstOrNull;
        selectedId = (keep ?? queue.first)['id'] as String;
        if (highlightedId.isEmpty) highlightedId = selectedId;
        inDetailView = true;
        unsavedOpen = false;
      }
    } else {
      selectedId = '';
      inDetailView = false;
    }
    _syncTsvControllerForActiveDraft();
  }

  void _scheduleMissingRestoreReloadIfNeeded() {
    final missingId = _pendingRestoreMissingDocId;
    if (missingId == null) return;
    final reloadBase = _pendingRestoreReloadBase;
    _pendingRestoreMissingDocId = null;
    _pendingRestoreReloadBase = false;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      unawaited(_handleMissingPreferredDoc(missingId, reloadBase: reloadBase));
    });
  }

  Future<void> _handleMissingPreferredDoc(String docId, {required bool reloadBase}) async {
    final epoch = ++queueEpoch;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final org = widget.orgId;
    widget.bookmark('');
    try {
      if (reloadBase) {
        final reloaded = await widget.api.load('studio.chief_workbench', '');
        if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
        if (!matchesExpectedOrg(reloaded, org)) {
          if (_session.admissionEpoch != startAdmissionEpoch) return;
          setState(() {
            _revokeAdmission(
              'Контекст компании не совпадает с выбранной областью. Очередь очищена.',
            );
          });
          return;
        }
        if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
        final baseIncoming = extractQueueDrafts(reloaded)
            .where((d) => d['id'] != docId && !sent.contains(d['id']) && !attempts.containsKey(d['id']))
            .toList();
        setState(() {
          _syncMeta(reloaded);
          queue = baseIncoming;
          _queueNeedsBaseRefresh = false;
        });
      }
      final activeFilter = filter.trim();
      if (activeFilter.isNotEmpty) {
        final sEpoch = ++searchEpoch;
        final refreshed = await widget.api.load('studio.palette', filter);
        if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
        if (!matchesExpectedOrg(refreshed, org)) {
          if (_session.admissionEpoch != startAdmissionEpoch) return;
          setState(() {
            _revokeAdmission(
              'Контекст компании не совпадает с выбранной областью. Поиск очищен.',
            );
          });
          return;
        }
        if (epoch != queueEpoch ||
            sEpoch != searchEpoch ||
            _session.admissionEpoch != startAdmissionEpoch) {
          return;
        }
        setState(() {
          results = (refreshed['items'] as List<Object?>? ?? const <Object?>[])
              .whereType<PersonaJson>()
              .toList();
          searchedFilter = activeFilter;
        });
      }
    } catch (e) {
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() => _handleReadError(e, const _FailedRefresh()));
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() => _handleReadError(e, const _FailedRefresh()));
    }
  }

  void _syncUnsavedControllersFromSession() {
    final draft = _session.unsavedDraft;
    if (_unsavedNumber.text != draft.number) _unsavedNumber.text = draft.number;
    if (_unsavedDate.text != draft.date) _unsavedDate.text = draft.date;
    if (_unsavedCounterparty.text != draft.counterparty) {
      _unsavedCounterparty.text = draft.counterparty;
    }
    if (_unsavedSum.text != draft.sumText) _unsavedSum.text = draft.sumText;
    if (_unsavedNote.text != draft.note) _unsavedNote.text = draft.note;
    final sup = supplierAttempt;
    if (_supplierName.text != sup.searchName) _supplierName.text = sup.searchName;
    if (_supplierFingerprint.text != sup.dedupFingerprint) {
      _supplierFingerprint.text = sup.dedupFingerprint;
    }
  }

  @override
  void initState() {
    super.initState();
    sent.addAll(widget.knownSentIds);
    if (widget.initialFilter.isNotEmpty) {
      filter = widget.initialFilter;
    }
    _filterController.text = filter;
    _syncUnsavedControllersFromSession();
    queue = <PersonaJson>[];
    _hydrateFromPage(widget.page, previous: const <PersonaJson>[]);
    _scheduleMissingRestoreReloadIfNeeded();
  }

  @override
  void didUpdateWidget(DetailSplitDocWorkbench oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.orgId != oldWidget.orgId) {
      ++_orgEpoch;
      ++queueEpoch;
      ++searchEpoch;
      _session.clear();
      statuses.clear();
      attempts.clear();
      historyBack.clear();
      historyForward.clear();
      filter = widget.initialFilter;
      _filterController.text = filter;
      error = '';
      errorSupportRef = '';
      errorKind = QueueErrorKind.none;
      accessRequestNotice = '';
      lastFailedOp = null;
      loading = false;
      _clearScopedData(clearUnsaved: true, clearRetired: true, clearNavigation: true);
      _hydrateFromPage(widget.page, previous: const <PersonaJson>[]);
      _scheduleMissingRestoreReloadIfNeeded();
      return;
    }
    if (widget.initialFilter != oldWidget.initialFilter && widget.initialFilter != filter) {
      filter = widget.initialFilter;
      _filterController.text = filter;
    }
    if (widget.page == oldWidget.page &&
        widget.preferredDocId == oldWidget.preferredDocId &&
        widget.expectExactDocOnRestore == oldWidget.expectExactDocOnRestore) {
      return;
    }
    ++queueEpoch;
    final previous = queue;
    error = '';
    errorSupportRef = '';
    errorKind = QueueErrorKind.none;
    lastFailedOp = null;
    loading = false;
    palette = false;
    lookup = false;
    chord = false;
    _hydrateFromPage(widget.page, previous: previous);
    _scheduleMissingRestoreReloadIfNeeded();
  }

  @override
  void dispose() {
    ++_orgEpoch;
    ++queueEpoch;
    ++searchEpoch;
    ++supplierEpoch;
    host.dispose();
    date.dispose();
    number.dispose();
    filterFocus.dispose();
    detailPaneFocus.dispose();
    for (final n in _rowFocusNodes.values) {
      n.dispose();
    }
    for (final n in _lineFocusById.values) {
      n.dispose();
    }
    for (final n in _groupOriginFocusByDoc.values) {
      n.dispose();
    }
    _filterController.dispose();
    _tsvController.dispose();
    _unsavedNumber.dispose();
    _unsavedDate.dispose();
    _unsavedCounterparty.dispose();
    _unsavedSum.dispose();
    _unsavedNote.dispose();
    _supplierName.dispose();
    _supplierFingerprint.dispose();
    super.dispose();
  }

  String _newSupplierPrefixedId(String prefix) {
    final base = operationId();
    final ulidPart = base.startsWith('cmd_') ? base.substring(4) : base;
    return '${prefix}_$ulidPart';
  }

  SupplierPartyApi? get _supplierApi {
    final api = widget.api;
    return api is SupplierPartyApi ? api as SupplierPartyApi : null;
  }

  String? get _supplierDisabledReason =>
      _supplierApi == null ? null : supplierMatchingUnavailableReason(widget.api, page: widget.page);

  void _openSupplierPicker() {
    if (_supplierDisabledReason != null) return;
    setState(() {
      supplierPickerOpen = true;
      if (!supplierAttempt.hasPendingOrUncertain &&
          supplierAttempt.searchName.isEmpty &&
          unsavedDraft.counterparty.trim().isNotEmpty) {
        final seed = unsavedDraft.counterparty.trim();
        _supplierName.text = seed;
        supplierAttempt = supplierAttempt.copyWith(searchName: seed);
      }
    });
  }

  void _applySupplierToDraft(String partyId, String partyName) {
    _unsavedCounterparty.text = partyName;
    unsavedDraft = unsavedDraft.copyWith(
      counterparty: partyName,
      partyId: partyId,
    );
    _session.unsavedCounterpartyVersion++;
  }

  void _finishCommittedSupplier(
    SupplierAttemptState origin,
    String partyId,
    String partyName,
  ) {
    final draftMatches =
        origin.boundDraftInstanceId.isEmpty || _draftInstanceId == origin.boundDraftInstanceId;
    final fieldUnchanged =
        _counterpartyFieldVersion == origin.boundFieldVersion &&
        unsavedDraft.counterparty == origin.boundCounterparty &&
        unsavedDraft.partyId == origin.boundPartyId;
    if (draftMatches && fieldUnchanged) {
      _applySupplierToDraft(partyId, partyName);
      supplierAttempt = origin.copyWith(
        status: SupplierAttemptStatus.committed,
        clearFrozen: true,
        selectedPartyId: partyId,
        selectedPartyName: partyName,
        candidates: const <SupplierMatchCandidate>[],
        reconciling: false,
        reconcileOutcome: 'committed_exact',
        resultPendingSelection: false,
        errorMessage: '',
        note: 'Поставщик подтверждён и подставлен в текущий документ.',
      );
      supplierPickerOpen = false;
    } else {
      // C03: Never overwrite a draft that was reset or manually edited while awaiting reply.
      supplierAttempt = origin.copyWith(
        status: SupplierAttemptStatus.committed,
        clearFrozen: true,
        selectedPartyId: partyId,
        selectedPartyName: partyName,
        candidates: <SupplierMatchCandidate>[
          SupplierMatchCandidate(
            partyId: partyId,
            name: partyName,
            matchReason: 'committed_attempt',
          ),
        ],
        reconciling: false,
        reconcileOutcome: 'committed_exact',
        resultPendingSelection: true,
        errorMessage: '',
        note: 'Поставщик зарегистрирован ($partyId), но поле документа было изменено. Выберите карточку явно, чтобы подставить её.',
      );
    }
  }

  Future<void> _matchSupplier() async {
    final api = _supplierApi;
    if (api == null ||
        _supplierDisabledReason != null ||
        supplierAttempt.isBusy ||
        supplierAttempt.hasPendingOrUncertain) {
      return;
    }
    final epoch = ++supplierEpoch;
    final org = widget.orgId;
    final name = supplierAttempt.searchName.trim();
    final fp = supplierAttempt.dedupFingerprint.trim();
    setState(() {
      supplierAttempt = supplierAttempt.copyWith(
        status: SupplierAttemptStatus.matching,
        errorMessage: '',
        supportRef: '',
        note: '',
        matchUnsupported: false,
        resultPendingSelection: false,
      );
    });
    try {
      final resp = await api.upsertSupplierParty(
        {
          if (org != null && org.isNotEmpty) 'orgId': org,
          'kind': 'org',
          if (name.isNotEmpty) 'name': name,
          if (fp.isNotEmpty) 'dedupFingerprint': fp,
          'matchOnly': true,
        },
        idempotencyKey: _newSupplierPrefixedId('idem_pm'),
      );
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      final candidates = parseSupplierMatchResponseStrict(resp);
      setState(() {
        supplierAttempt = supplierAttempt.copyWith(
          status: SupplierAttemptStatus.idle,
          candidates: candidates,
          matchUnsupported: false,
          note: candidates.isEmpty
              ? 'Совпадений не найдено. Можно создать нового поставщика.'
              : '',
        );
      });
    } catch (e) {
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      _handleSupplierError(e, wasWrite: false);
    }
  }

  Future<void> _registerSupplier({
    bool confirmCreate = false,
    bool reuseAttemptKey = false,
  }) async {
    final api = _supplierApi;
    if (api == null || _supplierDisabledReason != null) return;
    if (!reuseAttemptKey && supplierAttempt.hasPendingOrUncertain) return;
    if (reuseAttemptKey && !supplierAttempt.canRetrySameKey) return;
    if (supplierAttempt.isBusy) return;
    final prior = supplierAttempt;
    final name = prior.searchName.trim();
    final fp = prior.dedupFingerprint.trim();
    if (!reuseAttemptKey && name.isEmpty) return;

    final epoch = ++supplierEpoch;
    final org = widget.orgId;
    final String key;
    final String attemptedPartyId;
    final PersonaJson payload;
    final String boundDraftId;
    final int boundFieldVersion;
    final String boundCounterparty;
    final String boundPartyId;
    if (reuseAttemptKey && prior.frozenPayload != null) {
      // C02: Replay the exact frozen command body and Idempotency-Key (keeps confirmCreate/partyId).
      key = prior.attemptKey;
      attemptedPartyId = prior.attemptedPartyId;
      payload = PersonaJson.unmodifiable(prior.frozenPayload!);
      boundDraftId = prior.boundDraftInstanceId;
      boundFieldVersion = prior.boundFieldVersion;
      boundCounterparty = prior.boundCounterparty;
      boundPartyId = prior.boundPartyId;
    } else {
      key = _newSupplierPrefixedId('idem_pty');
      attemptedPartyId = _newSupplierPrefixedId('pty');
      payload = PersonaJson.unmodifiable({
        if (org != null && org.isNotEmpty) 'orgId': org,
        'partyId': attemptedPartyId,
        'kind': 'org',
        'name': name,
        if (fp.isNotEmpty) 'dedupFingerprint': fp,
        'checkDuplicates': true,
        if (confirmCreate) 'confirmCreate': true,
      });
      boundDraftId = _draftInstanceId;
      boundFieldVersion = _counterpartyFieldVersion;
      boundCounterparty = unsavedDraft.counterparty;
      boundPartyId = unsavedDraft.partyId;
    }
    final sentAttempt = prior.copyWith(
      status: SupplierAttemptStatus.registering,
      attemptKey: key,
      attemptedPartyId: attemptedPartyId,
      frozenPayload: payload,
      boundDraftInstanceId: boundDraftId,
      boundFieldVersion: boundFieldVersion,
      boundCounterparty: boundCounterparty,
      boundPartyId: boundPartyId,
      errorMessage: '',
      supportRef: '',
      note: '',
      reconciling: false,
      reconcileOutcome: '',
      resultPendingSelection: false,
    );
    setState(() {
      supplierAttempt = sentAttempt;
    });
    try {
      final resp = await api.upsertSupplierParty(
        payload,
        idempotencyKey: key,
      );
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      final rawData = resp['data'];
      final data = rawData is PersonaJson ? rawData : resp;
      final partyId = data['partyId'] is String ? data['partyId'] as String : '';
      final fallbackName = payload['name'] is String ? payload['name'] as String : name;
      final partyName = data['name'] is String && (data['name'] as String).isNotEmpty
          ? data['name'] as String
          : fallbackName;
      setState(() {
        if (partyId.isNotEmpty) {
          _finishCommittedSupplier(sentAttempt, partyId, partyName);
        } else {
          supplierAttempt = sentAttempt.copyWith(
            status: SupplierAttemptStatus.uncertain,
            note: 'Неполная квитанция — повтор не выполнялся. Нажмите «Сверить попытку».',
          );
        }
      });
    } catch (e) {
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      _handleSupplierError(e, wasWrite: true);
    }
  }

  Future<void> _reconcileSupplierAttempt() async {
    final api = _supplierApi;
    if (api == null ||
        _supplierDisabledReason != null ||
        supplierAttempt.status != SupplierAttemptStatus.uncertain ||
        supplierAttempt.reconciling) {
      return;
    }
    final origin = supplierAttempt;
    final epoch = ++supplierEpoch;
    final org = widget.orgId;
    setState(() {
      supplierAttempt = origin.copyWith(reconciling: true, errorMessage: '');
    });
    try {
      // C02 Step 1: Prefer read-only B38 action-result receipt bound to the exact attemptKey.
      if (widget.api is ActionResultApi) {
        try {
          final ar = await (widget.api as ActionResultApi).readActionResult(
            origin.attemptKey,
            commandKey: 'org.party.upsert',
          );
          if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
          final rawData = ar['data'];
          final data = rawData is PersonaJson ? rawData : ar;
          final arOrg = data['orgId'];
          if (arOrg is String && arOrg.isNotEmpty && org != null && org.isNotEmpty && arOrg != org) {
            setState(() {
              _revokeAdmission('Ответ сверки относится к другой компании.');
            });
            return;
          }
          final result = data['result'];
          final matchedKey = data['attemptKey'];
          if (matchedKey == origin.attemptKey &&
              (result == 'completed' || result == 'committed' || result == 'accepted' || result == 'reserved')) {
            final objId = data['objectId'] is String && (data['objectId'] as String).isNotEmpty
                ? data['objectId'] as String
                : origin.attemptedPartyId;
            if (objId.isNotEmpty) {
              final partyName = origin.frozenPayload?['name'] is String
                  ? origin.frozenPayload!['name'] as String
                  : origin.searchName;
              setState(() {
                _finishCommittedSupplier(origin, objId, partyName);
              });
              return;
            }
          } else if (matchedKey == origin.attemptKey &&
              (result == 'unknown_outcome' || result == 'queued')) {
            setState(() {
              supplierAttempt = origin.copyWith(
                reconciling: false,
                reconcileOutcome: 'pending',
                note: 'Исход операции ещё не подтверждён сервером — повторная запись заблокирована.',
              );
            });
            return;
          }
        } catch (e) {
          if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
          if (classifyQueueError(e) == QueueErrorKind.auth) {
            setState(() {
              _revokeAdmission(describeQueueError(e), failure: e);
            });
            return;
          }
          // Fall through to strict matchOnly only when action-result is absent/unavailable (404/501).
        }
      }

      // C02 Step 2: Strict matchOnly bound to attemptedPartyId / dedupFingerprint.
      // Never treat another employee's same-name card as proof that our attempt committed.
      final fp = origin.dedupFingerprint.trim();
      final resp = await api.upsertSupplierParty(
        {
          if (org != null && org.isNotEmpty) 'orgId': org,
          if (origin.attemptedPartyId.isNotEmpty) 'partyId': origin.attemptedPartyId,
          'kind': 'org',
          if (fp.isNotEmpty) 'dedupFingerprint': fp,
          'matchOnly': true,
        },
        idempotencyKey: _newSupplierPrefixedId('idem_rec'),
      );
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      final candidates = parseSupplierMatchResponseStrict(resp);
      final exactOwn = candidates.where(
        (c) => origin.attemptedPartyId.isNotEmpty && c.partyId == origin.attemptedPartyId,
      );
      final exactFpOther = candidates.where(
        (c) =>
            c.matchReason == 'dedup_fingerprint' &&
            (origin.attemptedPartyId.isEmpty || c.partyId != origin.attemptedPartyId),
      );
      setState(() {
        if (exactOwn.isNotEmpty) {
          final own = exactOwn.first;
          _finishCommittedSupplier(origin, own.partyId, own.name);
        } else if (exactFpOther.isNotEmpty) {
          supplierAttempt = origin.copyWith(
            status: SupplierAttemptStatus.duplicateDetected,
            clearFrozen: true,
            candidates: exactFpOther.toList(growable: false),
            reconciling: false,
            reconcileOutcome: 'foreign_duplicate',
            note: 'Другой сотрудник уже зарегистрировал поставщика с этим уникальным ключом — выберите подтверждённую карточку без повторной записи.',
          );
        } else if (candidates.isNotEmpty) {
          supplierAttempt = origin.copyWith(
            status: SupplierAttemptStatus.uncertain,
            candidates: candidates,
            reconciling: false,
            reconcileOutcome: 'same_name_other',
            note: 'Найдены похожие карточки с другими ID. Исход вашей попытки не подтверждён — выберите существующую карточку либо повторите с тем же ключом.',
          );
        } else {
          supplierAttempt = origin.copyWith(
            reconciling: false,
            reconcileOutcome: 'not_found',
            note: 'Поставщик ещё не найден — можно повторить с тем же ключом операции.',
          );
        }
      });
    } catch (e) {
      if (!mounted || epoch != supplierEpoch || widget.orgId != org) return;
      final kind = classifyQueueError(e);
      final ref = safeQueueSupportRef(e);
      setState(() {
        if (kind == QueueErrorKind.auth) {
          _revokeAdmission(describeQueueError(e), failure: e);
        } else if (isSupplierMatchUnsupported(e)) {
          supplierAttempt = origin.copyWith(
            reconciling: false,
            reconcileOutcome: 'error',
            matchUnsupported: true,
            supportRef: ref.isNotEmpty ? ref : origin.supportRef,
            errorMessage: 'Сервер не поддерживает безопасную сверку поставщика (matchOnly). Повторная запись не выполнялась.',
            note: 'Сверка недоступна на текущей версии сервера — сохраните ключ операции.',
          );
        } else {
          supplierAttempt = origin.copyWith(
            reconciling: false,
            reconcileOutcome: 'error',
            supportRef: ref.isNotEmpty ? ref : origin.supportRef,
            note: 'Сверка не завершена — повторная запись не выполнялась.',
          );
        }
      });
    }
  }

  void _handleSupplierError(Object failure, {required bool wasWrite}) {
    final kind = classifyQueueError(failure);
    final ref = safeQueueSupportRef(failure);
    setState(() {
      if (isSupplierDuplicateDetected(failure) && failure is ProblemDetails) {
        final candidates = parseSupplierCandidatesFromProblem(failure);
        supplierAttempt = supplierAttempt.copyWith(
          status: SupplierAttemptStatus.duplicateDetected,
          clearFrozen: true,
          candidates: candidates,
          supportRef: ref,
          errorMessage: '',
        );
      } else if (isSupplierDuplicateCandidate(failure) && failure is ProblemDetails) {
        final candidates = parseSupplierCandidatesFromProblem(failure);
        supplierAttempt = supplierAttempt.copyWith(
          status: SupplierAttemptStatus.duplicateCandidate,
          clearFrozen: true,
          candidates: candidates,
          supportRef: ref,
          errorMessage: '',
        );
      } else if (isSupplierMatchUnsupported(failure)) {
        supplierAttempt = supplierAttempt.copyWith(
          status: wasWrite ? SupplierAttemptStatus.uncertain : SupplierAttemptStatus.failed,
          matchUnsupported: true,
          supportRef: ref,
          errorMessage: 'Сервер не подтвердил поддержку безопасного поиска поставщиков (matchOnly).',
          note: '',
        );
      } else if (kind == QueueErrorKind.auth) {
        _revokeAdmission(describeQueueError(failure), failure: failure);
      } else if (wasWrite &&
          (kind == QueueErrorKind.network ||
              kind == QueueErrorKind.delayed ||
              kind == QueueErrorKind.server)) {
        supplierAttempt = supplierAttempt.copyWith(
          status: SupplierAttemptStatus.uncertain,
          supportRef: ref,
          errorMessage: '',
          note: 'Связь прервана — повторная запись не выполнялась. Сверьте попытку.',
        );
      } else {
        supplierAttempt = supplierAttempt.copyWith(
          status: SupplierAttemptStatus.failed,
          clearFrozen: !wasWrite,
          supportRef: ref,
          errorMessage: describeQueueError(failure),
        );
      }
    });
  }

  void _handleReadError(Object failure, _FailedQueueOp op) {
    final kind = classifyQueueError(failure);
    if (kind == QueueErrorKind.auth) {
      _revokeAdmission(describeQueueError(failure), failure: failure);
      return;
    }
    errorKind = kind;
    errorSupportRef = safeQueueSupportRef(failure);
    error = describeQueueError(failure);
    lastFailedOp = op;
  }

  Future<void> search(String q, {bool syncRoute = true, bool showList = false}) async {
    filter = q;
    if (_filterController.text != q) _filterController.text = q;
    if (syncRoute) widget.onFilterChange?.call(q);
    final epoch = ++searchEpoch;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final org = widget.orgId;
    try {
      final r = await widget.api.load('studio.palette', q);
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      if (!matchesExpectedOrg(r, org)) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() {
          _revokeAdmission(
            'Контекст компании не совпадает с выбранной областью. Поиск очищен.',
          );
        });
        return;
      }
      if (epoch != searchEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() {
        results = (r['items'] as List<Object?>? ?? const <Object?>[])
            .whereType<PersonaJson>()
            .toList();
        searchedFilter = q.trim();
        if (showList) inDetailView = false;
        if (lastFailedOp is _FailedSearch) {
          error = '';
          errorSupportRef = '';
          errorKind = QueueErrorKind.none;
          lastFailedOp = null;
        }
      });
    } catch (e) {
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() => _handleReadError(e, _FailedSearch(q)));
        return;
      }
      if (epoch != searchEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() => _handleReadError(e, _FailedSearch(q)));
    }
  }

  Future<void> openDraftById(
    String docId, {
    String label = '',
    bool pushHistory = true,
  }) async {
    final epoch = ++queueEpoch;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final org = widget.orgId;
    final prevRoute = QueueRouteState(docId: inDetailView ? selectedId : '', filter: filter);
    setState(() {
      loading = true;
      error = '';
      errorSupportRef = '';
      errorKind = QueueErrorKind.none;
      lastFailedOp = null;
      unsavedOpen = false;
    });
    try {
      final data = await widget.api.load('studio.chief_workbench', '=$docId');
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      if (!matchesExpectedOrg(data, org)) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() {
          _revokeAdmission(
            'Контекст компании не совпадает с выбранной областью. Документ не открыт.',
          );
        });
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      final incoming = extractQueueDrafts(data);
      final found = incoming.where((d) => d['id'] == docId).firstOrNull;
      if (found == null) {
        final activeFilter = filter.trim();
        final display = label.isNotEmpty ? label : docId;
        var baseData = data;
        var baseIncoming = incoming;
        if (incoming.isEmpty) {
          final reloaded = await widget.api.load('studio.chief_workbench', '');
          if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
          if (!matchesExpectedOrg(reloaded, org)) {
            if (_session.admissionEpoch != startAdmissionEpoch) return;
            setState(() {
              _revokeAdmission(
                'Контекст компании не совпадает с выбранной областью. Очередь очищена.',
              );
            });
            return;
          }
          if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
          baseData = reloaded;
          baseIncoming = extractQueueDrafts(reloaded);
        }
        setState(() {
          _syncMeta(baseData);
          inDetailView = false;
          selectedId = '';
          highlightedId = '';
          palette = false;
          lookup = false;
          final cleaned = queue
              .where((d) => d['id'] != docId && !sent.contains(d['id']) && !attempts.containsKey(d['id']))
              .toList();
          final seen = cleaned.map((d) => d['id']).toSet();
          for (final item in baseIncoming) {
            if (item['id'] != docId &&
                !sent.contains(item['id']) &&
                !attempts.containsKey(item['id']) &&
                seen.add(item['id'])) {
              cleaned.add(item);
            }
          }
          queue = cleaned;
          missingNotice =
              'Документ $display больше не найден в очереди. '
              'Показаны оставшиеся задачи${activeFilter.isNotEmpty ? ' по текущему фильтру' : ''}.';
        });
        widget.bookmark('');
        if (activeFilter.isNotEmpty) {
          final sEpoch = ++searchEpoch;
          final refreshed = await widget.api.load('studio.palette', filter);
          if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
          if (!matchesExpectedOrg(refreshed, org)) {
            if (_session.admissionEpoch != startAdmissionEpoch) return;
            setState(() {
              _revokeAdmission(
                'Контекст компании не совпадает с выбранной областью. Поиск очищен.',
              );
            });
            return;
          }
          if (epoch != queueEpoch ||
              sEpoch != searchEpoch ||
              _session.admissionEpoch != startAdmissionEpoch) {
            return;
          }
          setState(() {
            results = (refreshed['items'] as List<Object?>? ?? const <Object?>[])
                .whereType<PersonaJson>()
                .toList();
            searchedFilter = activeFilter;
          });
        } else {
          setState(() {
            results = <PersonaJson>[];
            searchedFilter = null;
          });
        }
        return;
      }

      final existingLocal = queue
          .where((d) => d['id'] == found['id'] && d['orgId'] == found['orgId'] && d['revision'] == found['revision'])
          .firstOrNull;
      final merged = mergeDraftResources(found, existingLocal);
      final issue = getDraftAttentionLine(merged);
      setState(() {
        _syncMeta(data);
        final idx = queue.indexWhere((d) => d['id'] == merged['id']);
        if (idx >= 0) {
          queue[idx] = merged;
        } else {
          queue = [
            merged,
            ...queue.where((d) => !sent.contains(d['id']) && !attempts.containsKey(d['id'])),
          ];
        }
        if (pushHistory && prevRoute != QueueRouteState(docId: merged['id'] as String, filter: filter)) {
          historyBack.add(prevRoute);
          historyForward.clear();
        }
        selectedId = merged['id'] as String;
        highlightedId = selectedId;
        inDetailView = true;
        missingNotice = '';
        palette = false;
        lookup = false;
      });
      _syncTsvControllerForActiveDraft();
      widget.bookmark(merged['id'] as String);
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || !inDetailView || selectedId != merged['id']) return;
        final target = issue != null ? _lineFocusNode(issue.lineId, issue.lineNo) : detailPaneFocus;
        target.requestFocus();
      });
    } catch (e) {
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() => _handleReadError(e, _FailedOpen(docId, label)));
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() => _handleReadError(e, _FailedOpen(docId, label)));
    } finally {
      if (mounted && epoch == queueEpoch) setState(() => loading = false);
    }
  }

  Future<void> refreshQueue() async {
    final epoch = ++queueEpoch;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final org = widget.orgId;
    final prevOpenId = inDetailView ? selectedId : '';
    final prevOpenDraft = prevOpenId.isEmpty
        ? null
        : queue.where((d) => d['id'] == prevOpenId).firstOrNull;
    final prevOpenLabel = prevOpenDraft != null ? draftDisplayLabel(prevOpenDraft) : prevOpenId;
    setState(() {
      loading = true;
      error = '';
      errorSupportRef = '';
      errorKind = QueueErrorKind.none;
      lastFailedOp = null;
    });
    try {
      final data = await widget.api.load('studio.chief_workbench', '');
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      if (!matchesExpectedOrg(data, org)) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() {
          _revokeAdmission(
            'Контекст компании не совпадает с выбранной областью. Очередь очищена.',
          );
        });
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      final incoming = extractQueueDrafts(data);
      final nextQueue = incoming
          .where((d) => !sent.contains(d['id']) && !attempts.containsKey(d['id']))
          .map((d) {
            final saved = queue
                .where((old) => old['id'] == d['id'] && old['orgId'] == d['orgId'] && old['revision'] == d['revision'])
                .firstOrNull;
            return mergeDraftResources(d, saved);
          })
          .toList();
      var missing = prevOpenId.isNotEmpty && !nextQueue.any((d) => d['id'] == prevOpenId);
      if (missing && incoming.isNotEmpty) {
        final probe = await widget.api.load('studio.chief_workbench', '=$prevOpenId');
        if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
        if (!matchesExpectedOrg(probe, org)) {
          if (_session.admissionEpoch != startAdmissionEpoch) return;
          setState(() {
            _revokeAdmission(
              'Контекст компании не совпадает с выбранной областью. Очередь очищена.',
            );
          });
          return;
        }
        if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
        final probeMatch = extractQueueDrafts(probe)
            .where((d) => d['id'] == prevOpenId && !sent.contains(d['id']) && !attempts.containsKey(d['id']))
            .firstOrNull;
        if (probeMatch != null) {
          final mergedProbe = mergeDraftResources(probeMatch, prevOpenDraft);
          nextQueue.insert(0, mergedProbe);
          missing = false;
        }
      }
      setState(() {
        _syncMeta(data);
        queue = nextQueue;
        _queueNeedsBaseRefresh = false;
        accessRequestNotice = '';
        if (missing) {
          inDetailView = false;
          selectedId = '';
          highlightedId = '';
          missingNotice =
              'Документ $prevOpenLabel больше не найден в очереди. '
              'Показаны оставшиеся задачи${filter.trim().isNotEmpty ? ' по текущему фильтру' : ''}.';
        } else {
          missingNotice = '';
        }
      });
      if (missing) widget.bookmark('');
      if (filter.trim().isNotEmpty) {
        final sEpoch = ++searchEpoch;
        final refreshed = await widget.api.load('studio.palette', filter);
        if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
        if (!matchesExpectedOrg(refreshed, org)) {
          if (_session.admissionEpoch != startAdmissionEpoch) return;
          setState(() {
            _revokeAdmission(
              'Контекст компании не совпадает с выбранной областью. Поиск очищен.',
            );
          });
          return;
        }
        if (epoch != queueEpoch ||
            sEpoch != searchEpoch ||
            _session.admissionEpoch != startAdmissionEpoch) {
          return;
        }
        setState(() {
          results = (refreshed['items'] as List<Object?>? ?? const <Object?>[])
              .whereType<PersonaJson>()
              .toList();
          searchedFilter = filter.trim();
        });
      }
    } catch (e) {
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() => _handleReadError(e, const _FailedRefresh()));
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() => _handleReadError(e, const _FailedRefresh()));
    } finally {
      if (mounted && epoch == queueEpoch) setState(() => loading = false);
    }
  }

  Future<void> fetch(String after, bool replace) async {
    final epoch = ++queueEpoch;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    final org = widget.orgId;
    try {
      final r = await widget.api.load('studio.chief_workbench', after);
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      if (!matchesExpectedOrg(r, org)) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() {
          _revokeAdmission(
            'Контекст компании не совпадает с выбранной областью. Очередь очищена.',
          );
        });
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() {
        if (replace) queue.clear();
        final seen = {...sent, ..._session.postedIds, ...queue.map((d) => d['id'])};
        queue.addAll(
          extractQueueDrafts(r).where((d) => seen.add(d['id'])).take((3 - queue.length).clamp(0, 3)),
        );
      });
    } catch (e) {
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      if (classifyQueueError(e) == QueueErrorKind.auth) {
        if (_session.admissionEpoch != startAdmissionEpoch) return;
        setState(() => _handleReadError(e, const _FailedRefresh()));
        return;
      }
      if (epoch != queueEpoch || _session.admissionEpoch != startAdmissionEpoch) return;
      setState(() => _handleReadError(e, const _FailedRefresh()));
    }
  }

  void returnToQueue({bool pushHistory = false}) {
    final focusId = selectedId.isNotEmpty ? selectedId : highlightedId;
    if (pushHistory && inDetailView) {
      historyBack.add(QueueRouteState(docId: selectedId, filter: filter));
      historyForward.clear();
    }
    setState(() {
      inDetailView = false;
      palette = false;
      lookup = false;
      unsavedOpen = false;
      if (focusId.isNotEmpty) highlightedId = focusId;
    });
    _syncTsvControllerForActiveDraft();
    widget.bookmark('');
    if (focusId.isNotEmpty) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted || inDetailView) return;
        _rowFocus(focusId).requestFocus();
      });
    }
  }

  void _applyHistoryRoute(QueueRouteState target) {
    filter = target.filter;
    _filterController.text = filter;
    widget.onFilterChange?.call(filter);
    if (target.docId.isEmpty) {
      final focusId = selectedId.isNotEmpty ? selectedId : highlightedId;
      setState(() {
        inDetailView = false;
        palette = false;
        lookup = false;
        unsavedOpen = false;
        if (focusId.isNotEmpty) highlightedId = focusId;
      });
      widget.bookmark('');
      if (focusId.isNotEmpty) {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (!mounted || inDetailView) return;
          _rowFocus(focusId).requestFocus();
        });
      }
      if (target.filter.trim().isNotEmpty) {
        unawaited(search(target.filter, syncRoute: false));
      }
    } else {
      unawaited(openDraftById(target.docId, pushHistory: false));
    }
  }

  void goBackInHistory() {
    if (historyBack.isEmpty) return;
    final current = QueueRouteState(docId: inDetailView ? selectedId : '', filter: filter);
    final prev = historyBack.removeLast();
    historyForward.add(current);
    _applyHistoryRoute(prev);
  }

  void goForwardInHistory() {
    if (historyForward.isEmpty) return;
    final current = QueueRouteState(docId: inDetailView ? selectedId : '', filter: filter);
    final next = historyForward.removeLast();
    historyBack.add(current);
    _applyHistoryRoute(next);
  }

  void retryLastFailed() {
    final op = lastFailedOp;
    if (op is _FailedOpen) {
      unawaited(openDraftById(op.docId, label: op.label, pushHistory: false));
    } else if (op is _FailedSearch) {
      unawaited(search(op.term));
    } else {
      unawaited(refreshQueue());
    }
  }

  Future<void> post() async {
    var d = _currentDraft;
    if (d == null || !canPost || errorKind == QueueErrorKind.auth) return;
    final id = d['id'] as String;
    if (attempts.containsKey(id) || _session.postedIds.contains(id)) return;
    final currentKey = draftAttemptKey(d);
    final retired = _retiredKeysByDoc[id] ?? const <String>{};
    final expectedRev = d['revision'];
    if (_needsFreshAttempt.contains(id) || currentKey.isEmpty || retired.contains(currentKey)) {
      final refreshed = await _refreshAttemptIdentity(id, draft: d);
      if (!mounted) return;
      d = _currentDraft;
      if (!refreshed || d == null || d['id'] != id || d['revision'] != expectedRev) {
        if (errorKind != QueueErrorKind.auth) {
          setState(() {
            error = 'Не удалось получить новый ключ операции. Повтор старого ключа заблокирован.';
            errorKind = QueueErrorKind.other;
          });
        }
        return;
      }
    }
    if (!sent.add(id)) return;
    final session = _session;
    final startSessionEpoch = session.epoch;
    final startAdmissionEpoch = session.admissionEpoch;
    final onSentIdRemoved = widget.onSentIdRemoved;
    widget.onSentIdAdded?.call(id);
    final attemptKey = draftAttemptKey(d);
    final last = queue.last['id'] as String;
    final org = widget.orgId;
    final startOrgEpoch = _orgEpoch;
    final snapshot = cloneWorkbenchJson(d);
    final expectedInstance = postAttemptRequestInstance(
      orgId: (snapshot['orgId'] as String?) ?? org ?? '',
      idempotencyKey: attemptKey,
      docId: id,
      expectedDraftRevision: snapshot['revision'],
      resources: snapshot['resources'],
    );
    setState(() {
      queue.removeWhere((item) => item['id'] == id);
      _queueNeedsBaseRefresh = true;
      statuses[id] = 'PENDING_SERVER_ACK';
      attempts[id] = _PostAttempt(status: _PostAttemptStatus.pending, attemptKey: attemptKey);
      lookup = false;
      if (queue.isNotEmpty) {
        selectedId = queue.first['id'] as String;
        highlightedId = selectedId;
        inDetailView = true;
      } else {
        selectedId = '';
        inDetailView = false;
      }
    });
    _syncTsvControllerForActiveDraft();
    host.requestFocus();
    unawaited(fetch(last, false));
    try {
      final ack = await widget.api.postDraft(snapshot);
      if (session.epoch != startSessionEpoch) return;
      final ackOrg = ack['orgId'];
      final foreignOrg = ackOrg is String &&
          ackOrg.isNotEmpty &&
          org != null &&
          org.isNotEmpty &&
          ackOrg != org;
      if (!foreignOrg && isValidQueuePostReceipt(ack, id)) {
        final cmdReceiptId = ack['cmdReceiptId'] as String;
        session.postedIds.add(id);
        session.retiredKeysByDoc.putIfAbsent(id, () => <String>{}).add(attemptKey);
        session.rejectedDraftsByDoc.remove(id);
        session.lineErrorsByDoc.remove(id);
        session.needsFreshAttempt.remove(id);
        session.statuses[id] = 'POSTED';
        session.attempts[id] = (session.attempts[id] ??
                _PostAttempt(status: _PostAttemptStatus.pending, attemptKey: attemptKey))
            .copyWith(
              status: _PostAttemptStatus.posted,
              cmdReceiptId: cmdReceiptId,
              journalLoading: false,
              note: 'Проведение подтверждено квитанцией.',
            );
      } else {
        session.statuses[id] = 'Проверяем результат';
        session.attempts[id] = (session.attempts[id] ??
                _PostAttempt(status: _PostAttemptStatus.pending, attemptKey: attemptKey))
            .copyWith(
              status: _PostAttemptStatus.uncertain,
              journalOutcome: foreignOrg
                  ? JournalLookupOutcome.orgMismatch
                  : JournalLookupOutcome.foreignReceipt,
              note: foreignOrg
                  ? 'Ответ проведения относится к другой компании. Сверьте исход без повтора.'
                  : 'Получена квитанция другого документа или неверный формат. Повтор не выполнялся.',
            );
      }
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      if (foreignOrg || !isValidQueuePostReceipt(ack, id)) {
        setState(() {
          errorKind = QueueErrorKind.other;
          error = foreignOrg
              ? 'Квитанция принадлежит другой компании — повторная отправка заблокирована до сверки.'
              : 'Получена квитанция другой операции — повторная отправка заблокирована до сверки.';
        });
        return;
      }
      setState(() {
        _dirtyDraftIds.remove(id);
      });
    } catch (e) {
      if (session.epoch != startSessionEpoch) return;
      final kind = classifyQueueError(e);
      if (kind == QueueErrorKind.auth) {
        if (session.admissionEpoch == startAdmissionEpoch) {
          session.attempts[id] = _PostAttempt(
            status: _PostAttemptStatus.uncertain,
            attemptKey: attemptKey,
            supportRef: safeQueueSupportRef(e),
            errorCode: safeQueueCode(e),
            note: 'Сессия или права изменились. Проверьте исход операции без повтора.',
          );
          session.statuses[id] = 'Проверяем результат';
        }
        if (!mounted ||
            widget.orgId != org ||
            _orgEpoch != startOrgEpoch ||
            session.admissionEpoch != startAdmissionEpoch) {
          return;
        }
        setState(() {
          _revokeAdmission(describeQueueError(e), failure: e);
        });
        return;
      }
      if (kind == QueueErrorKind.network ||
          kind == QueueErrorKind.delayed ||
          kind == QueueErrorKind.server ||
          _isIdempotencyConflict(e)) {
        final isConflict = _isIdempotencyConflict(e);
        if (session.admissionEpoch == startAdmissionEpoch) {
          session.statuses[id] = 'Проверяем результат';
          session.attempts[id] = _PostAttempt(
            status: _PostAttemptStatus.uncertain,
            attemptKey: attemptKey,
            supportRef: safeQueueSupportRef(e),
            errorCode: safeQueueCode(e),
            note: isConflict
                ? 'Конфликт повторного использования ключа. Исходная попытка сохранена для сверки.'
                : 'Ответ оборван — повторная отправка не выполнялась. Нажмите «Проверить результат».',
          );
        }
        if (!mounted ||
            widget.orgId != org ||
            _orgEpoch != startOrgEpoch ||
            session.admissionEpoch != startAdmissionEpoch) {
          return;
        }
        setState(() {
          errorKind = isConflict ? QueueErrorKind.other : kind;
          errorSupportRef = safeQueueSupportRef(e);
          error = isConflict
              ? 'Конфликт ключа операции — повтор с новым ключом заблокирован до сверки.'
              : describeQueueError(e);
        });
        return;
      }
      final definitive = _isDefinitiveFieldRejection(
        e,
        snapshot: snapshot,
        expectedInstance: expectedInstance,
      );
      if (!definitive) {
        if (session.admissionEpoch == startAdmissionEpoch) {
          session.statuses[id] = 'Проверяем результат';
          session.attempts[id] = _PostAttempt(
            status: _PostAttemptStatus.uncertain,
            attemptKey: attemptKey,
            supportRef: safeQueueSupportRef(e),
            errorCode: safeQueueCode(e),
            note: 'Ответ не является подтверждённым адресным отказом. Повторная отправка заблокирована до сверки.',
          );
        }
        if (!mounted ||
            widget.orgId != org ||
            _orgEpoch != startOrgEpoch ||
            session.admissionEpoch != startAdmissionEpoch) {
          return;
        }
        setState(() {
          errorKind = QueueErrorKind.other;
          errorSupportRef = safeQueueSupportRef(e);
          error = 'Неподтверждённый отказ — исходная попытка и ключ сохранены до сверки.';
        });
        return;
      }
      final fieldErrs = _extractLineFieldErrors(e);
      final rotatedDraft = <String, Object?>{
        ...cloneWorkbenchJson(snapshot),
        'cmdId': '',
        'idempotencyKey': '',
      };
      // Always persist the rejection outcome outside the disposable widget so
      // close-before-response cannot strand the document in sentIds or lose edits.
      final wasPending = session.statuses[id] == 'PENDING_SERVER_ACK';
      session.sentIds.remove(id);
      session.attempts.remove(id);
      session.statuses.remove(id);
      onSentIdRemoved?.call(id);
      session.retiredKeysByDoc.putIfAbsent(id, () => <String>{}).add(attemptKey);
      session.needsFreshAttempt.add(id);
      if (session.admissionEpoch != startAdmissionEpoch) {
        // Scope was revoked while this request was in flight: never restore data
        // or re-enable posting before a newly admitted read, and clear the stale
        // pending attempt marker so a future re-admission can show the doc cleanly.
        return;
      }
      session.rejectedDraftsByDoc[id] = cloneWorkbenchJson(rotatedDraft);
      if (fieldErrs.isNotEmpty) {
        session.lineErrorsByDoc[id] = Map<String, String>.from(fieldErrs);
      }
      if (!mounted || widget.orgId != org || _orgEpoch != startOrgEpoch) return;
      setState(() {
        error = e.toString();
        errorKind = QueueErrorKind.other;
        if (wasPending) {
          statuses[id] = 'Posting failed';
          queue = [rotatedDraft, ...queue.where((item) => item['id'] != id)].take(3).toList();
          selectedId = id;
          inDetailView = true;
          if (fieldErrs.isNotEmpty) {
            final firstId = fieldErrs.keys.first;
            _setFocusedLineForDraft(rotatedDraft, firstId);
            final lines = draftLinesOf(rotatedDraft);
            var targetNo = 0;
            for (var i = 0; i < lines.length; i++) {
              if (lines[i]['id'] == firstId) {
                targetNo = lineNumberOf(lines[i], i);
                break;
              }
            }
            WidgetsBinding.instance.addPostFrameCallback((_) {
              if (!mounted || !inDetailView || selectedId != id) return;
              _lineFocusNode(firstId, targetNo).requestFocus();
            });
          }
        }
      });
      _syncTsvControllerForActiveDraft();
      unawaited(_refreshAttemptIdentity(id, draft: rotatedDraft));
      return;
    }
    // Journal lookup runs separately so a read error never overwrites the confirmed POSTED receipt.
    await _lookupJournalForAttempt(id);
  }

  Future<void> _lookupJournalForAttempt(String docId) async {
    final attempt = attempts[docId];
    if (attempt == null || attempt.journalLoading || attempt.reconciling) return;
    final isPosted = attempt.status == _PostAttemptStatus.posted;
    final org = widget.orgId;
    final startOrgEpoch = _orgEpoch;
    final startAdmissionEpoch = _session.admissionEpoch;
    setState(() {
      attempts[docId] = attempt.copyWith(
        journalLoading: isPosted,
        reconciling: !isPosted,
      );
    });
    try {
      final response = await widget.api.load('studio.journal', docId);
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      final current = attempts[docId];
      if (current == null) return;
      final parsed = parseJournalLookupResponse(
        response,
        expectedOrgId: org ?? '',
        attemptKey: current.attemptKey,
        expectedCmdReceiptId: current.cmdReceiptId,
      );
      setState(() {
        switch (parsed.outcome) {
          case JournalLookupOutcome.found:
            final keptBook = current.selectedBook.isNotEmpty &&
                    parsed.books.contains(current.selectedBook)
                ? current.selectedBook
                : (parsed.books.isNotEmpty ? parsed.books.first : '');
            final chosen = parsed.entryForBook(keptBook) ?? parsed.entries.first;
            final resolvedGroup = chosen.postingGroupId.isNotEmpty
                ? chosen.postingGroupId
                : parsed.postingGroupId;
            attempts[docId] = current.copyWith(
              status: _PostAttemptStatus.posted,
              cmdReceiptId: current.cmdReceiptId.isNotEmpty
                  ? current.cmdReceiptId
                  : parsed.cmdReceiptId,
              journalEntryId: chosen.entryId,
              postingGroupId: resolvedGroup,
              journalEntries: parsed.entries,
              selectedBook: keptBook,
              journalOutcome: JournalLookupOutcome.found,
              journalLoading: false,
              reconciling: false,
              errorCode: '',
              supportRef: '',
              note: isPosted
                  ? 'Ссылки на проводки и группу получены.'
                  : 'Квитанция подтверждена чтением журнала.',
            );
            statuses[docId] = 'POSTED ${chosen.entryId}';
            if (!isPosted &&
                (errorKind == QueueErrorKind.network ||
                    errorKind == QueueErrorKind.delayed ||
                    errorKind == QueueErrorKind.server)) {
              error = '';
              errorSupportRef = '';
              errorKind = QueueErrorKind.none;
            }
          case JournalLookupOutcome.missing:
            final receiptConfirmed = !isPosted && parsed.cmdReceiptId.isNotEmpty;
            attempts[docId] = current.copyWith(
              status: receiptConfirmed ? _PostAttemptStatus.posted : current.status,
              cmdReceiptId: current.cmdReceiptId.isNotEmpty
                  ? current.cmdReceiptId
                  : parsed.cmdReceiptId,
              journalOutcome: JournalLookupOutcome.missing,
              journalLoading: false,
              reconciling: false,
              errorCode: '',
              supportRef: '',
              note: receiptConfirmed
                  ? 'Квитанция подтверждена, но запись журнала пока не найдена — повторите только чтение.'
                  : parsed.message,
            );
            if (receiptConfirmed) {
              statuses[docId] = 'POSTED';
            }
          case JournalLookupOutcome.forbidden:
            attempts[docId] = current.copyWith(
              journalOutcome: JournalLookupOutcome.forbidden,
              journalLoading: false,
              reconciling: false,
              errorCode: parsed.errorCode,
              supportRef: parsed.supportRef.isNotEmpty ? parsed.supportRef : current.supportRef,
              note: parsed.message,
            );
          case JournalLookupOutcome.foreignReceipt:
          case JournalLookupOutcome.orgMismatch:
            attempts[docId] = current.copyWith(
              journalOutcome: parsed.outcome,
              journalLoading: false,
              reconciling: false,
              note: parsed.message,
            );
          case JournalLookupOutcome.failed:
            attempts[docId] = current.copyWith(
              journalOutcome: JournalLookupOutcome.failed,
              journalLoading: false,
              reconciling: false,
              errorCode: parsed.errorCode,
              supportRef: parsed.supportRef.isNotEmpty ? parsed.supportRef : current.supportRef,
              note: parsed.message,
            );
        }
      });
    } catch (e) {
      if (!mounted ||
          widget.orgId != org ||
          _orgEpoch != startOrgEpoch ||
          _session.admissionEpoch != startAdmissionEpoch) {
        return;
      }
      final current = attempts[docId];
      if (current == null) return;
      final classified = classifyJournalReadError(e);
      setState(() {
        attempts[docId] = current.copyWith(
          journalOutcome: classified.outcome,
          journalLoading: false,
          reconciling: false,
          errorCode: classified.errorCode,
          supportRef: classified.supportRef.isNotEmpty ? classified.supportRef : current.supportRef,
          note: classified.message,
        );
      });
    }
  }

  Future<void> reconcileAttempt(String docId) => _lookupJournalForAttempt(docId);

  void _selectJournalBook(String docId, String bookCode) {
    final current = attempts[docId];
    if (current == null) return;
    JournalLinkEntry? matched;
    for (final entry in current.journalEntries) {
      if (entry.bookCode == bookCode) {
        matched = entry;
        break;
      }
    }
    if (matched == null) return;
    final selected = matched;
    final resolvedGroup = selected.postingGroupId.isNotEmpty
        ? selected.postingGroupId
        : current.postingGroupId;
    setState(() {
      attempts[docId] = current.copyWith(
        selectedBook: bookCode,
        journalEntryId: selected.entryId,
        postingGroupId: resolvedGroup,
      );
      statuses[docId] = 'POSTED ${selected.entryId}';
    });
    if (current.groupOpened) {
      final target = resolvedGroup.isNotEmpty ? resolvedGroup : selected.entryId;
      widget.bookmark(target);
    }
  }

  void _openPostingGroup(String docId) {
    final current = attempts[docId];
    if (current == null) return;
    final entry = current.selectedEntry;
    final target = (entry != null && entry.postingGroupId.isNotEmpty)
        ? entry.postingGroupId
        : (current.postingGroupId.isNotEmpty
            ? current.postingGroupId
            : (entry?.entryId ?? current.journalEntryId));
    setState(() {
      attempts[docId] = current.copyWith(groupOpened: true);
    });
    if (target.isNotEmpty) {
      widget.bookmark(target);
    }
  }

  void _closePostingGroup(String docId) {
    final current = attempts[docId];
    if (current == null) return;
    setState(() {
      attempts[docId] = current.copyWith(groupOpened: false);
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final origin = _groupOriginFocusByDoc[docId];
      if (origin != null && origin.canRequestFocus && origin.context != null && origin.context!.mounted) {
        origin.requestFocus();
      }
    });
  }

  Widget _journalOutcomeBanner(String docId, _PostAttempt attempt) {
    final outcome = attempt.journalOutcome;
    if (outcome == null) return const SizedBox.shrink();
    return switch (outcome) {
      JournalLookupOutcome.forbidden => Wrap(
          spacing: 8,
          runSpacing: 6,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            AfBadge(
              'Доступ к журналу запрещён',
              key: ValueKey('chief_journal_forbidden_$docId'),
              role: 'tax.urgent',
            ),
            AfButton(
              key: ValueKey('chief_journal_request_access_$docId'),
              onPressed: () => _requestAccess(
                supportRef: attempt.supportRef,
                ability: 'ledger.entry.read',
              ),
              child: const Text('Запросить доступ'),
            ),
          ],
        ),
      JournalLookupOutcome.missing => AfBadge(
          'Запись в журнале не найдена',
          key: ValueKey('chief_journal_missing_$docId'),
          role: 'ink',
        ),
      JournalLookupOutcome.foreignReceipt => AfBadge(
          'Чужая квитанция отклонена',
          key: ValueKey('chief_journal_foreign_$docId'),
          role: 'tax.urgent',
        ),
      JournalLookupOutcome.orgMismatch => AfBadge(
          'Чужая компания отклонена',
          key: ValueKey('chief_journal_org_mismatch_$docId'),
          role: 'tax.urgent',
        ),
      JournalLookupOutcome.failed => AfBadge(
          'Ошибка чтения журнала',
          key: ValueKey('chief_journal_error_$docId'),
          role: 'tax.urgent',
        ),
      JournalLookupOutcome.found => const SizedBox.shrink(),
    };
  }

  Widget _attemptCard(String docId, _PostAttempt attempt) {
    final isUncertain = attempt.status == _PostAttemptStatus.uncertain;
    final isPosted = attempt.status == _PostAttemptStatus.posted;
    if (!isUncertain && !isPosted) return const SizedBox.shrink();
    final books = attempt.books;
    final selected = attempt.selectedEntry;
    final activeGroupId = (selected != null && selected.postingGroupId.isNotEmpty)
        ? selected.postingGroupId
        : attempt.postingGroupId;
    final busyRead = attempt.reconciling || attempt.journalLoading;
    return AfCard(
      key: ValueKey(
        isUncertain ? 'chief_attempt_uncertain_$docId' : 'chief_attempt_posted_$docId',
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          if (isUncertain)
            Text('Проверяем результат · $docId', softWrap: true)
          else
            Text(
              selected != null ? '$docId POSTED ${selected.entryId}' : '$docId POSTED',
              key: ValueKey('chief_attempt_entry_$docId'),
              softWrap: true,
            ),
          Text('Ключ операции · ${attempt.attemptKey}', softWrap: true),
          if (attempt.cmdReceiptId.isNotEmpty)
            Text(
              'Квитанция · ${attempt.cmdReceiptId}',
              key: ValueKey('chief_attempt_receipt_$docId'),
              softWrap: true,
            ),
          if (attempt.errorCode.isNotEmpty)
            Text('Код · ${attempt.errorCode}', softWrap: true),
          if (attempt.supportRef.isNotEmpty)
            Text('Код обращения · ${attempt.supportRef}', softWrap: true),
          _journalOutcomeBanner(docId, attempt),
          if (attempt.note.isNotEmpty) Text(attempt.note, softWrap: true),
          if (isPosted && attempt.journalOutcome == JournalLookupOutcome.found) ...[
            if (activeGroupId.isNotEmpty)
              Text(
                'Группа проводок · $activeGroupId',
                key: ValueKey('chief_attempt_group_$docId'),
                softWrap: true,
              ),
            if (selected != null && selected.bookCode.isNotEmpty)
              Text(
                'Книга · ${selected.bookCode}',
                key: ValueKey('chief_attempt_book_$docId'),
                softWrap: true,
              ),
            if (books.isNotEmpty)
              Wrap(
                spacing: 8,
                runSpacing: 6,
                children: [
                  for (final book in books)
                    Semantics(
                      selected: attempt.selectedBook == book,
                      child: AfButton(
                        key: ValueKey('chief_book_select_${docId}_$book'),
                        primary: attempt.selectedBook == book,
                        onPressed: () => _selectJournalBook(docId, book),
                        child: Text(book),
                      ),
                    ),
                ],
              ),
            Focus(
              focusNode: _groupOriginFocus(docId),
              child: AfButton(
                key: ValueKey('chief_open_group_btn_$docId'),
                onPressed: () => _openPostingGroup(docId),
                child: const Text('Открыть группу проводок'),
              ),
            ),
            if (attempt.groupOpened)
              AfCard(
                key: ValueKey('chief_group_view_$docId'),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      'Группа проводок${activeGroupId.isNotEmpty ? ' · $activeGroupId' : ''}'
                      '${attempt.selectedBook.isNotEmpty ? ' · ${attempt.selectedBook}' : ''}',
                      softWrap: true,
                    ),
                    for (final item in attempt.journalEntries)
                      Text(
                        '${item.bookCode.isNotEmpty ? '${item.bookCode}: ' : ''}'
                        '${item.entryId}'
                        '${item.postingGroupId.isNotEmpty ? ' (группа ${item.postingGroupId})' : ''}'
                        '${item.label.isNotEmpty ? ' · ${item.label}' : ''}',
                        key: ValueKey('chief_group_entry_${docId}_${item.entryId}'),
                        softWrap: true,
                      ),
                    AfButton(
                      key: ValueKey('chief_group_close_btn_$docId'),
                      onPressed: () => _closePostingGroup(docId),
                      child: const Text('Скрыть группу'),
                    ),
                  ],
                ),
              ),
          ],
          AfButton(
            key: ValueKey(
              isUncertain ? 'chief_reconcile_btn_$docId' : 'chief_journal_retry_btn_$docId',
            ),
            onPressed: busyRead ? null : () => unawaited(_lookupJournalForAttempt(docId)),
            child: Text(
              isUncertain ? 'Проверить результат' : 'Повторить чтение журнала',
            ),
          ),
        ],
      ),
    );
  }

  bool _isTypingInMutableInput() {
    final ctx = FocusManager.instance.primaryFocus?.context;
    if (ctx == null) return false;
    final editable = ctx.widget is EditableText
        ? ctx.widget as EditableText
        : ctx.findAncestorWidgetOfExactType<EditableText>();
    return editable != null && !editable.readOnly;
  }

  KeyEventResult key(FocusNode _, KeyEvent event) {
    if (event is! KeyDownEvent) return KeyEventResult.ignored;
    final k = event.physicalKey, ctrl = HardwareKeyboard.instance.isControlPressed;
    if (ctrl && k == PhysicalKeyboardKey.keyK) {
      setState(() => palette = true);
      unawaited(search(''));
      return KeyEventResult.handled;
    }
    if (k == PhysicalKeyboardKey.escape) {
      setState(() {
        palette = false;
        lookup = false;
        if (supplierPickerOpen) {
          supplierPickerOpen = false;
        } else {
          unsavedOpen = false;
        }
      });
      host.requestFocus();
      return KeyEventResult.handled;
    }
    if (palette || unsavedOpen || supplierPickerOpen || _isTypingInMutableInput()) return KeyEventResult.ignored;
    if (ctrl && k == PhysicalKeyboardKey.enter) {
      if (inDetailView) unawaited(post());
    } else if (k == PhysicalKeyboardKey.f4) {
      if (inDetailView) setState(() => lookup = true);
    } else if (k == PhysicalKeyboardKey.f2) {
      if (inDetailView) number.requestFocus();
    } else if (!host.hasPrimaryFocus) {
      chord = false;
      return KeyEventResult.ignored;
    } else {
      final binding = (screen['bindings'] as PersonaJson)['page_root'] as PersonaJson;
      final letter = k.usbHidUsage - PhysicalKeyboardKey.keyA.usbHidUsage;
      final target = letter < 0 || letter > 25
          ? null
          : (binding['sectionChords'] as PersonaJson)['G ${String.fromCharCode(65 + letter)}'];
      if (chord && target is String) setState(() => section = target);
      chord = k == PhysicalKeyboardKey.keyG;
      if (!chord && target == null) return KeyEventResult.ignored;
    }
    return KeyEventResult.handled;
  }

  Widget _queueHeader(
    bool emptyConfirmed, {
    required QueueState queueState,
    required String completenessText,
    required bool createAllowed,
  }) {
    final confirmedTotalCount = queueCount;
    final showLoadedOnlyCount = queueCount == null && hasDraftsArray;
    final derivedAttention = queue.any(hasDraftAttention)
        ? queue.where(hasDraftAttention).length
        : null;
    final confirmedAttentionCount = attentionCount;
    final isAuthError = errorKind == QueueErrorKind.auth;
    return AfCard(
      key: const ValueKey('chief_queue_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              const Text('Очередь документов', softWrap: true),
              AfBadge(
                completenessText,
                key: const ValueKey('chief_queue_completeness'),
                role: queueState == QueueState.error || queueState == QueueState.unconfirmed
                    ? 'tax.urgent'
                    : 'ink',
              ),
              Text(
                'Состояние: ${queueState.wireValue}',
                key: const ValueKey('chief_queue_state'),
                softWrap: true,
              ),
              if (queueAsOf.isNotEmpty)
                Text(
                  'Время · $queueAsOf',
                  key: const ValueKey('chief_queue_timestamp'),
                  softWrap: true,
                ),
              if (confirmedTotalCount != null && error.isEmpty)
                AfBadge('В очереди: $confirmedTotalCount', key: const ValueKey('chief_queue_count'), role: 'ink')
              else if (showLoadedOnlyCount && error.isEmpty)
                AfBadge('Загружено: ${queue.length}', key: const ValueKey('chief_queue_loaded_count'), role: 'ink'),
              if (confirmedAttentionCount != null && error.isEmpty)
                AfBadge(
                  'Требуют внимания: $confirmedAttentionCount',
                  key: const ValueKey('chief_attention_count'),
                  role: confirmedAttentionCount > 0 ? 'tax.urgent' : 'ink',
                )
              else if (derivedAttention != null && error.isEmpty)
                AfBadge(
                  'С вниманием на странице: $derivedAttention',
                  key: const ValueKey('chief_attention_loaded_count'),
                  role: 'tax.urgent',
                ),
              if (historyBack.isNotEmpty)
                AfButton(
                  key: const ValueKey('chief_history_back_btn'),
                  onPressed: goBackInHistory,
                  child: const Text('Назад'),
                ),
              if (historyForward.isNotEmpty)
                AfButton(
                  key: const ValueKey('chief_history_forward_btn'),
                  onPressed: goForwardInHistory,
                  child: const Text('Вперёд'),
                ),
              AfButton(
                key: const ValueKey('chief_refresh_btn'),
                onPressed: loading ? null : refreshQueue,
                child: Text(loading ? 'Обновление…' : 'Обновить очередь'),
              ),
              if (emptyConfirmed && createAllowed)
                AfButton(
                  key: const ValueKey('chief_create_receipt_btn'),
                  primary: true,
                  onPressed: () => setState(() => unsavedOpen = true),
                  child: const Text('Создать поступление'),
                ),
              if (!unsavedOpen && unsavedDraft.hasContent && !isAuthError && createAllowed)
                AfButton(
                  key: const ValueKey('chief_unsaved_resume_btn'),
                  onPressed: () => setState(() => unsavedOpen = true),
                  child: const Text('Продолжить черновик'),
                ),
            ],
          ),
          if (error.isEmpty) ...[
            AfTextField(
              key: const ValueKey('chief_queue_filter_input'),
              controller: _filterController,
              focusNode: filterFocus,
              label: 'Фильтр очереди',
              onChanged: (v) => setState(() => filter = v),
              onEditingComplete: () => unawaited(search(filter, showList: true)),
            ),
            Wrap(
              spacing: 8,
              runSpacing: 6,
              children: [
                AfButton(
                  key: const ValueKey('chief_filter_apply_btn'),
                  onPressed: () => unawaited(search(filter, showList: true)),
                  child: const Text('Применить фильтр'),
                ),
                if (filter.isNotEmpty || searchedFilter != null)
                  AfButton(
                    key: const ValueKey('chief_filter_clear_btn'),
                    onPressed: () {
                      setState(() {
                        filter = '';
                        _filterController.clear();
                        results = <PersonaJson>[];
                        searchedFilter = null;
                      });
                      widget.onFilterChange?.call('');
                    },
                    child: const Text('Сбросить фильтр'),
                  ),
              ],
            ),
          ],
          if (missingNotice.isNotEmpty)
            AfCard(
              key: const ValueKey('chief_doc_missing_notice'),
              child: Text(missingNotice, softWrap: true),
            ),
          if (queueState == QueueState.zeroTurnover)
            const AfCard(
              key: ValueKey('chief_zero_turnover_notice'),
              child: Text('Нулевой оборот за выбранный период. Очередь подтверждена и пуста.', softWrap: true),
            ),
          if (queueState == QueueState.unconfirmed)
            const AfCard(
              key: ValueKey('chief_queue_unconfirmed_notice'),
              child: Text(
                'Полнота списка не подтверждена. Обновите очередь перед созданием нового документа.',
                softWrap: true,
              ),
            ),
          if (emptyConfirmed && !createAllowed)
            AfCard(
              key: const ValueKey('chief_create_denied'),
              child: Wrap(
                spacing: 8,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  const Text(
                    'Очередь пуста, но нет права на создание поступления (doc.primary.draft).',
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('chief_request_access_btn'),
                    onPressed: _requestAccess,
                    child: const Text('Запросить доступ'),
                  ),
                ],
              ),
            ),
          if (emptyConfirmed && createAllowed && !unsavedOpen && queueState != QueueState.zeroTurnover)
            const Text('Очередь пуста. Можно создать локальный черновик поступления.', softWrap: true),
          if (accessRequestNotice.isNotEmpty)
            AfCard(
              key: const ValueKey('chief_access_request_notice'),
              child: Text(accessRequestNotice, softWrap: true),
            ),
          if (!inDetailView && searchedFilter != null && error.isEmpty) _filteredResults(),
          if (!inDetailView && searchedFilter == null && queue.isNotEmpty) _queueRows(),
        ],
      ),
    );
  }

  Widget _filteredResults() {
    if (results.isEmpty) {
      return Text(
        'По фильтру «$searchedFilter» документы не найдены.',
        key: const ValueKey('chief_filter_empty'),
        softWrap: true,
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text('Найдено по фильтру «$searchedFilter»: ${results.length}', softWrap: true),
        for (final item in results)
          if (item['id'] case final String id)
            Semantics(
              selected: highlightedId == id || (inDetailView && selectedId == id),
              child: Focus(
                focusNode: _rowFocus(id),
                child: AfButton(
                  key: ValueKey('chief_search_row_$id'),
                  primary: highlightedId == id || (inDetailView && selectedId == id),
                  onPressed: () => unawaited(openDraftById(id, label: (item['label'] as String?) ?? id)),
                  child: Wrap(
                    spacing: 8,
                    runSpacing: 4,
                    children: [
                      Text((item['label'] as String?) ?? id, softWrap: true),
                      if (item['needsAttention'] == true)
                        const AfBadge('Требует внимания', role: 'tax.urgent'),
                      if (item['attentionReason'] case final String r when r.isNotEmpty)
                        Text(r, softWrap: true),
                    ],
                  ),
                ),
              ),
            ),
      ],
    );
  }

  Widget _queueRows() => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      for (final d in queue)
        if (d['id'] case final String id) ...[
          Semantics(
            selected: highlightedId == id || (inDetailView && selectedId == id),
            child: Focus(
              focusNode: _rowFocus(id),
              child: AfButton(
                key: ValueKey('chief_queue_row_$id'),
                primary: highlightedId == id || (inDetailView && selectedId == id),
                onPressed: () => unawaited(openDraftById(id, label: draftDisplayLabel(d))),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(draftDisplayLabel(d), softWrap: true),
                    if (d['date'] case final String dt when dt.isNotEmpty) Text(dt, softWrap: true),
                    if (hasDraftAttention(d))
                      AfBadge(
                        formatAttentionSummary(d),
                        key: ValueKey('chief_queue_row_attention_$id'),
                        role: 'tax.urgent',
                      ),
                  ],
                ),
              ),
            ),
          ),
        ],
    ],
  );

  Widget document(PersonaJson d) {
    final fields = <String, FocusNode>{'doc_number': number, 'doc_date': date};
    final docId = d['id'] as String;
    final attention = getDraftAttentionLine(d);
    final lines = draftLinesOf(d);
    final lineById = <String, (int, PersonaJson)>{
      for (var i = 0; i < lines.length; i++)
        if (lines[i]['id'] case final String lid) lid: (lineNumberOf(lines[i], i), lines[i]),
    };
    final boxes = (d['ocrBoxes'] as List<Object?>? ?? const <Object?>[]).whereType<PersonaJson>();
    final resources = d['resources'] is PersonaJson ? d['resources'] as PersonaJson : const <String, Object?>{};
    final anyLineHasWarehouse = lines.any((line) {
      final entry = resources[line['id']];
      final wh = entry is PersonaJson ? entry['warehouseId'] : null;
      return wh is String && wh.trim().isNotEmpty;
    });
    final totalMoney = _sumLineAmounts(lines);
    final isPosted = (statuses[docId] ?? '').startsWith('POSTED');
    final isUnsaved = !isPosted || _dirtyDraftIds.contains(docId);
    return Focus(
      focusNode: detailPaneFocus,
      child: Column(
        key: ValueKey(docId),
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 6,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              AfButton(
                key: const ValueKey('chief_back_to_queue_btn'),
                onPressed: () => returnToQueue(pushHistory: true),
                child: const Text('Вернуться к очереди'),
              ),
              Text(
                d['docKind'] is String && (d['docKind'] as String).trim().isNotEmpty
                    ? draftDisplayLabel(d)
                    : 'Документ · ${draftDisplayLabel(d)}',
                key: const ValueKey('chief_detail_title'),
                softWrap: true,
              ),
              if (isUnsaved)
                const AfBadge(
                  'Не сохранено',
                  key: ValueKey('chief_detail_draft_status'),
                  role: 'tax.urgent',
                ),
              if (totalMoney != null)
                Text(
                  'Итого: ${totalMoney.formatDisplay()}',
                  key: const ValueKey('chief_detail_total'),
                  softWrap: true,
                ),
              AfButton(
                key: const ValueKey('chief_tsv_toggle_btn'),
                onPressed: () => setState(() {
                  _setTsvOpenForDraft(d, !_isTsvOpenForDraft(d));
                  _syncTsvControllerForActiveDraft();
                }),
                child: const Text('Вставить TSV'),
              ),
            ],
          ),
          if (hasDraftAttention(d))
            AfCard(
              key: const ValueKey('chief_detail_attention_banner'),
              child: Text(formatAttentionSummary(d), softWrap: true),
            ),
          if (_isTsvOpenForDraft(d))
            AfCard(
              key: const ValueKey('chief_tsv_panel'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  AfTextField(
                    key: const ValueKey('chief_tsv_input'),
                    controller: _tsvController,
                    maxLines: 4,
                    label: 'TSV складов (lineId\\twarehouseId\\titemVariantId)',
                    onChanged: (v) {
                      final k = _docRevKey(d);
                      if (v.isEmpty) {
                        _tsvTextByDocRev.remove(k);
                      } else {
                        _tsvTextByDocRev[k] = v;
                      }
                    },
                  ),
                  AfButton(
                    key: const ValueKey('chief_tsv_apply_btn'),
                    onPressed: () => _applyDimensionTsv(d),
                    child: const Text('Применить TSV'),
                  ),
                ],
              ),
            ),
          Row(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Text('Source document'),
                    for (final box in boxes)
                      if (fields.containsKey(box['field']))
                        AfButton(
                          onPressed: () => fields[box['field']]?.requestFocus(),
                          child: Text(box['label'] as String),
                        )
                      else if (lineById[box['lineId'] is String && (box['lineId'] as String).isNotEmpty
                          ? box['lineId'] as String
                          : (box['field'] is String ? box['field'] as String : '')]
                          case final matched?)
                        AfButton(
                          key: ValueKey(
                            'chief_ocr_line_${matched.$2['id'] as String}',
                          ),
                          onPressed: () {
                            final lid = matched.$2['id'] as String;
                            setState(() => _setFocusedLineForDraft(d, lid));
                            _lineFocusNode(lid, matched.$1).requestFocus();
                          },
                          child: Text((box['label'] as String?) ?? (matched.$2['id'] as String)),
                        ),
                  ],
                ),
              ),
              Expanded(
                flex: 2,
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(docId),
                    for (final n in nodes.where((n) => fields.containsKey(n['id'])))
                      AfTextField(
                        focusNode: fields[n['id']],
                        readOnly: true,
                        initialValue: d[n['id'] == 'doc_date' ? 'date' : 'number'] as String,
                        label: n['label'] as String,
                      ),
                    for (var i = 0; i < lines.length; i++) ...[
                      Builder(
                        builder: (_) {
                          final line = lines[i];
                          final lineId = (line['id'] as String?) ?? '';
                          final lineNo = lineNumberOf(line, i);
                          final lineIssueRaw = line['issueReason'];
                          final whIssue = _warehouseErrorForLine(
                            docId,
                            line,
                            resources,
                            anyLineHasWarehouse,
                          );
                          final lineIssue = lineIssueRaw is String && lineIssueRaw.trim().isNotEmpty
                              ? lineIssueRaw.trim()
                              : (whIssue.isNotEmpty
                                  ? whIssue
                                  : (attention != null && attention.lineNo == lineNo ? attention.reason : ''));
                          final isIssue = lineIssue.isNotEmpty;
                          final amountText = MoneyDto.fromJson(line['amount'] as PersonaJson).formatDisplay();
                          final lineText = '$lineId $amountText';
                          final selectedRes = resources[lineId];
                          return Focus(
                            key: ValueKey('chief_line_${docId}_$lineNo'),
                            focusNode: _lineFocusNode(lineId, lineNo),
                            onFocusChange: (hasFocus) {
                              if (hasFocus && lineId.isNotEmpty) {
                                _setFocusedLineForDraft(d, lineId);
                              }
                            },
                            child: isIssue
                                ? AfCard(
                                    child: Wrap(
                                      spacing: 8,
                                      runSpacing: 4,
                                      crossAxisAlignment: WrapCrossAlignment.center,
                                      children: [
                                        Text('Строка $lineNo', softWrap: true),
                                        const AfBadge('Требует внимания', role: 'status.danger'),
                                        Text(lineText, softWrap: true),
                                        Text(
                                          lineIssue,
                                          key: ValueKey('chief_line_issue_$lineNo'),
                                          softWrap: true,
                                        ),
                                        if (whIssue.isNotEmpty && lineId.isNotEmpty)
                                          Text(
                                            whIssue,
                                            key: ValueKey('chief_line_warehouse_error_$lineId'),
                                            softWrap: true,
                                          ),
                                        if (selectedRes is PersonaJson)
                                          Text(
                                            "Selected ${selectedRes['warehouseId']} / ${selectedRes['itemVariantId']}",
                                            key: ValueKey('chief_line_selected_$lineId'),
                                            softWrap: true,
                                          ),
                                      ],
                                    ),
                                  )
                                : Wrap(
                                    spacing: 8,
                                    runSpacing: 4,
                                    children: [
                                      Text(lineText, softWrap: true),
                                      if (selectedRes is PersonaJson)
                                        Text(
                                          "Selected ${selectedRes['warehouseId']} / ${selectedRes['itemVariantId']}",
                                          key: ValueKey('chief_line_selected_$lineId'),
                                          softWrap: true,
                                        ),
                                    ],
                                  ),
                          );
                        },
                      ),
                      if (lookup &&
                          (_focusedLineForDraft(d).isEmpty ||
                              _focusedLineForDraft(d) == lines[i]['id'])) ...[
                        const Text('Line dimensions'),
                        for (final r in (widget.page['dimensions'] as List<Object?>? ?? const <Object?>[])
                            .whereType<PersonaJson>())
                          AfButton(
                            key: ValueKey(
                              "chief_dim_pick_${lines[i]['id']}_${r['warehouse']}_${r['variant']}",
                            ),
                            onPressed: () => setState(() {
                              final lid = lines[i]['id'] as String;
                              _mutableResourcesOf(d)[lid] = {
                                'scopeKind': 'STOCK_SKU',
                                'warehouseId': r['warehouse'],
                                'itemVariantId': r['variant'],
                              };
                              _lineErrors[docId]?.remove(lid);
                              if (_lineErrors[docId]?.isEmpty ?? false) _lineErrors.remove(docId);
                              _dirtyDraftIds.add(docId);
                            }),
                            child: Text("${r['warehouse']} / ${r['variant']}"),
                          ),
                      ],
                    ],
                    for (final n in nodes.where(
                      (n) => n['queryRef'] != null && (n['id'] as String).endsWith('_preview'),
                    )) ...[
                      Text((n['columns'] as List<Object?>).cast<PersonaJson>().map((c) => c['title']).join(' · ')),
                      for (final row in (d[n['id']] as List<Object?>? ?? const <Object?>[]).whereType<PersonaJson>())
                        Text(
                          "${row['debit_account']} · ${row['credit_account']} · ${MoneyDto.fromJson(row['amount'] as PersonaJson).formatDisplay()}",
                        ),
                    ],
                    if (canPost)
                      Focus(
                        focusNode: widget.postTarget,
                        canRequestFocus: false,
                        child: AfButton(onPressed: post, child: const Text('Post document')),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.active) return const SizedBox();
    final activeDraft = _currentDraft;
    if (inDetailView && activeDraft != null) widget.bookmark(activeDraft['id'] as String);
    final blockingAttempts = _blockingAttemptsCount;
    final hasFilter = filter.trim().isNotEmpty || searchedFilter != null;
    final isAuthError = errorKind == QueueErrorKind.auth;
    final createAllowed = canCreateReceipt(
      pageCanCreate: canCreateDraft,
      hasPostingToolbar: canPost,
    );
    final emptyConfirmed = isQueueEmptyConfirmed(
      hasDraftsArray: hasDraftsArray,
      queueCount: queueCount,
      queueEmptyConfirmedFlag: queueEmptyConfirmedFlag,
      queueComplete: queueComplete,
      queueNeedsRefresh: _queueNeedsBaseRefresh,
      visibleQueueCount: queue.length,
      attemptsCount: blockingAttempts,
      hasError: error.isNotEmpty,
      loading: loading,
      hasFilter: hasFilter,
    );
    final queueState = resolveQueueState(
      hasError: error.isNotEmpty,
      loading: loading,
      hasFilter: hasFilter,
      visibleQueueCount: queue.length,
      blockingAttemptsCount: blockingAttempts,
      emptyConfirmed: emptyConfirmed,
      turnoverZero: turnoverZero,
      filteredRowsCount: results.length,
    );
    final completenessText = formatQueueCompleteness(
      queueState,
      queueComplete: queueComplete,
      queueEmptyConfirmedFlag: queueEmptyConfirmedFlag,
      queueCount: queueCount,
      loadedCount: queue.length,
    );
    return Focus(
      focusNode: host,
      autofocus: true,
      onKeyEvent: key,
      child: SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(schema['title'] as String, softWrap: true),
            if (!isAuthError)
              AfButton(
                onPressed: () {
                  setState(() => palette = true);
                  unawaited(search(''));
                },
                child: const Text('Command palette'),
              ),
            if (palette && !isAuthError) ...[
              AfTextField(
                autofocus: true,
                label: 'Search drafts',
                onChanged: (v) => unawaited(search(v)),
              ),
              for (final i in results)
                if ((i['key'] ?? i['id']) case final String targetId when targetId.isNotEmpty)
                  AfButton(
                    onPressed: () {
                      setState(() => palette = false);
                      unawaited(openDraftById(targetId, label: (i['label'] as String?) ?? ''));
                    },
                    child: Text((i['label'] as String?) ?? targetId),
                  ),
            ],
            if (error.isNotEmpty)
              AfCard(
                key: const ValueKey('chief_error_banner'),
                child: Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(error, softWrap: true),
                    if (errorSupportRef.isNotEmpty && !error.contains(errorSupportRef))
                      Text('Код обращения · $errorSupportRef', softWrap: true),
                    if (isAuthError)
                      AfButton(
                        key: const ValueKey('chief_request_access_btn'),
                        onPressed: _requestAccess,
                        child: const Text('Запросить доступ'),
                      ),
                    AfButton(
                      key: const ValueKey('chief_retry_btn'),
                      onPressed: loading ? null : retryLastFailed,
                      child: const Text('Повторить'),
                    ),
                  ],
                ),
              ),
            _queueHeader(
              emptyConfirmed,
              queueState: queueState,
              completenessText: completenessText,
              createAllowed: createAllowed,
            ),
            if (unsavedOpen && createAllowed && !isAuthError)
              UnsavedReceiptForm(
                draft: unsavedDraft,
                numberController: _unsavedNumber,
                dateController: _unsavedDate,
                counterpartyController: _unsavedCounterparty,
                sumController: _unsavedSum,
                noteController: _unsavedNote,
                orgId: widget.orgId ?? '',
                orgTitle: widget.orgTitle,
                period: widget.period,
                onChanged: (next) => setState(() {
                  if (next.counterparty != unsavedDraft.counterparty ||
                      next.partyId != unsavedDraft.partyId) {
                    _session.unsavedCounterpartyVersion++;
                  }
                  unsavedDraft = next;
                }),
                onClose: () => setState(() {
                  unsavedOpen = false;
                  supplierPickerOpen = false;
                }),
                onReset: () => setState(() {
                  _resetUnsavedControllers();
                  // C03: Preserve in-flight/uncertain supplier attempt across draft reset.
                  if (!supplierAttempt.hasPendingOrUncertain) {
                    _resetSupplierState();
                  }
                }),
                onOpenSupplierPicker:
                    _supplierApi == null ? null : _openSupplierPicker,
                hasPendingSupplier:
                    supplierAttempt.hasPendingOrUncertain || supplierAttempt.resultPendingSelection,
                supplierDisabledReason: _supplierDisabledReason,
              ),
            if (unsavedOpen &&
                supplierPickerOpen &&
                createAllowed &&
                !isAuthError &&
                _supplierDisabledReason == null)
              SupplierPickerPanel(
                state: supplierAttempt,
                nameController: _supplierName,
                fingerprintController: _supplierFingerprint,
                onNameChanged: (v) => setState(() {
                  supplierAttempt = supplierAttempt.copyWith(searchName: v);
                }),
                onFingerprintChanged: (v) => setState(() {
                  supplierAttempt = supplierAttempt.copyWith(dedupFingerprint: v);
                }),
                onMatch: () => unawaited(_matchSupplier()),
                onCreate: () => unawaited(_registerSupplier()),
                onConfirmCreate: () => unawaited(_registerSupplier(confirmCreate: true)),
                onReconcile: () => unawaited(_reconcileSupplierAttempt()),
                onRetrySameKey: () => unawaited(_registerSupplier(reuseAttemptKey: true)),
                onSelectCandidate: (c) => setState(() {
                  _applySupplierToDraft(c.partyId, c.name);
                  supplierAttempt = supplierAttempt.copyWith(
                    status: SupplierAttemptStatus.committed,
                    clearFrozen: true,
                    selectedPartyId: c.partyId,
                    selectedPartyName: c.name,
                    candidates: const <SupplierMatchCandidate>[],
                    resultPendingSelection: false,
                    note: 'Выбран подтверждённый поставщик.',
                  );
                  supplierPickerOpen = false;
                }),
                onCancel: () => setState(() => supplierPickerOpen = false),
              ),
            if (inDetailView && activeDraft != null && !isAuthError) document(activeDraft),
            if (section.isNotEmpty && !isAuthError) Text(section),
            if (!isAuthError)
              for (final entry in statuses.entries)
                if (!attempts.containsKey(entry.key) ||
                    attempts[entry.key]!.status == _PostAttemptStatus.pending)
                  Text('${entry.key} ${entry.value}', softWrap: true),
            if (!isAuthError)
              for (final entry in attempts.entries) _attemptCard(entry.key, entry.value),
          ],
        ),
      ),
    );
  }
}
