/// State and contracts for `cfo` management P&L (`L27a` / `Z193`).
///
/// Covers `aifina.cfo.mgmt_pnl` + `open_article`.
/// - Requires an injected [CfoMgmtPnlDataSource]; otherwise stays fail-closed
///   without `standalone_owner`, `lastDraft`, or synthetic data substitution.
/// - Filters strictly by `allowedDirectionIds` (direction scope before
///   aggregation); when narrowed to direction A, grand totals, direction B
///   labels, and previous export handles are hidden immediately.
/// - All money values are decimal minor-unit strings (zero `double`).
library;

import '../transport/aifina_transport.dart';

const String kCfoMgmtPnlScreenId = 'aifina.cfo.mgmt_pnl';
const String kCfoOpenArticleActionId = 'open_article';

const String kCfoMgmtPnlUnconfiguredMsg =
    'Источник управленческих доходов и расходов не подключён (граница поставки: HTTP/FRB маршрут cfo/mgmt_pnl с фильтром направления до агрегации отсутствует в sectionEndpoints persona.rs; локальный мост не содержит роли cfo). Действие «Раскрыть статью» закрыто без подстановки владельца.';
const String kCfoMgmtPnlForbiddenMsg =
    'Доступ к управленческому отчёту закрыт или отозван (требуется report.mgmt.read и допуск к направлению).';
const String kCfoMgmtPnlBasisDeniedMsg =
    'Доступ к основанию статьи запрещён. Поля закрытого документа скрыты.';
const String kCfoMgmtPnlExportDeniedMsg =
    'Прежняя выгрузка недоступна после сужения доступа до одного направления.';
const String kCfoMgmtPnlRevokedMsg =
    'Права доступа изменились. Прежние статьи и выгрузка закрыты; выполните повторный вход.';
const String kCfoMgmtPnlEmptySelectLabel = 'Сменить период';
const String kCfoMgmtPnlIncompleteNote =
    'Показана неполная выборка (последняя страница ещё не загружена). Вывод об итогах запрещён.';

final _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');
final _kIntStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,24})$');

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

String formatBpsPercentRu(String bpsRaw) {
  final t = bpsRaw.trim();
  if (!_kIntStrRe.hasMatch(t)) return '—';
  final bps = BigInt.parse(t);
  final whole = bps ~/ BigInt.from(100);
  final frac = (bps.abs() % BigInt.from(100));
  if (frac == BigInt.zero) return '$whole%';
  return '$whole.${frac.toString().padLeft(2, '0')}%';
}

enum CfoMgmtPnlStatus {
  idle,
  unconfigured,
  loading,
  loadingMore,
  ok,
  empty,
  forbidden,
  error,
}

final class CfoMgmtPnlArticleRow {
  const CfoMgmtPnlArticleRow({
    required this.articleId,
    required this.orgId,
    required this.period,
    required this.directionId,
    required this.directionLabel,
    required this.title,
    required this.amountRubMinor,
    required this.shareBps,
    this.basisAllowed = true,
    this.basisSummary = '',
    this.responsible = '',
  });

  final String articleId;
  final String orgId;
  final String period;
  final String directionId;
  final String directionLabel;
  final String title;
  final String amountRubMinor;
  final String shareBps;
  final bool basisAllowed;
  final String basisSummary;
  final String responsible;
}

final class CfoMgmtPnlResponse {
  const CfoMgmtPnlResponse({
    required this.orgId,
    required this.period,
    required this.canReadMgmt,
    required this.restrictedScope,
    required this.allowedDirectionIds,
    required this.complete,
    required this.items,
    this.revenueRubMinor,
    this.grandTotalRubMinor,
    this.exportRef,
    this.permissionsVersion = '',
    this.snapshotLabel = '',
    this.nextCursor,
  });

  final String orgId;
  final String period;
  final bool canReadMgmt;
  final bool restrictedScope;
  final List<String> allowedDirectionIds;
  final bool complete;
  final List<CfoMgmtPnlArticleRow> items;
  final String? revenueRubMinor;
  final String? grandTotalRubMinor;
  final String? exportRef;
  final String permissionsVersion;
  final String snapshotLabel;
  final String? nextCursor;
}

abstract interface class CfoMgmtPnlDataSource {
  Future<CfoMgmtPnlResponse> listArticles({
    required String orgId,
    required String period,
    String directionId = '',
    String? cursor,
    int limit = 25,
  });

  Future<CfoMgmtPnlArticleRow> openArticle({
    required String orgId,
    required String period,
    required String directionId,
    required String articleId,
  });

  Future<void> requestExport({
    required String orgId,
    required String exportRef,
  });
}

final class CfoMgmtPnlController {
  CfoMgmtPnlStatus status = CfoMgmtPnlStatus.idle;
  String boundOrgId = '';
  String selectedPeriod = '';
  String selectedDirectionId = '';
  String boundPermissionsVersion = '';
  String snapshotLabel = '';
  String errorMessage = '';
  String safeCode = '';
  String supportRef = '';
  String? nextCursor;
  bool complete = true;
  bool hasLoaded = false;
  bool canReadMgmt = false;
  bool restrictedScope = false;

  List<String> allowedDirectionIds = const <String>[];
  List<CfoMgmtPnlArticleRow> items = const <CfoMgmtPnlArticleRow>[];
  String? revenueRubMinor;
  String? grandTotalRubMinor;
  String? exportRef;

  String selectedArticleId = '';
  String focusReturnArticleId = '';
  CfoMgmtPnlArticleRow? openedArticle;
  String detailMessage = '';
  bool showPeriodPanel = false;

  int _seq = 0;

  bool get hasDetailOpen => selectedArticleId.isNotEmpty || showPeriodPanel;
  bool get isIncompleteSnapshot => hasLoaded && !complete;

  /// Never exposes grand total when scope is restricted to a subset of directions (`Z193`).
  String? get visibleGrandTotal => restrictedScope ? null : grandTotalRubMinor;

  /// Never exposes previous export handle when scope is restricted (`Z193`).
  String? get visibleExportRef => restrictedScope ? null : exportRef;

  List<CfoMgmtPnlArticleRow> get visibleItems {
    if (status == CfoMgmtPnlStatus.forbidden || !canReadMgmt) {
      return const <CfoMgmtPnlArticleRow>[];
    }
    return items
        .where(
          (r) =>
              r.orgId == boundOrgId &&
              allowedDirectionIds.contains(r.directionId) &&
              (selectedDirectionId.isEmpty || r.directionId == selectedDirectionId),
        )
        .toList(growable: false);
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _seq++;
    boundOrgId = orgId;
    selectedPeriod = period;
    selectedDirectionId = '';
    boundPermissionsVersion = permissionsVersion;
    _wipeData();
    status = CfoMgmtPnlStatus.idle;
  }

  void clearOnRevocation({String code = 'aifina.auth.permission_denied'}) {
    _seq++;
    _wipeData();
    status = CfoMgmtPnlStatus.forbidden;
    errorMessage = kCfoMgmtPnlRevokedMsg;
    safeCode = code;
  }

  void _wipeData() {
    snapshotLabel = '';
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    nextCursor = null;
    complete = true;
    hasLoaded = false;
    canReadMgmt = false;
    restrictedScope = false;
    allowedDirectionIds = const <String>[];
    items = const <CfoMgmtPnlArticleRow>[];
    revenueRubMinor = null;
    grandTotalRubMinor = null;
    exportRef = null;
    selectedArticleId = '';
    focusReturnArticleId = '';
    openedArticle = null;
    detailMessage = '';
    showPeriodPanel = false;
  }

  void openPeriodPanel() {
    if (!canReadMgmt || status == CfoMgmtPnlStatus.forbidden) return;
    selectedArticleId = '';
    openedArticle = null;
    showPeriodPanel = true;
  }

  void updatePeriod(String period) {
    if (status == CfoMgmtPnlStatus.forbidden) return;
    selectedPeriod = period.trim();
  }

  void closePanel() {
    selectedArticleId = '';
    openedArticle = null;
    detailMessage = '';
    showPeriodPanel = false;
  }

  void resetFilterAndClearError() {
    selectedDirectionId = '';
    detailMessage = '';
    selectedArticleId = '';
    openedArticle = null;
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

  Future<void> loadArticles(
    CfoMgmtPnlDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    String directionId = '',
    bool loadMore = false,
    required void Function() onChanged,
  }) async {
    if (orgId.isEmpty || source == null) {
      _seq++;
      _wipeData();
      boundOrgId = orgId;
      selectedPeriod = period;
      boundPermissionsVersion = permissionsVersion;
      status = CfoMgmtPnlStatus.unconfigured;
      errorMessage = kCfoMgmtPnlUnconfiguredMsg;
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
    final effectiveDir = directionId.trim();
    selectedPeriod = effectivePeriod;
    selectedDirectionId = effectiveDir;

    final cursor = loadMore ? nextCursor : null;
    if (loadMore && (cursor == null || cursor.isEmpty)) return;

    final seq = ++_seq;
    status = loadMore ? CfoMgmtPnlStatus.loadingMore : CfoMgmtPnlStatus.loading;
    errorMessage = '';
    safeCode = '';
    supportRef = '';
    onChanged();

    try {
      final resp = await source.listArticles(
        orgId: orgId,
        period: effectivePeriod,
        directionId: effectiveDir,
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
      canReadMgmt = resp.canReadMgmt;
      restrictedScope = resp.restrictedScope;
      snapshotLabel = resp.snapshotLabel;
      complete = resp.complete;
      hasLoaded = true;

      if (!resp.canReadMgmt) {
        _wipeData();
        status = CfoMgmtPnlStatus.forbidden;
        errorMessage = kCfoMgmtPnlForbiddenMsg;
        onChanged();
        return;
      }

      final allowed = List<String>.unmodifiable(resp.allowedDirectionIds);
      allowedDirectionIds = allowed;
      revenueRubMinor = resp.revenueRubMinor;
      grandTotalRubMinor = resp.restrictedScope ? null : resp.grandTotalRubMinor;
      exportRef = resp.restrictedScope ? null : resp.exportRef;

      final filtered = resp.items.where(
        (r) =>
            r.orgId == orgId &&
            allowed.contains(r.directionId) &&
            (effectiveDir.isEmpty || r.directionId == effectiveDir),
      );
      items = List<CfoMgmtPnlArticleRow>.unmodifiable(<CfoMgmtPnlArticleRow>[
        if (loadMore) ...items,
        ...filtered,
      ]);
      nextCursor = resp.nextCursor;
      if (selectedArticleId.isNotEmpty &&
          !visibleItems.any((r) => r.articleId == selectedArticleId)) {
        selectedArticleId = '';
        openedArticle = null;
      }
      status = visibleItems.isEmpty ? CfoMgmtPnlStatus.empty : CfoMgmtPnlStatus.ok;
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
        status = CfoMgmtPnlStatus.error;
        errorMessage = 'Не удалось загрузить управленческий отчёт.';
        safeCode = _safeProblemCode(e);
        supportRef = _safeSupportRef(e);
      }
    }
    onChanged();
  }

  Future<void> openArticle(
    CfoMgmtPnlDataSource? source, {
    required String orgId,
    required CfoMgmtPnlArticleRow row,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null || !canReadMgmt) return;
    if (row.orgId != orgId || !allowedDirectionIds.contains(row.directionId)) {
      selectedArticleId = '';
      openedArticle = null;
      detailMessage = kCfoMgmtPnlForbiddenMsg;
      onChanged();
      return;
    }
    final seq = _seq;
    showPeriodPanel = false;
    selectedArticleId = row.articleId;
    focusReturnArticleId = row.articleId;
    detailMessage = '';
    onChanged();

    try {
      final detail = await source.openArticle(
        orgId: orgId,
        period: row.period,
        directionId: row.directionId,
        articleId: row.articleId,
      );
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (detail.orgId != orgId || !allowedDirectionIds.contains(detail.directionId)) {
        selectedArticleId = '';
        openedArticle = null;
        detailMessage = kCfoMgmtPnlForbiddenMsg;
      } else if (!detail.basisAllowed) {
        openedArticle = CfoMgmtPnlArticleRow(
          articleId: detail.articleId,
          orgId: detail.orgId,
          period: detail.period,
          directionId: detail.directionId,
          directionLabel: detail.directionLabel,
          title: detail.title,
          amountRubMinor: detail.amountRubMinor,
          shareBps: detail.shareBps,
          basisAllowed: false,
          responsible: detail.responsible,
        );
        detailMessage = kCfoMgmtPnlBasisDeniedMsg;
      } else {
        openedArticle = detail;
      }
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      if (_isAuthFailure(e)) {
        openedArticle = null;
        selectedArticleId = '';
        detailMessage = kCfoMgmtPnlForbiddenMsg;
      } else {
        detailMessage = 'Не удалось раскрыть статью.';
      }
    }
    onChanged();
  }

  Future<void> requestExport(
    CfoMgmtPnlDataSource? source, {
    required String orgId,
    required String exportRefId,
    required String permissionsVersion,
    required void Function() onChanged,
  }) async {
    if (source == null || restrictedScope || exportRef == null || exportRef != exportRefId) {
      detailMessage = kCfoMgmtPnlExportDeniedMsg;
      onChanged();
      return;
    }
    final seq = _seq;
    try {
      await source.requestExport(orgId: orgId, exportRef: exportRefId);
      if (_isStale(seq, orgId, permissionsVersion)) return;
      detailMessage = 'Выгрузка запрошена.';
    } catch (e) {
      if (_isStale(seq, orgId, permissionsVersion)) return;
      detailMessage = kCfoMgmtPnlExportDeniedMsg;
    }
    onChanged();
  }
}
