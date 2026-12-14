import 'dart:io';
import 'package:aifina_ui/aifina_ui.dart';

/// Run a Linux profile build with --dart-define=AF_BENCH=true.
class ThemeBenchmark extends StatefulWidget {
  const ThemeBenchmark({super.key});
  @override State<ThemeBenchmark> createState() => _Bench();
}

class _Bench extends State<ThemeBenchmark> {
  final mode = ValueNotifier(const AfThemeData());
  @override void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) => measure());
  }

  Future<void> measure() async {
    final frames = WidgetsBinding.instance;
    const compact = AfThemeData(density: AfDensity.compact);
    const dark = AfThemeData(density: AfDensity.compact, brightness: Brightness.dark);
    for (final data in [compact, const AfThemeData(), dark, const AfThemeData()]) {
      mode.value = data;
      await frames.endOfFrame;
      await Future<void>.delayed(const Duration(milliseconds: 220));
    }
    // Measure the work in the switch frame separately from waiting for vsync.
    Future<int> switchFrame(AfThemeData data) async {
      final timer = Stopwatch();
      frames.scheduleFrameCallback((_) { timer.start(); mode.value = data; });
      await frames.endOfFrame;
      return timer.elapsedMicroseconds;
    }
    final discrete = await switchFrame(compact);
    final animated = await switchFrame(dark);
    await Future<void>.delayed(const Duration(milliseconds: 200));
    stdout.writeln('210 widgets · density ${discrete}us · animation first frame ${animated}us');
    exit(discrete < 12000 && animated < 50000 ? 0 : 1);
  }

  @override Widget build(BuildContext context) => ValueListenableBuilder(
    valueListenable: mode,
    child: SingleChildScrollView(child: Wrap(children: [
      for (var i = 0; i < 210; i++) SizedBox(width: 60, child: AfCell(child: Text('A $i'))),
    ])),
    builder: (_, data, child) => AfAppRoot(home: child!, theme: data));
}
