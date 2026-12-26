import 'package:aifina_ui/aifina_ui.dart';

import '../transport/aifina_transport.dart';

const String kSearchSchemaV1 = 'aifina.search/v1';
const int kGlobalPalettePageSize = 3;

/// Canonical direction scope matching `canonical_direction_scope` in `aifina-studio`.
String canonicalDirectionScope(String raw) {
  final trimmed = raw.trim();
  if (trimmed.isEmpty) return '';
  if (trimmed == '*') return '*';
  final dirs = trimmed
      .split(',')
      .map((part) => part.trim())
      .where((part) => part.isNotEmpty)
      .toSet()
      .toList()
    ..sort();
  return dirs.join(',');
}

enum GlobalPaletteItemKind { document, command, legacyDraft }

enum GlobalPaletteStatus {
  idle,
  loading,
  ok,
  empty,
  incomplete,
  legacyLimited,
  cursorMismatch,
  forbidden,
  error,
}

final class GlobalPaletteScope {
  const GlobalPaletteScope({
    required this.orgId,
    required this.role,
    required this.permissionsVersion,
    required this.directionScope,
    required this.snapshotEpoch,
  });

  final String orgId;
  final String role;
  final String permissionsVersion;
  final String directionScope;
  final int snapshotEpoch;

  static GlobalPaletteScope? fromJson(Object? raw) {
    if (raw is! PersonaJson) return null;
    final orgId = raw['orgId'];
    final role = raw['role'];
    final permVer = raw['permissionsVersion'];
    final dirScope = raw['directionScope'];
    final snapEpoch = raw['snapshotEpoch'];
    if (orgId is! String ||
        role is! String ||
        permVer is! String ||
        dirScope is! String ||
        snapEpoch is! int) {
      return null;
    }
    return GlobalPaletteScope(
      orgId: orgId,
      role: role,
      permissionsVersion: permVer,
      directionScope: dirScope,
      snapshotEpoch: snapEpoch,
    );
  }
}

final class GlobalPaletteItem {
  const GlobalPaletteItem({
    required this.kind,
    required this.key,
    required this.label,
    required this.version,
    required this.role,
    required this.routeKey,
    this.screenId = '',
    this.actionId = '',
    this.moduleId = '',
    this.moduleVersion = 0,
    this.shortcutLabel = '',
    this.isLegacy = false,
  });

  final GlobalPaletteItemKind kind;
  final String key;
  final String label;
  final int version;
  final String role;
  final String routeKey;
  final String screenId;
  final String actionId;
  final String moduleId;
  final int moduleVersion;
  final String shortcutLabel;
  final bool isLegacy;

  bool get isExtensionBound => moduleId.trim().isNotEmpty || moduleVersion > 0;

  String get identityKey => '${kind.name}:$key';

  String get kindLabel => switch (kind) {
    GlobalPaletteItemKind.document => 'Документ',
    GlobalPaletteItemKind.command => 'Команда',
    GlobalPaletteItemKind.legacyDraft => 'Черновик',
  };

  String get allowedActionLabel => switch (kind) {
    GlobalPaletteItemKind.document => 'Открыть документ',
    GlobalPaletteItemKind.command => 'Перейти без выполнения',
    GlobalPaletteItemKind.legacyDraft => 'Открыть черновик',
  };

  bool isAllowedFor({
    required String activeRole,
    required List<String> allowedSections,
  }) {
    if (activeRole.isEmpty || key.trim().isEmpty) return false;
    switch (kind) {
      case GlobalPaletteItemKind.legacyDraft:
        return activeRole == 'chief_accountant';
      case GlobalPaletteItemKind.document:
        if (role != activeRole) return false;
        if (routeKey.isNotEmpty &&
            allowedSections.isNotEmpty &&
            !allowedSections.contains(routeKey)) {
          return false;
        }
        return true;
      case GlobalPaletteItemKind.command:
        if (role != activeRole) return false;
        if (screenId.trim().isEmpty || actionId.trim().isEmpty) return false;
        if (routeKey.trim().isEmpty || !allowedSections.contains(routeKey)) {
          return false;
        }
        return true;
    }
  }
}

final class GlobalPalettePage {
  const GlobalPalettePage({
    required this.isLegacy,
    required this.status,
    required this.items,
    this.nextCursor,
    this.scope,
    this.errorDetail = '',
  });

  final bool isLegacy;
  final String status;
  final List<GlobalPaletteItem> items;
  final String? nextCursor;
  final GlobalPaletteScope? scope;
  final String errorDetail;

  static GlobalPalettePage parse(PersonaJson raw, {required String activeRole}) {
    final schemaVersion = raw['schemaVersion'];
    if (schemaVersion == null) {
      final rawItems = raw['items'];
      if (rawItems is! List<Object?>) {
        return const GlobalPalettePage(
          isLegacy: true,
          status: 'error',
          items: <GlobalPaletteItem>[],
          errorDetail: 'Некорректный ответ поиска.',
        );
      }
      final parsed = <GlobalPaletteItem>[];
      for (final entry in rawItems) {
        if (entry is! PersonaJson) continue;
        final id = (entry['id'] is String ? entry['id'] as String : '').trim();
        final label = (entry['label'] is String ? entry['label'] as String : '').trim();
        if (id.isEmpty || label.isEmpty) continue;
        parsed.add(
          GlobalPaletteItem(
            kind: GlobalPaletteItemKind.legacyDraft,
            key: id,
            label: label,
            version: 0,
            role: activeRole,
            routeKey: 'primary_docs',
            isLegacy: true,
          ),
        );
      }
      return GlobalPalettePage(
        isLegacy: true,
        status: parsed.isEmpty ? 'empty' : 'ok',
        items: parsed,
      );
    }

    if (schemaVersion != kSearchSchemaV1) {
      return const GlobalPalettePage(
        isLegacy: false,
        status: 'error',
        items: <GlobalPaletteItem>[],
        errorDetail: 'Неподдерживаемая версия ответа поиска.',
      );
    }

    final scope = GlobalPaletteScope.fromJson(raw['scope']);
    if (scope == null) {
      return const GlobalPalettePage(
        isLegacy: false,
        status: 'error',
        items: <GlobalPaletteItem>[],
        errorDetail: 'Ответ поиска не содержит подтверждённую область.',
      );
    }

    final status = raw['status'] is String ? (raw['status'] as String).trim() : '';
    if (status != 'ok' &&
        status != 'empty' &&
        status != 'incomplete' &&
        status != 'forbidden') {
      return const GlobalPalettePage(
        isLegacy: false,
        status: 'error',
        items: <GlobalPaletteItem>[],
        errorDetail: 'Неизвестный статус ответа поиска.',
      );
    }

    final rawItems = raw['items'];
    if (rawItems is! List<Object?>) {
      return const GlobalPalettePage(
        isLegacy: false,
        status: 'error',
        items: <GlobalPaletteItem>[],
        errorDetail: 'Некорректный список результатов поиска.',
      );
    }

    final parsed = <GlobalPaletteItem>[];
    for (final entry in rawItems) {
      if (entry is! PersonaJson) continue;
      final kindRaw = entry['kind'];
      final kind = switch (kindRaw) {
        'document' => GlobalPaletteItemKind.document,
        'command' => GlobalPaletteItemKind.command,
        _ => null,
      };
      if (kind == null) continue;
      final key = (entry['key'] is String ? entry['key'] as String : '').trim();
      final label = (entry['label'] is String ? entry['label'] as String : '').trim();
      final version = entry['version'] is int ? entry['version'] as int : 0;
      final role = (entry['role'] is String ? entry['role'] as String : '').trim();
      final routeKey = (entry['routeKey'] is String ? entry['routeKey'] as String : '').trim();
      final screenId = (entry['screenId'] is String ? entry['screenId'] as String : '').trim();
      final actionId = (entry['actionId'] is String ? entry['actionId'] as String : '').trim();
      final moduleId = (entry['moduleId'] is String ? entry['moduleId'] as String : '').trim();
      final rawModVer = entry['moduleVersion'];
      final moduleVersion = rawModVer is int && rawModVer > 0 ? rawModVer : 0;
      final shortcutLabel = (entry['shortcutLabel'] is String ? entry['shortcutLabel'] as String : '').trim();
      if (key.isEmpty || label.isEmpty || role.isEmpty) continue;
      parsed.add(
        GlobalPaletteItem(
          kind: kind,
          key: key,
          label: label,
          version: version,
          role: role,
          routeKey: routeKey,
          screenId: screenId,
          actionId: actionId,
          moduleId: moduleId,
          moduleVersion: moduleVersion,
          shortcutLabel: shortcutLabel,
        ),
      );
    }

    final rawCursor = raw['nextCursor'];
    final nextCursor = rawCursor is String && rawCursor.trim().isNotEmpty
        ? rawCursor.trim()
        : null;
    return GlobalPalettePage(
      isLegacy: false,
      status: status,
      items: parsed,
      nextCursor: nextCursor,
      scope: scope,
    );
  }
}

final class SearchRequestTicket {
  const SearchRequestTicket({
    required this.contextEpoch,
    required this.requestSeq,
    required this.query,
    required this.isContinuation,
    this.cursorUsed,
  });

  final int contextEpoch;
  final int requestSeq;
  final String query;
  final bool isContinuation;
  final String? cursorUsed;
}

/// Host-side search state kept outside destroyed panel widgets so resizes
/// (1365 / 1366 / 1367 px) and document round-trips preserve query/items/cursor,
/// while context switches (`A -> B -> A`), role/module changes, expiry, pause,
/// and revocation wipe all prior text and results immediately.
final class GlobalPaletteSession {
  int _contextEpoch = 0;
  int _requestSeq = 0;
  String _activeOrgId = '';
  String _activeRole = '';
  String _activePermissionsVersion = '';
  String _activeModuleEpoch = '';
  String _activeDirectionScope = '';
  String _query = '';
  List<GlobalPaletteItem> _items = <GlobalPaletteItem>[];
  String? _nextCursor;
  GlobalPaletteStatus _status = GlobalPaletteStatus.idle;
  String _errorMessage = '';
  String _supportRef = '';
  String _notice = '';
  String _selectedKey = '';
  bool _isLegacyLimited = false;

  int get contextEpoch => _contextEpoch;
  int get requestSeq => _requestSeq;
  String get activeOrgId => _activeOrgId;
  String get activeRole => _activeRole;
  String get activePermissionsVersion => _activePermissionsVersion;
  String get activeModuleEpoch => _activeModuleEpoch;
  String get activeDirectionScope => _activeDirectionScope;
  String get query => _query;
  List<GlobalPaletteItem> get items => List<GlobalPaletteItem>.unmodifiable(_items);
  String? get nextCursor => _nextCursor;
  GlobalPaletteStatus get status => _status;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;
  String get notice => _notice;
  String get selectedKey => _selectedKey;
  bool get isLegacyLimited => _isLegacyLimited;

  void _wipeResultsAndQuery() {
    _query = '';
    _items = <GlobalPaletteItem>[];
    _nextCursor = null;
    _status = GlobalPaletteStatus.idle;
    _errorMessage = '';
    _supportRef = '';
    _notice = '';
    _selectedKey = '';
    _isLegacyLimited = false;
  }

  /// Switch organization, role, permissions version, module epoch, or direction scope.
  /// Always bumps `contextEpoch` (fencing late responses even across `A -> B -> A`).
  void switchContext({
    required String orgId,
    required String role,
    required String permissionsVersion,
    required String moduleEpoch,
    String directionScope = '',
  }) {
    _contextEpoch++;
    _requestSeq++;
    _activeOrgId = orgId;
    _activeRole = role;
    _activePermissionsVersion = permissionsVersion;
    _activeModuleEpoch = moduleEpoch;
    _activeDirectionScope = canonicalDirectionScope(directionScope);
    _wipeResultsAndQuery();
  }

  /// Update direction scope; wipes query, results, cursors, and selection immediately.
  void updateDirectionScope(String nextDirectionScope) {
    final canonical = canonicalDirectionScope(nextDirectionScope);
    if (_activeDirectionScope == canonical) return;
    _contextEpoch++;
    _requestSeq++;
    _activeDirectionScope = canonical;
    _wipeResultsAndQuery();
    _notice = 'Выбранное направление изменилось. Повторите поиск.';
  }

  /// Update module generation (`v3 -> v4` or disabled); invalidates cursors and late replies.
  void updateModuleEpoch(String nextModuleEpoch) {
    if (_activeModuleEpoch == nextModuleEpoch) return;
    _contextEpoch++;
    _requestSeq++;
    _activeModuleEpoch = nextModuleEpoch;
    _nextCursor = null;
    _items = <GlobalPaletteItem>[];
    _selectedKey = '';
    _status = GlobalPaletteStatus.idle;
    _errorMessage = '';
    _supportRef = '';
    _notice = 'Активный модуль изменился. Повторите поиск.';
  }

  /// Drops stale extension commands when registry entries change or are revoked,
  /// fencing in-flight replies while keeping unrelated items and query intact.
  bool pruneStaleExtensionCommands(
    bool Function(GlobalPaletteItem item) isExtensionItemActive, {
    String? notice,
  }) {
    final before = _items.length;
    final filtered = <GlobalPaletteItem>[];
    var removedSelected = false;
    for (final item in _items) {
      if (item.isExtensionBound && !isExtensionItemActive(item)) {
        if (_selectedKey == item.key) removedSelected = true;
        continue;
      }
      filtered.add(item);
    }
    if (filtered.length == before) return false;
    _contextEpoch++;
    _requestSeq++;
    _items = filtered;
    _nextCursor = null;
    if (removedSelected) _selectedKey = '';
    if (notice != null && notice.isNotEmpty) _notice = notice;
    return true;
  }

  /// Clear all query text, results, cursors, and selection on revocation (`p8`), expiry `T`, or pause.
  void clearOnRevocationOrPause({String newPermissionsVersion = ''}) {
    _contextEpoch++;
    _requestSeq++;
    _activePermissionsVersion = newPermissionsVersion;
    _wipeResultsAndQuery();
  }

  void setQueryDraft(String nextQuery) {
    if (_query == nextQuery) return;
    _requestSeq++;
    _query = nextQuery;
    // Changing the query invalidates any continuation cursor immediately.
    _nextCursor = null;
    _selectedKey = '';
    _notice = '';
  }

  SearchRequestTicket beginSearch(String rawQuery) {
    _requestSeq++;
    _query = rawQuery;
    _items = <GlobalPaletteItem>[];
    _nextCursor = null;
    _selectedKey = '';
    _errorMessage = '';
    _supportRef = '';
    _notice = '';
    _isLegacyLimited = false;
    _status = GlobalPaletteStatus.loading;
    return SearchRequestTicket(
      contextEpoch: _contextEpoch,
      requestSeq: _requestSeq,
      query: rawQuery,
      isContinuation: false,
    );
  }

  SearchRequestTicket? beginLoadMore() {
    final cursor = _nextCursor;
    if (cursor == null || cursor.isEmpty || _status == GlobalPaletteStatus.loading) {
      return null;
    }
    _requestSeq++;
    _errorMessage = '';
    _supportRef = '';
    _status = GlobalPaletteStatus.loading;
    return SearchRequestTicket(
      contextEpoch: _contextEpoch,
      requestSeq: _requestSeq,
      query: _query,
      isContinuation: true,
      cursorUsed: cursor,
    );
  }

  bool _isTicketCurrent(SearchRequestTicket ticket) =>
      ticket.contextEpoch == _contextEpoch && ticket.requestSeq == _requestSeq;

  /// Accepts a response only when ticket epoch/seq and returned scope match live state.
  /// Returns `true` if applied, `false` if dropped as stale/cross-scope.
  bool acceptResponse(
    SearchRequestTicket ticket,
    GlobalPalettePage page, {
    required String expectedOrgId,
    required String expectedRole,
    required String expectedPermissionsVersion,
    String expectedDirectionScope = '',
  }) {
    if (!_isTicketCurrent(ticket)) return false;
    if (ticket.isContinuation && ticket.cursorUsed == null) return false;

    if (page.status == 'error') {
      _nextCursor = null;
      _status = GlobalPaletteStatus.error;
      _errorMessage = page.errorDetail.isNotEmpty
          ? page.errorDetail
          : 'Не удалось прочитать результаты поиска.';
      return true;
    }

    if (page.status == 'forbidden') {
      _wipeResultsAndQuery();
      _status = GlobalPaletteStatus.forbidden;
      _errorMessage = 'Поиск недоступен для текущей роли или срока назначения.';
      return true;
    }

    if (!page.isLegacy) {
      final scope = page.scope;
      if (scope == null) {
        _nextCursor = null;
        _status = GlobalPaletteStatus.error;
        _errorMessage = 'Ответ поиска не содержит подтверждённую область.';
        return true;
      }
      final orgMismatch = expectedOrgId.isNotEmpty && scope.orgId != expectedOrgId;
      final roleMismatch = expectedRole.isNotEmpty && scope.role != expectedRole;
      final permMismatch = expectedPermissionsVersion.isNotEmpty &&
          scope.permissionsVersion != expectedPermissionsVersion;
      final expectedDir = canonicalDirectionScope(expectedDirectionScope);
      final dirMismatch = expectedDir.isNotEmpty &&
          canonicalDirectionScope(scope.directionScope) != expectedDir;
      if (orgMismatch || roleMismatch || permMismatch || dirMismatch) {
        // Drop foreign/stale-scope payload without mutating newer valid state.
        return false;
      }
    }

    final seen = <String>{
      if (ticket.isContinuation)
        for (final existing in _items) existing.identityKey,
    };
    final merged = ticket.isContinuation
        ? List<GlobalPaletteItem>.from(_items)
        : <GlobalPaletteItem>[];
    for (final item in page.items) {
      if (seen.add(item.identityKey)) {
        merged.add(item);
      }
    }

    _items = merged;
    _nextCursor = page.isLegacy ? null : page.nextCursor;
    _isLegacyLimited = page.isLegacy;
    _errorMessage = '';
    _supportRef = '';
    if (page.status == 'incomplete') {
      _status = GlobalPaletteStatus.incomplete;
    } else if (page.isLegacy) {
      _status = _items.isEmpty ? GlobalPaletteStatus.empty : GlobalPaletteStatus.legacyLimited;
    } else if (page.status == 'empty' || _items.isEmpty) {
      _status = GlobalPaletteStatus.empty;
    } else {
      _status = GlobalPaletteStatus.ok;
    }
    return true;
  }

  bool handleFailure(
    SearchRequestTicket ticket, {
    required bool isAuth,
    required bool isCursorMismatch,
    required String message,
    String supportRef = '',
  }) {
    if (!_isTicketCurrent(ticket)) return false;
    if (isAuth) {
      _wipeResultsAndQuery();
      _status = GlobalPaletteStatus.forbidden;
      _errorMessage = message;
      _supportRef = supportRef;
      return true;
    }
    if (isCursorMismatch) {
      _items = <GlobalPaletteItem>[];
      _nextCursor = null;
      _selectedKey = '';
      _status = GlobalPaletteStatus.cursorMismatch;
      _errorMessage = message;
      _supportRef = supportRef;
      return true;
    }
    _nextCursor = null;
    _status = GlobalPaletteStatus.error;
    _errorMessage = message;
    _supportRef = supportRef;
    return true;
  }

  void setNotice(String text) => _notice = text;

  void selectItem(GlobalPaletteItem item) {
    _selectedKey = item.key;
  }

  void markOpenRejected(String message, {String supportRef = ''}) {
    _errorMessage = message;
    _supportRef = supportRef;
  }
}

class GlobalPalettePanel extends StatelessWidget {
  const GlobalPalettePanel({
    super.key,
    required this.session,
    required this.queryController,
    required this.queryFocus,
    required this.rowFocusFor,
    required this.allowedSections,
    required this.onQueryChanged,
    required this.onSubmit,
    required this.onLoadMore,
    required this.onRestart,
    required this.onOpenItem,
    required this.onOpenHelp,
    this.isItemAllowed,
    this.extraSection,
  });

  final GlobalPaletteSession session;
  final TextEditingController queryController;
  final FocusNode queryFocus;
  final FocusNode Function(String itemKey) rowFocusFor;
  final List<String> allowedSections;
  final ValueChanged<String> onQueryChanged;
  final VoidCallback onSubmit;
  final VoidCallback onLoadMore;
  final VoidCallback onRestart;
  final ValueChanged<GlobalPaletteItem> onOpenItem;
  final VoidCallback onOpenHelp;
  final bool Function(GlobalPaletteItem item)? isItemAllowed;
  final Widget? extraSection;

  @override
  Widget build(BuildContext context) {
    final items = session.items;
    final status = session.status;
    return AfCard(
      key: const ValueKey('global_palette_panel'),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 8,
        children: [
          const Text(
            'Найти раздел, документ или команду',
            key: ValueKey('global_palette_heading'),
            softWrap: true,
          ),
          AfTextField(
            key: const ValueKey('global_palette_query_field'),
            controller: queryController,
            focusNode: queryFocus,
            label: 'Поиск по номеру, названию, контрагенту или «оборотка»',
            onChanged: onQueryChanged,
            onEditingComplete: onSubmit,
          ),
          Wrap(
            spacing: 8,
            runSpacing: 6,
            children: [
              AfButton(
                key: const ValueKey('global_palette_submit_btn'),
                onPressed: onSubmit,
                child: const Text('Найти'),
              ),
              AfButton(
                key: const ValueKey('global_palette_help_btn'),
                onPressed: onOpenHelp,
                child: const Text('Помощь'),
              ),
            ],
          ),
          if (session.isLegacyLimited)
            const AfCard(
              key: ValueKey('global_palette_legacy_notice'),
              child: Text(
                'Ответ старого формата: показаны только черновики первичных документов (ограниченная область).',
                softWrap: true,
              ),
            ),
          if (session.notice.isNotEmpty)
            AfCard(
              key: const ValueKey('global_palette_notice'),
              child: Text(session.notice, softWrap: true),
            ),
          if (status == GlobalPaletteStatus.loading)
            const Text(
              'Загрузка результатов…',
              key: ValueKey('global_palette_loading'),
              softWrap: true,
            ),
          if (status == GlobalPaletteStatus.empty)
            const Text(
              'Совпадений не найдено.',
              key: ValueKey('global_palette_empty'),
              softWrap: true,
            ),
          if (status == GlobalPaletteStatus.incomplete)
            const AfCard(
              key: ValueKey('global_palette_incomplete'),
              child: Text(
                'Чтение неполное: показана часть результатов. Повторите запрос.',
                softWrap: true,
              ),
            ),
          if (status == GlobalPaletteStatus.cursorMismatch)
            AfCard(
              key: const ValueKey('global_palette_cursor_mismatch'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    session.errorMessage.isNotEmpty
                        ? session.errorMessage
                        : 'Область поиска изменилась. Продолжение сброшено.',
                    softWrap: true,
                  ),
                  AfButton(
                    key: const ValueKey('global_palette_restart_btn'),
                    onPressed: onRestart,
                    child: const Text('Начать заново'),
                  ),
                ],
              ),
            ),
          if (status == GlobalPaletteStatus.forbidden ||
              status == GlobalPaletteStatus.error ||
              (session.errorMessage.isNotEmpty &&
                  status != GlobalPaletteStatus.cursorMismatch))
            AfCard(
              key: const ValueKey('global_palette_error'),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                spacing: 6,
                children: [
                  Text(
                    session.errorMessage.isNotEmpty
                        ? session.errorMessage
                        : 'Не удалось выполнить поиск.',
                    softWrap: true,
                  ),
                  if (session.supportRef.isNotEmpty)
                    Text('Код обращения · ${session.supportRef}', softWrap: true),
                  Wrap(
                    spacing: 8,
                    runSpacing: 6,
                    children: [
                      AfButton(
                        key: const ValueKey('global_palette_retry_btn'),
                        onPressed: onRestart,
                        child: const Text('Повторить'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
          if (items.isNotEmpty)
            Column(
              key: const ValueKey('global_palette_results'),
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 6,
              children: [
                for (final item in items)
                  _buildRow(item),
              ],
            ),
          if (session.nextCursor != null &&
              status != GlobalPaletteStatus.loading &&
              status != GlobalPaletteStatus.cursorMismatch &&
              status != GlobalPaletteStatus.forbidden)
            AfButton(
              key: const ValueKey('global_palette_load_more_btn'),
              onPressed: onLoadMore,
              child: const Text('Показать ещё'),
            ),
          if (extraSection != null) extraSection!,
        ],
      ),
    );
  }

  Widget _buildRow(GlobalPaletteItem item) {
    final allowed = isItemAllowed != null
        ? isItemAllowed!(item)
        : item.isAllowedFor(
            activeRole: session.activeRole,
            allowedSections: allowedSections,
          );
    final selected = session.selectedKey == item.key;
    final actionText = allowed ? item.allowedActionLabel : 'Недоступно';
    return AfButton(
      key: ValueKey('global_palette_row_${item.key}'),
      focusNode: rowFocusFor(item.key),
      selected: selected,
      primary: selected,
      onPressed: () => onOpenItem(item),
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Text(
              '${item.kindLabel} · ${item.label}${item.isExtensionBound ? ' (v${item.moduleVersion})' : ''}',
              softWrap: true,
            ),
            if (item.isExtensionBound && item.shortcutLabel.isNotEmpty)
              Text(
                'Клавиша · ${item.shortcutLabel}',
                softWrap: true,
              ),
            Text(
              'Действие · $actionText',
              softWrap: true,
            ),
          ],
        ),
      ),
    );
  }
}
