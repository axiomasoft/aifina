/// Native desktop system file picker for bank statements without extra pub dependencies.
///
/// Returns `null` when the operator cancels the dialog or when no OS file dialog is available.
library;

import 'dart:convert';
import 'dart:io';

import 'bank_statement_import_models.dart';

Future<BankPickedFile?> defaultSystemBankFilePicker() async {
  final String? chosenPath;
  try {
    if (Platform.isLinux) {
      final result = await Process.run('zenity', const <String>[
        '--file-selection',
        '--title=Выберите файл банковской выписки',
      ]);
      if (result.exitCode != 0) return null;
      chosenPath = (result.stdout as String).trim();
    } else if (Platform.isMacOS) {
      final result = await Process.run('osascript', const <String>[
        '-e',
        'POSIX path of (choose file with prompt "Выберите файл банковской выписки")',
      ]);
      if (result.exitCode != 0) return null;
      chosenPath = (result.stdout as String).trim();
    } else if (Platform.isWindows) {
      final result = await Process.run('powershell', const <String>[
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        'Add-Type -AssemblyName System.Windows.Forms;'
            r'$d = New-Object System.Windows.Forms.OpenFileDialog;'
            r'if ($d.ShowDialog() -eq "OK") { [Console]::Write($d.FileName) }',
      ]);
      if (result.exitCode != 0) return null;
      chosenPath = (result.stdout as String).trim();
    } else {
      return null;
    }
  } on ProcessException {
    return null;
  }
  if (chosenPath.isEmpty) return null;
  final file = File(chosenPath);
  if (!await file.exists()) return null;
  final bytes = await file.readAsBytes();
  final name = chosenPath.split(Platform.pathSeparator).last;
  return BankPickedFile(
    name: name,
    base64Bytes: base64Encode(bytes),
    byteLength: bytes.length,
  );
}
