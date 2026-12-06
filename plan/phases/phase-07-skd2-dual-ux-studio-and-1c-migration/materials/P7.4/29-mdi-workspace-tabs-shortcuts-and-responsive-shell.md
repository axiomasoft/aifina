# P7.4 · Материал #29 — `MdiWorkspaceHost` (LRU 20–50+ вкладок `< 16 ms`), Split-View `detail-split`, глобальные шорткаты Zero Tab-Traps, OKLCH `DisplayP3` и адаптивный Mobile/Tablet Shell

> **Карточка задачи:** [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](../../P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md)
> **Нормативные спеки (АБСОЛЮТНЫЙ ПРИОРИТЕТ):** [`v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`v2/07`](../../../../specs/v2/07-wasm-javy-sep1865-bridge-and-flutter-frb.md) · [`v2/08`](../../../../specs/v2/08-managed-forms-protocol-and-axdatagrid.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Статус:** Самодостаточный механический чертёж для исполнителя `P7.4` (двухуровневый MDI LRU-пул, 2-панельный `detail-split`, `PrefetchRingBuffer <= 50 ms`, клавиатурная машина, OKLCH 16-iter gamut-mapping и мобильный 4-вкладочный shell).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Точное соответствие `P7.4 §2 Locked Write Set`

| Слой | Файлы в `§2 Locked Write Set` | Зона ответственности |
|---|---|---|
| **Rust Core (`aifina-studio`)** | `crates/aifina-rs/crates/aifina-studio/src/{axf_compiler.rs,lib.rs}`, `src/personas/{owner_cockpit_schema.rs,chief_workbench_schema.rs}`, `tests/dual_persona_axf_budget_and_neutral_tax_test.rs` | Серверный компилятор 2D-бюджета `AXF v1` (`<= 9` секций, `<= 25` виджетов, глубина `<= 2`, `<= 1` primary action, `NAV-RAIL <= 5 / <= 7`, `0` modal-on-modal), 5 сигналов Owner Cockpit + нейтральная семантика ЕНП (`AxIntent::Neutral`), схема `detail-split` Главбуха |
| **Rust API (`aifina-api`)** | `crates/aifina-rs/crates/aifina-api/src/routes/ui_schema.rs` | `GET /api/v1/ui/shell`, `GET /api/v1/ui/screens/{screen_key}`, `POST /api/v1/ui/command-palette/search` |
| **Thin Flutter Native — Shell & Theme** | `apps/aifina-client/lib/src/shell/af_dual_persona_shell.dart`, `lib/src/theme/aifina_oklch_tokens.dart`, `lib/main_desktop.dart`, `lib/aifina_client.dart` | `MdiWorkspaceHost` (`MAX_MOUNTED_TABS = 8` Desktop / `3` Mobile), сохранение раскладки окна (`window_manager ^0.7.2`), 4-вкладочный мобильный `NavigationBar` (`< 600 dp`), `AifinaTokens` OKLCH 16-iter gamut-mapping |
| **Thin Flutter Native — Workbench & Cockpit** | `apps/aifina-client/lib/src/workbench/{chief_shortcut_router.dart,ctrl_k_palette.dart,detail_split_doc_workbench.dart,prefetch_ring_buffer.dart}`, `lib/src/cockpit/af_owner_cockpit_view.dart` | Двухрежимные шорткаты (`GridNavMode` / `CellEditMode`), `Ctrl+K` палитра, 2-панельный `detail-split` (`ocr_bbox_json` + `pdfrx ^3.2.0` ↔ `AfFormRenderer` + `AxDataGrid` + `RSBU/MGMT` preview), `PrefetchRingBuffer(depth: 3)`, `Owner 10s Cockpit` + аппаратный `HumanActorProof` + `printing ^5.15.0` / `share_plus ^12.0.2` / `cunning_document_scanner ^1.4.0` |
| **Тесты Flutter Native** | `apps/aifina-client/test/{owner_10s_cockpit_and_neutral_tax_test.dart,chief_keyboard_and_prefetch_50ms_test.dart,axf_2d_budget_no_modal_stack_test.dart}` | Полное покрытие Owner 10s, 10 черновиков УПД без мыши, `0` утечек на 50 MDI-вкладках (`leak_tracker_flutter_testing`), Zero Tab-Traps |

### 1.2. Зафиксированные пины UI-пакетов (`apps/aifina-client/pubspec.yaml`)

| Пакет | Пин | Назначение и обязательные платформенные оговорки |
|---|---|---|
| `two_dimensional_scrollables` | `^0.5.7` | Табличная часть `AxDataGrid` внутри MDI и `detail-split` (**0 `trina_grid`**) |
| `window_manager` | `^0.7.2` | Сохранение/восстановление раскладки окна (`bounds`, `maximized`, `splitRatio`), `setPreventClose(true)` (**бан `destroy()`**) |
| `pdfrx` | `^3.2.0` | Нативный просмотр PDF/A и сканов в левой панели `detail-split` без WebView (`PdfViewer.data`, PDFium; Windows требует Developer Mode; локализация `material_ui`; миниатюры с `PdfPageRenderPriority.low`) |
| `printing` | `^5.15.0` | `layoutPdf`, `directPrintPdf` (пакетная печать накладных), `sharePdf`; macOS обязательно `com.apple.security.print` в `DebugProfile.entitlements` и `Release.entitlements` |
| `share_plus` | `^12.0.2` | `ShareParams` с `fileNameOverrides: ['UPD_104.pdf']` (параметр `name` у `XFile.fromData` игнорируется), для iPad обязателен `sharePositionOrigin: box.localToGlobal(Offset.zero) & box.size`, очистка временных файлов в `getTemporaryDirectory()` при старте |
| `cunning_document_scanner` | `^1.4.0` | Мобильный захват первички: iOS VisionKit (`NSCameraUsageDescription`) + Android ML Kit с офлайн-кроппером без GMS; обработка/EXIF strip/SHA-256/PDF-A строго в Rust |
| **Запрещено** | — | `local_auth` (bool-обход), `trina_grid`, `webview_cef`, `dart:js`, `dart:html`, `package:js`, `main_web.dart`, `skwasm`, `withOpacity()`, `IndexedStack` напрямую на 50 вкладок |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. `MdiWorkspaceHost`: двухуровневый LRU-пул (20–50+ вкладок, переключение `< 16 ms`, `O(1)` RAM)

Стандартный `IndexedStack` удерживает в памяти все 50 поддеревьев `Element`/`RenderObject`, 50 живых `RustOpaque`-сессий и десятки МБ GPU-текстур, а `TabBarView` уничтожает скрытые экраны со сбросом скролла. `MdiWorkspaceHost` разделяет вкладки на **Hot Tier** (`MAX_MOUNTED_TABS = 8` на Desktop, `3` на Mobile) и **Cold Tier** (компактная закладка `TabUiBookmark` + `grid_export_memento_json()`):

```dart
// apps/aifina-client/lib/src/shell/af_dual_persona_shell.dart
import 'dart:collection';
import 'dart:convert';
import 'dart:io';
import 'package:flutter/widgets.dart';
import 'package:window_manager/window_manager.dart';

enum MdiTabKind { grid, form, reportSkd, cockpit }

/// Компактный снимок вытесненной (Cold Tier) вкладки: ~1..2 KiB вместо десятков MiB дерева виджетов.
final class TabUiBookmark {
  final String tabId;
  final String title;
  final MdiTabKind kind;
  final String routeKey;
  final double scrollOffsetX;
  final double scrollOffsetY;
  final String? activeRowUlid;
  final String? activeFieldPointer;
  final String? gridMementoJson; // Синхронный результат Rust `grid_export_memento_json(session)`
  final bool isDirty;
  final bool hasOpenDialog;

  const TabUiBookmark({
    required this.tabId,
    required this.title,
    required this.kind,
    required this.routeKey,
    this.scrollOffsetX = 0.0,
    this.scrollOffsetY = 0.0,
    this.activeRowUlid,
    this.activeFieldPointer,
    this.gridMementoJson,
    this.isDirty = false,
    this.hasOpenDialog = false,
  });

  TabUiBookmark copyWith({
    double? scrollOffsetX,
    double? scrollOffsetY,
    String? activeRowUlid,
    String? activeFieldPointer,
    String? gridMementoJson,
    bool? isDirty,
    bool? hasOpenDialog,
  }) =>
      TabUiBookmark(
        tabId: tabId,
        title: title,
        kind: kind,
        routeKey: routeKey,
        scrollOffsetX: scrollOffsetX ?? this.scrollOffsetX,
        scrollOffsetY: scrollOffsetY ?? this.scrollOffsetY,
        activeRowUlid: activeRowUlid ?? this.activeRowUlid,
        activeFieldPointer: activeFieldPointer ?? this.activeFieldPointer,
        gridMementoJson: gridMementoJson ?? this.gridMementoJson,
        isDirty: isDirty ?? this.isDirty,
        hasOpenDialog: hasOpenDialog ?? this.hasOpenDialog,
      );
}

/// Контроллер двухуровневого LRU-пула MDI-вкладок (`O(MAX_MOUNTED_TABS)` RAM и RustOpaque).
final class MdiWorkspaceController extends ChangeNotifier {
  final int maxMountedTabs; // 8 на Desktop, 3 на Mobile
  final List<TabUiBookmark> _tabOrder = <TabUiBookmark>[];
  // Порядок вставки = LRU (first — самый старый, last — самый свежий)
  final LinkedHashMap<String, FocusScopeNode> _hotTabs = LinkedHashMap<String, FocusScopeNode>();
  final Map<String, TabUiBookmark Function()> _dehydrators = <String, TabUiBookmark Function()>{};
  final Map<String, VoidCallback> _nativeDisposers = <String, VoidCallback>{};

  String? _activeTabId;

  MdiWorkspaceController({required bool isMobile}) : maxMountedTabs = isMobile ? 3 : 8;

  List<TabUiBookmark> get tabs => List<TabUiBookmark>.unmodifiable(_tabOrder);
  String? get activeTabId => _activeTabId;
  int get mountedTabCount => _hotTabs.length;
  Iterable<String> get mountedTabIds => _hotTabs.keys;

  void registerTabHooks(
    String tabId, {
    required TabUiBookmark Function() exportBookmark,
    required VoidCallback disposeNativeSession,
  }) {
    _dehydrators[tabId] = exportBookmark;
    _nativeDisposers[tabId] = disposeNativeSession;
  }

  /// Открытие или мгновенная активация вкладки (< 16 ms для Hot Tier, регидратация по memento для Cold Tier).
  void openOrActivate(TabUiBookmark tab) {
    final existingIdx = _tabOrder.indexWhere((t) => t.tabId == tab.tabId);
    if (existingIdx == -1) {
      _tabOrder.add(tab);
    }
    _activate(tab.tabId);
  }

  void _activate(String tabId) {
    _activeTabId = tabId;
    final existingScope = _hotTabs.remove(tabId);
    if (existingScope != null) {
      // Перемещаем в хвост LRU как самую свежую вкладку
      _hotTabs[tabId] = existingScope;
    } else {
      _evictIfNeeded();
      _hotTabs[tabId] = FocusScopeNode(debugLabel: 'MdiTabScope:$tabId');
    }
    notifyListeners();
    // Восстанавливаем фокус в последнем активном поле активированной вкладки
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _hotTabs[tabId]?.requestFocus();
    });
  }

  void cycleTab({bool reverse = false}) {
    if (_tabOrder.length < 2 || _activeTabId == null) return;
    final idx = _tabOrder.indexWhere((t) => t.tabId == _activeTabId);
    final nextIdx = (idx + (reverse ? -1 : 1) + _tabOrder.length) % _tabOrder.length;
    _activate(_tabOrder[nextIdx].tabId);
  }

  /// Закрытие вкладки: при `isDirty == true` возвращает false (вызывающий показывает подтверждение глубины 1).
  bool closeTab(String tabId, {bool force = false}) {
    final idx = _tabOrder.indexWhere((t) => t.tabId == tabId);
    if (idx == -1) return true;
    final current = _dehydrators[tabId]?.call() ?? _tabOrder[idx];
    if (current.isDirty && !force) return false;

    _evictSingle(tabId, releaseDirtyForm: true);
    _tabOrder.removeAt(idx);
    if (_activeTabId == tabId) {
      _activeTabId = _tabOrder.isEmpty
          ? null
          : _tabOrder[(idx - 1).clamp(0, _tabOrder.length - 1)].tabId;
      if (_activeTabId != null) _activate(_activeTabId!);
    }
    notifyListeners();
    return true;
  }

  void _evictIfNeeded() {
    while (_hotTabs.length >= maxMountedTabs) {
      // Выбираем самую старую неактивную вкладку без открытого диалога
      String? victimId;
      for (final candidateId in _hotTabs.keys) {
        if (candidateId == _activeTabId) continue;
        final bookmark = _tabOrder.firstWhere((t) => t.tabId == candidateId);
        if (!bookmark.hasOpenDialog) {
          victimId = candidateId;
          break;
        }
      }
      if (victimId == null) break;
      _evictSingle(victimId, releaseDirtyForm: false);
    }
  }

  void _evictSingle(String tabId, {required bool releaseDirtyForm}) {
    final idx = _tabOrder.indexWhere((t) => t.tabId == tabId);
    if (idx != -1 && _dehydrators.containsKey(tabId)) {
      // Синхронный экспорт scrollOffset + activeRowUlid + grid_export_memento_json()
      _tabOrder[idx] = _dehydrators[tabId]!();
    }
    // Детерминированный вызов RustOpaque<GridSession>.dispose() (для грязной FormSession — сброс черновика в SQLite)
    final isDirtyForm = idx != -1 && _tabOrder[idx].kind == MdiTabKind.form && _tabOrder[idx].isDirty;
    if (releaseDirtyForm || !isDirtyForm) {
      _nativeDisposers.remove(tabId)?.call();
    }
    _dehydrators.remove(tabId);
    _hotTabs.remove(tabId)?.dispose(); // Обязательное освобождение FocusScopeNode (0 утечек leak_tracker)
  }

  FocusScopeNode? scopeFor(String tabId) => _hotTabs[tabId];

  @override
  void dispose() {
    for (final id in _hotTabs.keys.toList()) {
      _nativeDisposers.remove(id)?.call();
      _hotTabs.remove(id)?.dispose();
    }
    _dehydrators.clear();
    super.dispose();
  }
}

/// Рендер-хост Hot Tier: `Stack` + `KeyedSubtree(ValueKey)` + `PageStorage` + `Offstage`
/// + `TickerMode` + `ExcludeFocus` + `FocusTraversalGroup(descendantsAreFocusable: isActive)` + `FocusScope`.
final class MdiWorkspaceHost extends StatelessWidget {
  final MdiWorkspaceController controller;
  final Widget Function(BuildContext context, TabUiBookmark bookmark) tabBuilder;
  final PageStorageBucket storageBucket;

  const MdiWorkspaceHost({
    super.key,
    required this.controller,
    required this.tabBuilder,
    required this.storageBucket,
  });

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final activeId = controller.activeTabId;
        final children = <Widget>[];
        for (final tabId in controller.mountedTabIds) {
          final isActive = tabId == activeId;
          final bookmark = controller.tabs.firstWhere((t) => t.tabId == tabId);
          final scopeNode = controller.scopeFor(tabId)!;

          children.add(
            KeyedSubtree(
              key: ValueKey<String>(tabId),
              child: Offstage(
                offstage: !isActive,
                child: TickerMode(
                  enabled: isActive, // Останавливает курсоры и анимации на фоновых вкладках
                  child: ExcludeFocus(
                    excluding: !isActive, // Zero Tab-Traps: Tab никогда не уйдёт в скрытую вкладку
                    child: FocusTraversalGroup(
                      descendantsAreFocusable: isActive,
                      policy: OrderedTraversalPolicy(),
                      child: FocusScope(
                        node: scopeNode,
                        canRequestFocus: isActive,
                        child: PageStorage(
                          bucket: storageBucket,
                          child: tabBuilder(context, bookmark),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          );
        }
        return Stack(fit: StackFit.expand, children: children);
      },
    );
  }
}

/// Сохранение и восстановление раскладки окна Desktop (`bounds`, `isMaximized`, `splitRatio`, `activePersona`).
final class DesktopWindowLayoutStore {
  final File _stateFile;
  const DesktopWindowLayoutStore(this._stateFile);

  Future<void> restore() async {
    if (!Platform.isWindows && !Platform.isMacOS && !Platform.isLinux) return;
    if (!_stateFile.existsSync()) return;
    final map = jsonDecode(await _stateFile.readAsString()) as Map<String, dynamic>;
    final w = (map['width'] as num?)?.toDouble().clamp(960.0, 7680.0) ?? 1366.0;
    final h = (map['height'] as num?)?.toDouble().clamp(640.0, 4320.0) ?? 860.0;
    await windowManager.setSize(Size(w, h));
    if (map['maximized'] == true) {
      await windowManager.maximize();
    }
  }

  Future<void> persist({required double splitRatio, required String persona}) async {
    if (!Platform.isWindows && !Platform.isMacOS && !Platform.isLinux) return;
    final bounds = await windowManager.getBounds();
    final isMax = await windowManager.isMaximized();
    final payload = jsonEncode(<String, Object>{
      'x': bounds.left,
      'y': bounds.top,
      'width': bounds.width,
      'height': bounds.height,
      'maximized': isMax,
      'splitRatio': splitRatio.clamp(0.25, 0.75),
      'persona': persona,
    });
    final tmp = File('${_stateFile.path}.tmp');
    await tmp.writeAsString(payload, flush: true);
    await tmp.rename(_stateFile.path);
  }
}
```

---

### 2.2. Глобальная таблица шорткатов (`chief_shortcut_router.dart`) и Zero Tab-Traps

| Уровень | Комбинация (Win/Linux / macOS) | Режим | Intent / Действие |
|---|---|---|---|
| **Глобальный (`Workspace`)** | `Ctrl+K` / `Cmd+K` | Любой | `OpenCommandPaletteIntent` (`POST /api/v1/ui/command-palette/search`: счёт `"62.02"` → ОСВ, ИНН, номер УПД, отчёт, команда) |
| **Глобальный (`Workspace`)** | `Ctrl+Tab` / `Ctrl+Shift+Tab` | Любой | `CycleMdiTabIntent` (переключение активной вкладки `< 16 ms`) |
| **Глобальный (`Workspace`)** | `Ctrl+W` / `Cmd+W` | Любой | `CloseMdiTabIntent` (проверка `is_dirty` с диалогом глубины `<= 1`) |
| **Глобальный (`Workspace`)** | `Alt+P` | Любой | `SwitchPersonaIntent` (`Owner <-> ChiefAccountant` в 1 клик без перезагрузки сессии и потери контекста) |
| **Навигационные хорды** | `G + O`, `G + B`, `G + D`, `G + R`, `G + T` | **ТОЛЬКО `GridNavMode`** (заблокированы в `CellEditMode`!) | ОСВ / Банк / Первичка и ЭДО / Отчёты СКД 2.0 / Налоги и ЕНС |
| **Контекст (`Form`)** | `Ctrl+S` / `Cmd+S` | Любой | `SaveDraftIntent` (сохранение черновика `DRAFT`) |
| **Контекст (`Form`)** | `Ctrl+Enter` / `Cmd+Enter` | Любой | `PostAndNextDocumentIntent` (отправка в `CommandBus` с `Idempotency-Key` + переход на следующий документ из `PrefetchRingBuffer` за `<= 50 ms` со статусом `PENDING_SERVER_ACK`) |
| **Контекст (`Grid / Form`)** | `F2` / `Enter` | `GridNavMode` | Вход в `CellEditMode` или `DrilldownToken` |
| **Контекст (`Grid / Form`)** | `F4` | Любой | Inline-автокомплит / `.slideOver` справочника (контрагент, договор, субконто; `0` modal-on-modal!) |
| **Контекст (`Grid`)** | `F5` | `GridNavMode` | Пересчёт отчёта (`E2E click-to-grid paint p95 <= 300 ms`) |
| **Контекст (`Grid`)** | `F6` / `Tab` / `Shift+Tab` | `GridNavMode` | Мгновенный выход из 100k-грида к следующей/предыдущей секции формы (`NumericFocusOrder`) |
| **Контекст (`Grid`)** | `Ins` / `F9` / `Del` (`F8`) / `Ctrl+Shift+M` | `GridNavMode` | Создать / Скопировать / Красное сторно `red_negative` (подтверждение глубины `1`) / Пакетная переклассификация |
| **Контекст (`Overlay / Cell`)** | `Esc` | Любой | Каскадная отмена: правка ячейки (`CellEditMode -> GridNavMode`) → попап `F4` → палитра `Ctrl+K` → возврат фокуса в грид |

```dart
// apps/aifina-client/lib/src/workbench/chief_shortcut_router.dart
import 'dart:async';
import 'dart:io';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';

enum ChiefInputMode { gridNavMode, cellEditMode }

final class OpenCommandPaletteIntent extends Intent { const OpenCommandPaletteIntent(); }
final class CycleMdiTabIntent extends Intent { final bool reverse; const CycleMdiTabIntent({this.reverse = false}); }
final class CloseMdiTabIntent extends Intent { const CloseMdiTabIntent(); }
final class SwitchPersonaIntent extends Intent { const SwitchPersonaIntent(); }
final class SaveDraftIntent extends Intent { const SaveDraftIntent(); }
final class PostAndNextDocumentIntent extends Intent { const PostAndNextDocumentIntent(); }
final class BeginEditCellIntent extends Intent { const BeginEditCellIntent(); }
final class OpenInlinePickerIntent extends Intent { const OpenInlinePickerIntent(); }
final class RefreshReportIntent extends Intent { const RefreshReportIntent(); }
final class JumpNextSectionIntent extends Intent { const JumpNextSectionIntent(); }
final class InsertEntityIntent extends Intent { const InsertEntityIntent(); }
final class CopyEntityIntent extends Intent { const CopyEntityIntent(); }
final class RedStornoIntent extends Intent { const RedStornoIntent(); }
final class BatchReclassifyIntent extends Intent { const BatchReclassifyIntent(); }
final class CancelOrCloseOverlayIntent extends Intent { const CancelOrCloseOverlayIntent(); }

Map<ShortcutActivator, Intent> buildChiefShortcuts() {
  final isMac = Platform.isMacOS;
  return <ShortcutActivator, Intent>{
    SingleActivator(LogicalKeyboardKey.keyK, control: !isMac, meta: isMac): const OpenCommandPaletteIntent(),
    const SingleActivator(LogicalKeyboardKey.tab, control: true): const CycleMdiTabIntent(),
    const SingleActivator(LogicalKeyboardKey.tab, control: true, shift: true): const CycleMdiTabIntent(reverse: true),
    SingleActivator(LogicalKeyboardKey.keyW, control: !isMac, meta: isMac): const CloseMdiTabIntent(),
    const SingleActivator(LogicalKeyboardKey.keyP, alt: true): const SwitchPersonaIntent(),
    SingleActivator(LogicalKeyboardKey.keyS, control: !isMac, meta: isMac): const SaveDraftIntent(),
    SingleActivator(LogicalKeyboardKey.enter, control: !isMac, meta: isMac): const PostAndNextDocumentIntent(),
    const SingleActivator(LogicalKeyboardKey.f2): const BeginEditCellIntent(),
    const SingleActivator(LogicalKeyboardKey.f4): const OpenInlinePickerIntent(),
    const SingleActivator(LogicalKeyboardKey.f5): const RefreshReportIntent(),
    const SingleActivator(LogicalKeyboardKey.f6): const JumpNextSectionIntent(),
    const SingleActivator(LogicalKeyboardKey.insert): const InsertEntityIntent(),
    const SingleActivator(LogicalKeyboardKey.f9): const CopyEntityIntent(),
    const SingleActivator(LogicalKeyboardKey.delete): const RedStornoIntent(),
    const SingleActivator(LogicalKeyboardKey.f8): const RedStornoIntent(),
    SingleActivator(LogicalKeyboardKey.keyM, control: !isMac, meta: isMac, shift: true): const BatchReclassifyIntent(),
    const SingleActivator(LogicalKeyboardKey.escape): const CancelOrCloseOverlayIntent(),
  };
}

/// Двухклавишные навигационные хорды `G + {O, B, D, R, T}` (строго блокируются в `CellEditMode`!).
final class ChiefChordDetector {
  static const Duration kChordWindow = Duration(milliseconds: 650);
  bool _awaitingSecondKey = false;
  Timer? _resetTimer;

  String? onKeyDown(KeyDownEvent event, {required ChiefInputMode mode}) {
    if (mode == ChiefInputMode.cellEditMode) {
      _cancel();
      return null;
    }
    final key = event.logicalKey;
    if (!_awaitingSecondKey) {
      if (key == LogicalKeyboardKey.keyG) {
        _awaitingSecondKey = true;
        _resetTimer?.cancel();
        _resetTimer = Timer(kChordWindow, _cancel);
      }
      return null;
    }
    _cancel();
    if (key == LogicalKeyboardKey.keyO) return 'osv';
    if (key == LogicalKeyboardKey.keyB) return 'bank';
    if (key == LogicalKeyboardKey.keyD) return 'docs_edo';
    if (key == LogicalKeyboardKey.keyR) return 'reports_skd2';
    if (key == LogicalKeyboardKey.keyT) return 'taxes_ens';
    return null;
  }

  void _cancel() {
    _awaitingSecondKey = false;
    _resetTimer?.cancel();
  }

  void dispose() => _cancel();
}
```

---

### 2.3. 2-панельный `detail-split`, `PrefetchRingBuffer(depth: 3)` (`<= 50 ms`) и честный статус `PENDING_SERVER_ACK -> POSTED`

```dart
// apps/aifina-client/lib/src/workbench/prefetch_ring_buffer.dart
import 'dart:collection';
import 'package:flutter/foundation.dart';

enum DocSubmissionPhase { draft, pendingServerAck, posted, rejected }

final class PrefetchedDraftSlot {
  final String docId;          // PrefixedUlid: "doc_01J..."
  final String idempotencyKey; // Детерминированный ключ для реконнекта без дублей
  final String uiSchemaJson;
  final String? ocrBboxJson;
  final Uint8List? scanPdfBytes;
  final DocSubmissionPhase phase;
  final String? journalEntryId; // "jrn_01J..." присваивается СТРОГО по cmd_receipt!
  final String? errorHint;

  const PrefetchedDraftSlot({
    required this.docId,
    required this.idempotencyKey,
    required this.uiSchemaJson,
    this.ocrBboxJson,
    this.scanPdfBytes,
    this.phase = DocSubmissionPhase.draft,
    this.journalEntryId,
    this.errorHint,
  });
}

/// Кольцевой буфер предзагрузки `depth = 3`: переключение на следующий УПД по `Ctrl+Enter` <= 50 ms.
final class PrefetchRingBuffer extends ChangeNotifier {
  static const int kDepth = 3;
  final Queue<PrefetchedDraftSlot> _readyQueue = Queue<PrefetchedDraftSlot>();
  final Map<String, PrefetchedDraftSlot> _inFlightByIdempotency = <String, PrefetchedDraftSlot>{};
  final Future<PrefetchedDraftSlot?> Function(int offset) _loader;
  int _nextCursor = 0;

  PrefetchRingBuffer({required Future<PrefetchedDraftSlot?> Function(int offset) loader})
      : _loader = loader;

  int get readyCount => _readyQueue.length;
  Iterable<PrefetchedDraftSlot> get inFlightSubmissions => _inFlightByIdempotency.values;

  Future<void> warmUp() async {
    while (_readyQueue.length < kDepth) {
      final slot = await _loader(_nextCursor++);
      if (slot == null) break;
      _readyQueue.addLast(slot);
    }
    notifyListeners();
  }

  /// Мгновенная выдача следующего предзагруженного черновика (`O(1)`, <= 50 ms) и фоновая догрузка слота.
  PrefetchedDraftSlot? takeNextAndRefill() {
    if (_readyQueue.isEmpty) return null;
    final next = _readyQueue.removeFirst();
    _refillOneAsync();
    notifyListeners();
    return next;
  }

  void markPendingServerAck(PrefetchedDraftSlot slot) {
    _inFlightByIdempotency[slot.idempotencyKey] = PrefetchedDraftSlot(
      docId: slot.docId,
      idempotencyKey: slot.idempotencyKey,
      uiSchemaJson: slot.uiSchemaJson,
      ocrBboxJson: slot.ocrBboxJson,
      phase: DocSubmissionPhase.pendingServerAck,
    );
    notifyListeners();
  }

  /// Переводит бейдж в юридически значимый `POSTED` СТРОГО по серверной квитанции `cmd_receipt`.
  void applyServerReceipt({required String idempotencyKey, required String journalEntryId}) {
    final cur = _inFlightByIdempotency[idempotencyKey];
    if (cur == null) return;
    _inFlightByIdempotency[idempotencyKey] = PrefetchedDraftSlot(
      docId: cur.docId,
      idempotencyKey: cur.idempotencyKey,
      uiSchemaJson: cur.uiSchemaJson,
      phase: DocSubmissionPhase.posted,
      journalEntryId: journalEntryId,
    );
    notifyListeners();
  }

  void applyServerRejection({required String idempotencyKey, required String hint}) {
    final cur = _inFlightByIdempotency[idempotencyKey];
    if (cur == null) return;
    _inFlightByIdempotency[idempotencyKey] = PrefetchedDraftSlot(
      docId: cur.docId,
      idempotencyKey: cur.idempotencyKey,
      uiSchemaJson: cur.uiSchemaJson,
      ocrBboxJson: cur.ocrBboxJson,
      phase: DocSubmissionPhase.rejected,
      errorHint: hint,
    );
    notifyListeners();
  }

  Future<void> _refillOneAsync() async {
    if (_readyQueue.length >= kDepth) return;
    final slot = await _loader(_nextCursor++);
    if (slot != null) {
      _readyQueue.addLast(slot);
      notifyListeners();
    }
  }
}
```

**Архитектура 2-панельного `DetailSplitDocWorkbench` (`detail_split_doc_workbench.dart`):**
- **Левая панель (`splitRatio = 0.42`, изменяемая перетаскиванием):** `RepaintBoundary` → `PdfViewer.data(scanBytes, sourceName: docId)` (`pdfrx ^3.2.0`) с наложением кликабельных координатных OCR-рамок из `ocr_bbox_json` (плоский `CustomPaint`, `0` `saveLayer`). Клик по рамке суммы/ИНН/строки передаёт `fieldPointer` в правую панель; фокус поля справа подсвечивает соответствующую рамку слева.
- **Правая панель (`0.58`):** шапка `AfFormRenderer` (`OrderedTraversalPolicy` + `NumericFocusOrder`) + табличная часть `AxDataGrid(density: AxDensity.compact)` + синхронный нижний предпросмотр серверных проводок `Дт / Кт` в книгах `RSBU` и `MGMT` (`Σ Дт === Σ Кт`).

---

### 2.4. OKLCH White-Label `AifinaTokens` (16-iter binary gamut-mapping → `DisplayP3` / `sRGB`)

> В Flutter 3.47.4 `Color.lerp` над `ColorSpace.extendedSRGB` вызывает сбои в debug-режиме; поэтому 16-итерационный бинарный поиск по насыщенности `C` гарантирует попадание всех каналов в `[0.0, 1.0]` целевого пространства `ColorSpace.displayP3` (Apple) или `ColorSpace.sRGB` (остальные ОС).

| Семантический токен | OKLCH `(L, C, h°)` | `ColorSpace.sRGB` | HEX (sRGB) | `ColorSpace.displayP3` |
|---|---|---|---|---|
| `brandPrimary` (Indigo) | `(0.52, 0.21, 264°)` | `(0.1491, 0.3545, 0.8750)` | `#265ADF` | `(0.2037, 0.3499, 0.8437)` |
| `brandVivid` (Accent P3) | `(0.62, 0.26, 264°)` | `(0.2664, 0.4855, 1.0000)` | `#447CFF` | `(0.3019, 0.4708, 1.0000)` |
| `semanticDebit` (Поступление) | `(0.58, 0.16, 148°)` | `(0.0903, 0.5747, 0.2418)` | `#17933E` | `(0.2683, 0.5662, 0.2817)` |
| `semanticCredit` (Списание/Долг) | `(0.56, 0.21, 25°)` | `(0.8307, 0.1301, 0.1748)` | `#D4212D` | `(0.7632, 0.2110, 0.2085)` |

```dart
// apps/aifina-client/lib/src/theme/aifina_oklch_tokens.dart
import 'dart:math' as math;
import 'dart:ui' show Color, ColorSpace, FontFeature, lerpDouble;
import 'package:flutter/material.dart'; // В Flutter 3.50+ экспортируется через material_ui

@immutable
final class OklchColor {
  final double l;
  final double c;
  final double h;
  final double alpha;

  const OklchColor(this.l, this.c, this.h, [this.alpha = 1.0]);

  /// 16-итерационный бинарный gamut-mapping в строго ограниченный DisplayP3 или sRGB (0 extendedSRGB!).
  Color toGamutMappedColor({required bool wideGamutP3}) {
    final hRad = h * (math.pi / 180.0);
    final cosH = math.cos(hRad);
    final sinH = math.sin(hRad);

    (double, double, double) linearRgb(double chroma) {
      final a = chroma * cosH;
      final b = chroma * sinH;
      final l_ = l + 0.3963377774 * a + 0.2158037573 * b;
      final m_ = l - 0.1055613458 * a - 0.0638541728 * b;
      final s_ = l - 0.0894841775 * a - 1.2914855480 * b;
      final l3 = l_ * l_ * l_;
      final m3 = m_ * m_ * m_;
      final s3 = s_ * s_ * s_;
      if (wideGamutP3) {
        return (
          3.1277689872 * l3 - 2.2571357962 * m3 + 0.1293668090 * s3,
          -1.0910090478 * l3 + 2.4133317587 * m3 - 0.3223227108 * s3,
          -0.0260108130 * l3 - 0.5080413259 * m3 + 1.5340521389 * s3,
        );
      }
      return (
        4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
        -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
        -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
      );
    }

    bool inGamut((double, double, double) rgb) =>
        rgb.$1 >= 0.0 && rgb.$1 <= 1.0 &&
        rgb.$2 >= 0.0 && rgb.$2 <= 1.0 &&
        rgb.$3 >= 0.0 && rgb.$3 <= 1.0;

    var rgb = linearRgb(c);
    if (!inGamut(rgb)) {
      var lo = 0.0;
      var hi = c;
      for (var i = 0; i < 16; i++) {
        final mid = (lo + hi) * 0.5;
        final probe = linearRgb(mid);
        if (inGamut(probe)) {
          lo = mid;
          rgb = probe;
        } else {
          hi = mid;
        }
      }
    }

    return Color.from(
      alpha: alpha.clamp(0.0, 1.0),
      red: _encodeTransfer(rgb.$1),
      green: _encodeTransfer(rgb.$2),
      blue: _encodeTransfer(rgb.$3),
      colorSpace: wideGamutP3 ? ColorSpace.displayP3 : ColorSpace.sRGB,
    );
  }

  static double _encodeTransfer(double v) {
    final c = v.clamp(0.0, 1.0);
    return c <= 0.0031308 ? 12.92 * c : 1.055 * math.pow(c, 1.0 / 2.4) - 0.055;
  }
}

@immutable
final class AifinaTokens extends ThemeExtension<AifinaTokens> {
  final Color brandPrimary;
  final Color brandVivid;
  final Color semanticDebit;
  final Color semanticCredit;
  final Color intentNeutral;
  final Color intentDanger;
  final TextStyle moneyTextStyle;

  const AifinaTokens({
    required this.brandPrimary,
    required this.brandVivid,
    required this.semanticDebit,
    required this.semanticCredit,
    required this.intentNeutral,
    required this.intentDanger,
    required this.moneyTextStyle,
  });

  factory AifinaTokens.fromTenantBrand({
    required OklchColor brandOklch,
    required bool wideGamutP3,
  }) =>
      AifinaTokens(
        brandPrimary: brandOklch.toGamutMappedColor(wideGamutP3: wideGamutP3),
        brandVivid: const OklchColor(0.62, 0.26, 264.0).toGamutMappedColor(wideGamutP3: wideGamutP3),
        semanticDebit: const OklchColor(0.58, 0.16, 148.0).toGamutMappedColor(wideGamutP3: wideGamutP3),
        semanticCredit: const OklchColor(0.56, 0.21, 25.0).toGamutMappedColor(wideGamutP3: wideGamutP3),
        intentNeutral: const OklchColor(0.55, 0.02, 250.0).toGamutMappedColor(wideGamutP3: wideGamutP3),
        intentDanger: const OklchColor(0.56, 0.21, 25.0).toGamutMappedColor(wideGamutP3: wideGamutP3),
        moneyTextStyle: const TextStyle(
          fontFeatures: <FontFeature>[FontFeature.tabularFigures()],
        ),
      );

  @override
  AifinaTokens copyWith({Color? brandPrimary}) => AifinaTokens(
        brandPrimary: brandPrimary ?? this.brandPrimary,
        brandVivid: brandVivid,
        semanticDebit: semanticDebit,
        semanticCredit: semanticCredit,
        intentNeutral: intentNeutral,
        intentDanger: intentDanger,
        moneyTextStyle: moneyTextStyle,
      );

  @override
  AifinaTokens lerp(ThemeExtension<AifinaTokens>? other, double t) {
    if (other is! AifinaTokens) return this;
    return AifinaTokens(
      brandPrimary: Color.lerp(brandPrimary, other.brandPrimary, t)!,
      brandVivid: Color.lerp(brandVivid, other.brandVivid, t)!,
      semanticDebit: Color.lerp(semanticDebit, other.semanticDebit, t)!,
      semanticCredit: Color.lerp(semanticCredit, other.semanticCredit, t)!,
      intentNeutral: Color.lerp(intentNeutral, other.intentNeutral, t)!,
      intentDanger: Color.lerp(intentDanger, other.intentDanger, t)!,
      moneyTextStyle: TextStyle.lerp(moneyTextStyle, other.moneyTextStyle, t)!,
    );
  }
}
```

---

### 2.5. Адаптивный Mobile / Tablet Shell (`< 600 dp`, `600..1023 dp`, `>= 1024 dp`)

| Брейкпоинт ширины | Оболочка (`AfDualPersonaShell`) | Поведение и плотность |
|---|---|---|
| **`>= 1024 dp` (Desktop / Wide Tablet)** | `NAV-RAIL` (`<= 5` Владелец / `<= 7` Главбух) + лента MDI (`MAX_MOUNTED_TABS = 8`) + `detail-split` + правый инспектор проводок | Главбух `Compact` (`28 px`), Владелец `Comfortable` (`44 px`); полная клавиатурная навигация + `Ctrl+K` |
| **`600..1023 dp` (Tablet / iPad)** | Свёрнутый `NavigationRail` + MDI (`MAX_MOUNTED_TABS = 3`) + боковая шторка `.slideOver` вместо split | Поддержка iPad `sharePositionOrigin`, клавиатуры Magic Keyboard (`Cmd+K`, `Cmd+Enter`) и USB-C/NFC Рутокен ЭЦП 3.0 |
| **`< 600 dp` (iOS / Android Phone)** | 4-вкладочный `NavigationBar`: **1. Пульс (`Owner 10s Cockpit`) · 2. Платежи · 3. Первичка · 4. Налоги** (`MAX_MOUNTED_TABS = 3`) | **Пульс:** чтение из локального кэша SQLite без ожидания сети (5 сигналов `MoneyDto`, нейтральный ЕНП, график кассовых разрывов). **Платежи:** акцепт свайпом → `challenge_id` → аппаратная подпись `HumanActorProof` (`Secure Enclave` ECDSA P-256 / `BiometricPrompt.CryptoObject` StrongBox→TEE или Рутокен NFC; **0 `local_auth` bool!**). **Первичка:** `cunning_document_scanner ^1.4.0` → Rust EXIF strip + SHA-256 + PDF/A → локальная очередь. **Шеринг/печать:** `pdfrx` + `printing` + `share_plus` |

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Инварианты 2D-бюджета `AXF v1` и цветовой гигиены (вычисляются строго в Rust `aifina-studio`)

| Инвариант `AXF v1` | Жёсткий порог | Проверка |
|---|---|---|
| Число секций / виджетов / глубина | `<= 9` секций (`7±2`), `<= 25` виджетов, глубина `<= 2`, `<= 1` `primary` action | `AxfCompiler` (`L07`) отклоняет нарушение на этапе сборки схемы |
| Запрет `modal-on-modal` | Макс. глубина диалога подтверждения `<= 1`; любой подбор `F4` строго inline / `.slideOver` | Блокируется и в `AxfCompiler`, и в UI-менеджере оверлеев |
| Формула `Free Cash` (Владелец) | `(50 + 51 + 52 + 55_экв) − 55.ИГК (is_earmarked_igk=true) − ЕНП (68.90.R) − защищённый ФОТ` | `0%` расчёта в Flutter/React — 100% в Rust |
| Цветовая гигиена налогов | Штатный резерв/уплата ЕНП `5/25/28` и плановые бюджетные платежи → **`AxIntent::Neutral`**. **`AxIntent::Danger`** строго в 5 случаях: (а) разрыв `< 0`; (б) непокрытый ЕНП за `<= 3` дня; (в) чистый убыток `< 0`; (г) просрочка ДЗ/КЗ; (д) красное сальдо `SYS_*_RED_SALDO` | Автоматический тест `dual_persona_axf_budget_and_neutral_tax_test.rs` |
| Бюджет переключения MDI и черновиков | Переключение Hot-вкладки `< 16 ms`; `Ctrl+Enter` из `PrefetchRingBuffer(depth: 3)` **`<= 50 ms`**; `F5` E2E **`p95 <= 300 ms`** | `chief_keyboard_and_prefetch_50ms_test.dart` |

### 3.2. Таблица кодов ошибок RFC 9457 (`urn:aifina:problem:*` + `hint`)

| HTTP | `type` | `code` | Причина и `hint` |
|---:|---|---|---|
| `422` | `urn:aifina:problem:axf:budget_exceeded` | `aifina.axf.budget_exceeded` | Превышены лимиты `AXF v1` (`> 9` секций, глубина `> 2`, `> 1` primary или `modal-on-modal`) |
| `403` | `urn:aifina:problem:auth:biometric_key_invalidated` | `aifina.auth.biometric_key_invalidated` | Изменён набор биометрии ОС (`setInvalidatedByBiometricEnrollment` / `.biometryCurrentSet`) → перерегистрация ключа после подтверждения паролем/МЧД |
| `403` | `urn:aifina:problem:auth:actor_proof_missing` | `aifina.auth.actor_proof_missing` | Попытка подписать платёжное поручение без аппаратного `HumanActorProof` |
| `409` | `urn:aifina:problem:idempotency:fingerprint_mismatch` | `aifina.idempotency.fingerprint_mismatch` | Повторный `Idempotency-Key` с изменённым пейлоадом при реконнекте `PENDING_SERVER_ACK` |
| `423` | `urn:aifina:problem:treasury:bdds_limit_exceeded` | `aifina.treasury.bdds_limit_exceeded` | Превышен pre-spend лимит БДДС в `OwnerActionCenter` |

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты (`P7.4 §4` + `T04`, `T10`, `T14`)

| Файл теста | Тест-функция / сценарий | Ожидаемые ассерты |
|---|---|---|
| `crates/aifina-studio/tests/dual_persona_axf_budget_and_neutral_tax_test.rs` | `owner_5_signals_igk_excluded_neutral_enp_and_axf_budget` | Спецсчёт `55.ИГК` вычтен из `Free Cash`; штатный ЕНП `500 000 ₽` (покрытие `100%`) → `AxIntent::Neutral`; непокрытый за `2` дня до `28`-го или `P50 < 0` → `AxIntent::Danger`; `sections <= 9`, `widgets <= 25`, `max_depth <= 2`, `primary <= 1`, `NAV-RAIL <= 5/7`, `modal_depth <= 1` |
| `apps/aifina-client/test/owner_10s_cockpit_and_neutral_tax_test.dart` | `owner_cockpit_renders_5_signals_oklch_and_biometric_proof` | Рендер 5 сигналов из `UiSchemaV2`, проверка `AxIntent.neutral`, проверка gamut-mapped `AifinaTokens` матчером `isSameColorAs(...)`, отклонение пустого/поддельного `HumanActorProof` (`403`, `T10`) |
| `apps/aifina-client/test/chief_keyboard_and_prefetch_50ms_test.dart` | `ten_upd_drafts_keyboard_only_prefetch_50ms_and_zero_tab_traps` | Проход 10 УПД (`F2 -> правка -> F4 -> Ctrl+Enter` × 10 без мыши): переключение из `PrefetchRingBuffer(depth: 3)` `<= 50 ms`, `p95 <= 300 ms`, строгий `PENDING_SERVER_ACK -> POSTED` только по `cmd_receipt`, реконнект по `Idempotency-Key`, двусторонний фокус `ocr_bbox_json <-> форма`, хорды `G + *` блокируются в `CellEditMode`; 25 циклов `Tab`/`Shift+Tab` при 5 открытых вкладках (4 в `Offstage`) → `FocusManager.instance.primaryFocus` ни разу не попадает на скрытую вкладку или тулбар (`T14`) |
| `apps/aifina-client/test/axf_2d_budget_no_modal_stack_test.dart` | `mdi_50_tabs_leak_free_lru_8_and_no_modal_on_modal` | `testWidgetsWithLeakTracking` (`LeakTesting.enable()`): открытие 50 вкладок (25 гридов + 25 форм), 100 переключений, «Закрыть все» → `isLeakFree` (`0` утечек `FocusScopeNode`/контроллеров), пик `mountedTabCount <= 8` (`ACTIVE_RUST_SESSIONS <= 8`), после закрытия `== 0`, прирост RSS на вкладках `10..50 < 15 МБ` (`T04`); попытка открыть модал поверх модала заблокирована |

### 4.2. Исполняемые команды проверки (`P7.4 §5`)

```bash
#!/usr/bin/env bash
set -euo pipefail
cd "${AIFINA_REPO_DIR:?candidate checkout required}"
MANIFEST="$PWD/crates/aifina-rs/Cargo.toml"

# 1. Запрет Flutter Web, local_auth, withOpacity() и trina_grid
test ! -f apps/aifina-client/lib/main_web.dart
test ! -f apps/aifina-client/web/flutter_bootstrap.js
! grep -rnE '(dart:js\b|dart:html\b|package:js/|dart2wasm|skwasm|HtmlElementView|local_auth|withOpacity\(|package:trina_grid)' apps/aifina-client/lib

# 2. Rust Studio Personas & API
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p aifina-studio -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-studio --test dual_persona_axf_budget_and_neutral_tax_test

# 3. Thin Flutter Native (вкл. leak_tracker и клавиатурные тесты) + Thin React 19 Web паритет
(cd apps/aifina-client && flutter analyze --fatal-infos --fatal-warnings && flutter test)
(cd apps/aifina-web && npx tsc --noEmit && npm test)
```
