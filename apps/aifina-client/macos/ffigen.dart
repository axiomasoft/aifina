import 'dart:io';
import 'package:ffigen/ffigen.dart';

void main() => FfiGenerator(
  headers: Headers(entryPoints: [Platform.script.resolve('Vibrancy.h')]),
  objectiveC: ObjectiveC(interfaces: Interfaces.includeSet({'AfVibrancy'})),
  output: Output(dartFile: Uri.base.resolve('build/vibrancy.g.dart')),
).generate();
