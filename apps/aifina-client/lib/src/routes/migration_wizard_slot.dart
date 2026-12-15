import 'dart:convert';
import 'dart:io';

import 'package:aifina_ui/aifina_ui.dart';
import 'package:ulid/ulid.dart';

import '../transport/aifina_transport.dart';

class MigrationWizardSlot extends StatefulWidget {
  const MigrationWizardSlot({super.key, required this.api, required this.orgId});
  final PersonaTransport api;
  final String orgId;
  @override
  State<MigrationWizardSlot> createState() => _Wizard();
}

class _Wizard extends State<MigrationWizardSlot> {
  late final schema = widget.api.load('migration.wizard').then(UiSchemaV2.fromValidatedJson);
  PersonaJson input = {}, shared = {};
  String path = '';
  final accounts = <String>{};
  List<Widget> evidence = [];
  int step = 0;
  Iterable<Widget> fields(PersonaJson data, String prefix) sync* {
    for (final entry in data.entries) {
      final v = entry.value, k = entry.key;
      if (v is PersonaJson) {
        yield Text(k);
        yield* fields(v, '$prefix/$k');
      } else if (v is String) {
        yield AfTextField(
          key: ValueKey('$prefix/$k'),
          label: k,
          initialValue: v,
          enabled: !busy,
          onChanged: (value) {
            data[k] = value;
            retry = '';
          },
        );
      }
    }
  }

  Future<void> ingest() async {
    final api = widget.api;
    if (api is! NativePersonaTransport || busy) return;
    setState(() => busy = true);
    try {
      if (retry.isEmpty) retry = 'cmd_${Ulid().toString().toUpperCase()}';
      final ref = await api.importBlob(File(path), retry);
      final receipt = await api.migrationOperation(
        {'key': 'migration.ingest', 'write': true},
        {
          'blobRef': ref,
          'topology': 'ACCOUNTING_SINGLE',
          'source': path.endsWith('.xml')
              ? 'enterprise_data'
              : path.endsWith('.afmig')
              ? 'afmig'
              : 'zero_epf',
        },
        widget.orgId,
        retry,
      );
      accounts.clear();
      shared = {'batchId': receipt['aggregateId']};
      operation = null;
      evidence = [];
      result = 'Загружено · ${shared["batchId"]}';
      retry = '';
    } catch (_) {
      result = 'Проверьте исходный файл и повторите.';
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  PersonaJson? operation;
  String result = '', retry = '';
  bool busy = false;
  Future<void> submit() async {
    final op = operation;
    if (busy || op == null) return;
    setState(() => busy = true);
    try {
      if (retry.isEmpty) retry = 'cmd_${Ulid().toString().toUpperCase()}';
      final value = await widget.api.migrationOperation(op, input, widget.orgId, retry);
      if (!mounted) return;
      for (final key in ['runId', 'batchId', 'donorId']) {
        if (input.containsKey(key)) shared[key] = input[key];
      }
      final data = value['data'] as PersonaJson? ?? value;
      final report = data['result'] as PersonaJson?;
      final facts = report?['evidence'] as PersonaJson?;
      if (data['rows'] is List<Object?>) accounts.clear();
      evidence = [
        for (final row in (data['rows'] as List<Object?>? ?? []).cast<PersonaJson>()) staged(row),
        if (facts?['gates'] case final PersonaJson gates)
          for (final key in ['gate1', 'gate2', 'gate3'])
            Text('$key · ${(gates[key] as PersonaJson)["passed"] == true ? "Сверено" : "Расхождение"}'),
        if (facts?['periodCloseBlocker'] case {'delta': final PersonaJson delta})
          Text('MigrationSuspense · ${MoneyDto.fromJson(delta).formatDisplay()} · Закрытие периода заблокировано'),
        if (data['difference'] case final PersonaJson delta) Text(MoneyDto.fromJson(delta).formatDisplay()),
        if (report?['pdf'] case final String ref) AfIdentifier(ref),
      ];
      result = (data['status'] ?? data['aggregateId'] ?? 'Готово') as String;
    } catch (_) {
      if (mounted) result = 'Проверьте данные и повторите действие.';
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Widget staged(PersonaJson row) {
    final raw = jsonDecode(row['raw'] as String) as PersonaJson;
    if (raw['role'] == 'CONTROL_OSV' && raw['account'] is String) accounts.add(raw['account'] as String);
    final pair = (raw['balances'] as PersonaJson?)?['closing'] as List<Object?>?;
    return Text(
      [
        raw['role'],
        raw['account'],
        if (pair != null)
          for (final m in pair) MoneyDto.fromJson(m as PersonaJson).formatDisplay(),
      ].whereType<String>().join(' · '),
    );
  }

  @override
  Widget build(BuildContext context) => AfPage(
    title: Navigator.canPop(context) ? 'Migration' : null,
    body: FutureBuilder<UiSchemaV2>(
      future: schema,
      builder: (ctx, snap) {
        if (snap.hasError) return const Text('Закройте мастер и повторите подключение');
        final doc = snap.data;
        if (doc == null) return Semantics(liveRegion: true, child: const Text('Loading…'));
        final root = doc.rawJson['root'] as PersonaJson;
        final ops = doc.rawJson['operations'] as PersonaJson;
        return ListView(
          children: [
            Text(doc.title),
            Wrap(
              children: [
                for (final (i, label) in ['1 · Загрузка', '2 · Сопоставление', '3 · Сверка'].indexed)
                  AfButton(
                    primary: step == i,
                    onPressed: busy
                        ? null
                        : () => setState(() {
                            step = i;
                            operation = null;
                            result = '';
                            evidence = [];
                            retry = '';
                          }),
                    child: Text(label),
                  ),
              ],
            ),
            if (step == 0 && widget.api is NativePersonaTransport) ...[
              AfTextField(
                enabled: !busy,
                label: 'Путь к выгрузке',
                onChanged: (v) {
                  path = v;
                  retry = '';
                },
              ),
              AfButton(onPressed: busy ? null : ingest, child: const Text('Импортировать')),
            ],
            Wrap(
              children: [
                for (final node in (root['children'] as List<Object?>).cast<PersonaJson>())
                  if ((const {'batch': 0, 'confirm': 1, 'opening': 1}[node['id']] ?? 2) == step)
                    AfButton(
                      onPressed: busy
                          ? null
                          : () => setState(() {
                              operation = ops[node['id']] as PersonaJson;
                              input = jsonDecode(jsonEncode(operation?['example'])) as PersonaJson;
                              if (node['id'] == 'confirm' && accounts.isNotEmpty) {
                                final example = (input['mappings'] as PersonaJson).values.first as PersonaJson;
                                input['mappings'] = {
                                  for (final code in accounts) code: {...example, 'target': code},
                                };
                              }
                              for (final key in ['batchId', 'runId', 'donorId']) {
                                if (input.containsKey(key))
                                  input[key] =
                                      shared[key] ??
                                      switch (key) {
                                        'runId' => 'mig_${Ulid()}',
                                        'donorId' => 'src_${Ulid()}',
                                        _ => '',
                                      };
                              }
                              evidence = [];
                              retry = '';
                              result = '';
                            }),
                      child: Text(node['title'] as String),
                    ),
              ],
            ),
            if (operation != null) ...[
              ...fields(input, operation!['key'] as String),
              AfButton(onPressed: busy ? null : submit, child: Text(operation?['write'] == true ? 'Submit' : 'Read')),
            ],
            Text(result),
            ...evidence,
          ],
        );
      },
    ),
  );
}
