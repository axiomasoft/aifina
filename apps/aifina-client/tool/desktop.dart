// dart tool/desktop.dart windows|macos|linux [gallery] [--profile]
// Recreate stock IDE projects from Flutter 3.50.3. Never overwrite runner sources.
import 'dart:io';

void run(String tool, List<String> args) {
  final result = Process.runSync(tool, args, runInShell: Platform.isWindows);
  stdout.write(result.stdout);
  stderr.write(result.stderr);
  if (result.exitCode != 0) exit(result.exitCode);
}

void main(List<String> args) {
  final os = args.first;
  if (!['windows','macos','linux'].contains(os)) throw ArgumentError(os);
  final template = Directory('build/desktop_template');
  run('flutter', ['create','--no-pub','--platforms=$os','--project-name=aifina_client',
    '--org=io.aifina',template.path]);
  for (final file in template.listSync(recursive: true).whereType<File>()) {
    final path = file.path.substring(template.path.length + 1);
    if (!path.startsWith('$os${Platform.pathSeparator}')) continue;
    if (File(path).existsSync()) continue;
    File(path).parent.createSync(recursive: true);
    file.copySync(path);
  }
  if (args.contains('--prepare')) return;
  run('flutter',['pub','get','--enforce-lockfile']);
  final gallery = args.contains('gallery');
  var target = gallery ? 'packages/aifina_ui_gallery/lib/main.dart' : 'lib/main.dart';
  if (os == 'macos') {
    run('dart',['run','macos/ffigen.dart']);
    final package = gallery ? 'aifina_ui_gallery' : 'aifina_client';
    target = 'build/desktop_main.dart';
    File(target).writeAsStringSync("""
import 'vibrancy.g.dart';
import 'package:$package/main.dart' as app;
void main(List<String> args) { AfVibrancy.install(); app.main(args); }
""");
  }
  run('flutter', ['build',os,'-t',target,if (args.contains('--benchmark')) '--dart-define=AF_BENCH=true', if (args.contains('--profile')) '--profile']);
}
