import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_localizations/flutter_localizations.dart' show GlobalWidgetsLocalizations;
import 'aifina_tokens.g.dart';
import 'primitives/controls.dart';

enum AfEffectTier { full, flat }
enum AfLayoutClass { compact, regular;
  static AfLayoutClass of(BuildContext context) =>
    MediaQuery.sizeOf(context).width < 600 ? compact : regular;
}

abstract final class AfMetrics {
  static double hairline(BuildContext c) => 1 / MediaQuery.devicePixelRatioOf(c);
}
abstract final class AfPixelSnap {
  static double snap(double value, double dpr) => (value * dpr).round() / dpr;
}

class AfIdentifier extends Text {
  const AfIdentifier(super.data, {super.key}) : super(hyphens: Hyphens.hidden);
}

class _Delegate<T> extends LocalizationsDelegate<T> {
  const _Delegate(this.create);
  final T Function(String) create;
  @override bool isSupported(Locale locale) => true;
  @override Future<T> load(Locale locale) => SynchronousFuture(create(locale.languageCode));
  @override bool shouldReload(_Delegate<T> old) => false;
}

class AppLocalizations {
  const AppLocalizations(this.language);
  final String language;
  static const delegate = _Delegate(AppLocalizations.new);
  String get title => language == 'ar' ? 'أيفينا' : 'AiFina';
}

class AfUiLocalizations {
  const AfUiLocalizations(this.language);
  final String language;
  static const delegate = _Delegate(AfUiLocalizations.new);
  String action(ContextMenuButtonType type) {
    final index = ['copy','cut','paste','selectAll'].indexOf(type.name);
    if (index < 0) return type.name;
    return switch (language) {
      'ru' => ['Копировать','Вырезать','Вставить','Выбрать всё'][index],
      'kk' => ['Көшіру','Қию','Қою','Барлығын таңдау'][index],
      'ar' => ['نسخ','قص','لصق','تحديد الكل'][index],
      _ => ['Copy','Cut','Paste','Select all'][index],
    };
  }
}

class AfAppRoot extends StatefulWidget {
  const AfAppRoot({required this.home, this.theme, this.locale, super.key});
  final Widget home;
  final AfThemeData? theme;
  final Locale? locale;
  static AfEffectTier effects = AfEffectTier.full;
  @override State<AfAppRoot> createState() => _App();
}

class _App extends State<AfAppRoot> {
  final router = _Router();

  @override Widget build(BuildContext context) {
    if (Navigator.maybeOf(context) != null) return widget.home;
    router.home = AfSelection(child: widget.home);
    return WidgetsApp.router(
      color: const Color(0xfffaf8f4), locale: widget.locale, debugShowCheckedModeBanner: false,
      supportedLocales: const [Locale('en'), Locale('ru'), Locale('kk'), Locale('ar')],
      localizationsDelegates: const [AppLocalizations.delegate, AfUiLocalizations.delegate,
        GlobalWidgetsLocalizations.delegate],
      onGenerateTitle: (c) => Localizations.of<AppLocalizations>(c, AppLocalizations)!.title,
      routerDelegate: router,
      builder: (c, child) => AfAnimatedTheme(
        data: widget.theme ?? AfThemeData(brightness: MediaQuery.platformBrightnessOf(c)),
        child: ScrollNotificationObserver(child: child!),
      ),
    );
  }
}

class _Router extends RouterDelegate<Object> with ChangeNotifier, PopNavigatorRouterDelegateMixin<Object> {
  late Widget home;
  @override final navigatorKey = GlobalKey<NavigatorState>();
  @override Future<void> setNewRoutePath(Object configuration) async {}
  @override Widget build(BuildContext context) => Navigator(key: navigatorKey,
    pages: [_Home(home)], onDidRemovePage: (_) {});
}

class _Home extends Page<void> {
  const _Home(this.child);
  final Widget child;
  @override Route<void> createRoute(BuildContext context) => PageRouteBuilder<void>(
    settings: this, pageBuilder: (c, _, _) => (ModalRoute.settingsOf(c)! as _Home).child);
}

class AfAnimatedTheme extends StatelessWidget {
  const AfAnimatedTheme({required this.data, required this.child, super.key});
  final AfThemeData data;
  final Widget child;

  @override Widget build(BuildContext context) => AfTheme(data: data,
    child: TweenAnimationBuilder<double>(
      tween: Tween(end: data.brightness == Brightness.dark ? 1 : 0),
      duration: MediaQuery.disableAnimationsOf(context) || AfAppRoot.effects == AfEffectTier.flat
        ? Duration.zero : const Duration(milliseconds: 150),
      child: child,
      builder: (c, t, body) {
        final light = AfThemeData(gamut: data.gamut);
        final dark = AfThemeData(brightness: Brightness.dark, gamut: data.gamut);
        return _Palette(t, child: ColoredBox(
          color: Color.lerp(light.color('ax.color.canvas'), dark.color('ax.color.canvas'), t)!
            .withValues(alpha: defaultTargetPlatform == TargetPlatform.macOS ? .91 : 1),
          child: DefaultTextStyle(style: data.bodyStyle(MediaQuery.devicePixelRatioOf(c))
            .copyWith(fontSize: 14, color: Color.lerp(light.color('ax.color.ink'), dark.color('ax.color.ink'), t)),
            child: body!)));
      }));
}

class _Palette extends InheritedWidget {
  const _Palette(this.t, {required super.child});
  final double t;
  @override bool updateShouldNotify(_Palette oldWidget) => oldWidget.t != t;
}

Color afColor(BuildContext c, String role) {
  final theme = AfTheme.of(c, aspect: AfThemeAspect.colors);
  final t = c.dependOnInheritedWidgetOfExactType<_Palette>()?.t;
  final key = 'ax.color.$role';
  final brand = c.dependOnInheritedWidgetOfExactType<AfBrand>();
  if (brand?.colors != null && const {'accent', 'accent.text', 'on.accent', 'surface'}.contains(role)) {
    return brand!.colors![key]!;
  }
  if (t == null || t == (theme.brightness == Brightness.dark ? 1 : 0)) return theme.color(key);
  return Color.lerp(AfThemeData(gamut: theme.gamut).color(key),
    AfThemeData(gamut: theme.gamut, brightness: Brightness.dark).color(key), t)!;
}

class AfPage extends StatelessWidget {
  const AfPage({required this.body, this.title, super.key});
  final Widget body;
  final String? title;
  @override Widget build(BuildContext context) => ColoredBox(color: defaultTargetPlatform == TargetPlatform.macOS && title == null
      ? const Color(0) : afColor(context,'canvas'),
    child: title == null ? body : Column(children: [
      GestureDetector(onTap: () => Navigator.pop(context), child: Text('‹  $title')),
      Expanded(child: body)]));
}

Map<String, Color> afBrandPatch(AfThemeData data, Color accent, Color surface, Color onAccent, Color? text) {
  const light = AfThemeData();
  final yellow = accent == light.color('ax.color.yellow') && surface == light.color('ax.color.surface');
  final paper = AfThemeData(gamut: data.gamut);
  return {'ax.color.accent': accent, 'ax.color.surface': surface,
    'ax.color.accent.text': yellow ? paper.color('ax.color.yellow.text') : text ?? accent,
    'ax.color.on.accent': yellow ? paper.color('ax.color.on.yellow') : onAccent};
}

class AfBrand extends InheritedWidget {
  const AfBrand(this.colors, {required super.child, super.key});
  final Map<String,Color>? colors;
  @override bool updateShouldNotify(AfBrand oldWidget) => oldWidget.colors != colors;
}

class AfSelection extends StatelessWidget {
  const AfSelection({required this.child, super.key});
  final Widget child;
  @override Widget build(BuildContext context) => SelectableRegion(
    selectionControls: AfTextSelectionControls(),
    contextMenuBuilder: (_, state) => AfContextMenu(state.contextMenuAnchors, state.contextMenuButtonItems),
    child: child);
}
