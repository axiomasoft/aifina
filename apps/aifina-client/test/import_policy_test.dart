import 'dart:convert';
import 'dart:io';
import 'package:analyzer/dart/analysis/utilities.dart';
import 'package:analyzer/dart/ast/ast.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:yaml/yaml.dart';

void main() {
  test('native client and naked UI import boundaries', () {
    final rules = (loadYaml(File('analysis_options.yaml').readAsStringSync()) as YamlMap)['aifina_imports'] as YamlMap;
    final banned = (rules['forbidden'] as YamlList).cast<String>();
    final private = (rules['private'] as YamlMap).cast<String,String>();
    final config = jsonDecode(File('.dart_tool/package_config.json').readAsStringSync()) as Map<String,Object?>;
    final packages = (config['packages'] as List<Object?>).cast<Map<String,Object?>>();
    final naked = packages.singleWhere((p) => p['name'] == 'naked_ui');
    final source = File('.dart_tool/package_config.json').absolute.uri.resolve(naked['rootUri'] as String);
    for (final root in ['lib','test','integration_test','packages','tool',Directory.fromUri(source).path + '/lib']) {
      for (final file in Directory(root).listSync(recursive:true, followLinks:false).whereType<File>()) {
        final path = file.path.replaceAll('\\','/');
        if (!path.endsWith('.dart') || path.contains('/.dart_tool/')) continue;
        final unit = parseString(content:file.readAsStringSync()).unit;
        for (final d in unit.directives.whereType<NamespaceDirective>()) {
          for (final uri in [d.uri, ...d.configurations.map((c) => c.uri)]) {
            final target = Uri.parse(uri.stringValue!).normalizePath();
            if (target.scheme != 'package') continue;
            final name = target.path;
            expect(banned.any((k) => name == k || name.startsWith('$k/')), isFalse, reason: '$path → $target');
            if (private[target.pathSegments.first] case final String prefix) {
              if (!path.startsWith(Directory.fromUri(source).path)) expect(path,startsWith(prefix));
            }
          }
        }
      }
    }
  });
}
