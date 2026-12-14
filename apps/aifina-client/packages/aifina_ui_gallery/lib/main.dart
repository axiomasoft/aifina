import 'theme_benchmark.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/scheduler.dart';

void main(List<String> args) {
  if (args.contains('--aifina-effect-tier=flat')) AfAppRoot.effects = AfEffectTier.flat;
  runApp(const bool.fromEnvironment('AF_BENCH') ? const ThemeBenchmark() : const AtelierGallery());
}

class AtelierGallery extends StatefulWidget {
  const AtelierGallery({this.page = 0, this.dark = false, this.compact = false, super.key});
  final int page;
  final bool dark, compact;
  @override State<AtelierGallery> createState() => _Gallery();
}

class _Gallery extends State<AtelierGallery> {
  late int page = widget.page;
  late bool dark = widget.dark, compact = widget.compact;
  bool enabled = true;
  double step = 6;
  DateTime date = DateTime(2026,12,15);
  final palette = OverlayPortalController(), sheet = OverlayPortalController();
  static const titles = ['Tokens & surfaces','Executive Atelier','Ledger cockpit','Document workbench','Mobile preview'];

  void navigate(int i) => setState(() { page = i; compact = i == 2; });
  void toggle(bool v) => setState(() => enabled = v);
  @override Widget build(BuildContext context) => AfAppRoot(
    theme: AfThemeData(brightness: dark ? Brightness.dark : Brightness.light,
      density: compact ? AfDensity.compact : AfDensity.comfortable),
    home: Builder(builder: (c) => AfCommandPalette(palette,
      {for (var i = 0; i < titles.length; i++) titles[i]: () => navigate(i)},
      child: SingleChildScrollView(padding: const EdgeInsets.all(24),
        child: Column(crossAxisAlignment: CrossAxisAlignment.start, spacing: 20, children: [
          Wrap(spacing: 6, runSpacing: 6, crossAxisAlignment: WrapCrossAlignment.center, children: [
            const AfAvatar('001732','Af'),
            for (var i=0; i<titles.length; i++) AfButton(primary: i == page,
              onPressed: () => navigate(i), child: Text(titles[i])),
            AfButton(onPressed: palette.show, child: const Text('⌘ K')),
          ]),
          const AfDivider(),
          Wrap(spacing: 20, crossAxisAlignment: WrapCrossAlignment.center, children: [
            AfHeading(titles[page]),
            AfSwitch('Dark', dark, (v) => setState(() => dark = v)),
            AfFilterChip(label: Text(compact ? 'Compact · 28' : 'Comfortable · 44'),
              selected: compact, onSelected: (v) => setState(() => compact = v)),
          ]),
          switch(page) {
            0 => atlas(c),
            1 => executive(),
            2 => ledger(c),
            3 => workbench(c),
            _ => preview(c),
          }
        ])))));

  Widget atlas(BuildContext c) {
    final theme = AfTheme.of(c);
    final stress = theme.enforceProtectedInvariants({
      ...afBrandPatch(theme, const Color(0xffffff00), const Color(0xffffffff), const Color(0xffffffff), null),
      'ax.color.accounting.red_storno': const Color(0xff00ff00)});
    return Column(spacing: 14, crossAxisAlignment: CrossAxisAlignment.start, children: [
      Wrap(spacing: 8, runSpacing: 6, children: [
        for (final role in ['surface','accent','focus','accounting.debit','accounting.credit',
            'accounting.red_storno','accounting.red_storno.fg','status.danger','tax.urgent'])
          AfSwatch(role),
      ]),
      const AfOrganizationStrip(),
      Wrap(spacing: 12, runSpacing: 8, crossAxisAlignment: WrapCrossAlignment.center, children: [
        ColoredBox(color: stress['ax.color.accent']!, child: Padding(padding: const EdgeInsets.all(10),
          child: Text('#FFFF00', style: TextStyle(color: stress['ax.color.on.accent'])))),
        ColoredBox(color: stress['ax.color.surface']!, child: Padding(padding: const EdgeInsets.all(10),
          child: Text('#7A7A00  ·  4.554 : 1', style: TextStyle(color: stress['ax.color.accent.text'])))),
        const AfFocusRing(focused: true, child: AfBadge('Protected · #D40C1A', role: 'accounting.red_storno.fg')),
        AfCheckbox('Approved', enabled, toggle), AfDatePicker(date, (d) => setState(() => date = d)),
        AfBottomSheet(controller: sheet, panel: const AfHeading('Organization colors'),
          child: AfButton(onPressed: sheet.show, child: const Text('Sheet'))),
      ]),
      SizedBox(width: 300, child: AfSlider(value: step, max: 10, label: 'Allocation',
        onChanged: (v) => setState(() => step = v))),
      const AfTextField(label: 'Reference', initialValue: 'INV-0418'),
      const AfDisclosure(title: Text('View account'), children: [AfIdentifier('001732')]),
      const AfMetric('Settlement', '12 450,00', .76),
      const AfListTile(title: AfCell(child: Text('Atelier')), subtitle: Text('Protected roles'), trailing: AfBadge('6 / 6')),
      const AfKeyHint('Cmd / Ctrl + K','Commands'),
    ]);
  }

  Widget executive() => Column(crossAxisAlignment: CrossAxisAlignment.start, spacing: 16, children: [
    const Text('DECEMBER   /   2026                                      NORTH STUDIO'),
    const Wrap(spacing: 14, runSpacing: 14, children: [
      SizedBox(width: 290, child: AfMetric('Available cash','3 420 150,00 ₽',.82)),
      SizedBox(width: 290, child: AfMetric('Receivables','812 400,50 ₽',.54)),
      SizedBox(width: 290, child: AfMetric('Due this week','176 000,00 ₽',.24)),
    ]),
    const AfHeading('Coming up'),
    for (final row in [('16 Dec','Studio rent','96 000,00'),('18 Dec','Print house','80 000,00')])
      AfCard(child: AfListTile(title: Text(row.$2), subtitle: Text(row.$1), trailing: Text(row.$3))),
    AfButton(primary: true, onPressed: () => navigate(2), child: const Text('Open ledger →')),
  ]);

  Widget ledger(BuildContext c) => AfSplitView(master: AfCard(child: Column(children: [
    for (var i = 0; i < 12; i++) AfCell(
      child: Row(children: [
        AfIdentifier('JR–${1080+i}      '), Expanded(child: Text(i == 3 ? 'Red storno' : 'Settlement')),
        Text(i == 3 ? '−18 600,00' : '18 600,00', style: TextStyle(fontFamily: 'JetBrains Mono NL',
          color: afColor(c,i == 3 ? 'accounting.red_storno.fg' : 'accounting.debit'))),
      ])),
  ])), detail: AfCard(child: Column(crossAxisAlignment: CrossAxisAlignment.start, spacing: 18, children: [
    const AfHeading('JR–1083'), const AfBadge('Red storno',role:'accounting.red_storno.fg'),
    const Text('15 Dec 2026     /     North Studio'), const AfDivider(), const Text('Reversal of JR–1082'),
    AfButton(onPressed: () => navigate(3), child: const Text('Review document')),
  ])));

  Widget workbench(BuildContext c) => Column(spacing: 14, children: [
    const AfTextField(label: 'RU  ·  Назначение', initialValue: 'Оплата по счёту'),
    const AfTextField(label: 'KK  ·  Құжат', initialValue: 'Ә Ғ Қ Ң Ө Ұ Ү Һ І'),
    const Directionality(textDirection: TextDirection.rtl, child: AfTextField(label: 'البيان', initialValue: 'دفعة مقدمة')),
    AfDatePicker(date, (d) => setState(() => date = d)),
    AfButton(primary: true, onPressed: () => afAlert(c,'Document preview',const AfIdentifier('JR–1083')),
      child: const Text('Preview document')),
    const AfKeyHint('Cmd / Ctrl + K','Commands'),
  ]);

  Widget preview(BuildContext c) => Column(spacing: 12, children: [
    const FrameHud(),
    Wrap(spacing: 16, runSpacing: 16, children: [
      for (final tier in AfEffectTier.values) SizedBox(width: 390, height: 844,
        child: DecoratedBox(decoration: BoxDecoration(color: afColor(c,'sidebar'),
          boxShadow: tier == AfEffectTier.full && AfAppRoot.effects == AfEffectTier.full
            ? const [BoxShadow(color: Color(0x22000000),blurRadius: 16)] : null),
          child: Padding(padding: const EdgeInsets.all(20), child: Column(spacing: 20,
            children: [AfHeading('${tier.name}   /   390 × 844'), executive()])))),
    ]),
  ]);
}

class FrameHud extends StatefulWidget {
  const FrameHud({super.key});
  @override State<FrameHud> createState() => _Hud();
}
class _Hud extends State<FrameHud> {
  String reading = '—';
  void update(List<FrameTiming> frames) {
    final frame = frames.last;
    final us = [frame.buildDuration,frame.rasterDuration].map((d) => d.inMicroseconds).reduce((a,b) => a>b?a:b);
    final next = (us/1000).toStringAsFixed(1);
    if (mounted && next != reading) setState(() => reading = next);
  }
  @override void initState() { super.initState(); SchedulerBinding.instance.addTimingsCallback(update); }
  @override void dispose() { SchedulerBinding.instance.removeTimingsCallback(update); super.dispose(); }
  @override Widget build(BuildContext context) => Text('Frame  $reading ms    /    target < 8.3 ms   ·   120 FPS');
}
