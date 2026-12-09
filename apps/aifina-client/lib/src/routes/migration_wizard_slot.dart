import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:ulid/ulid.dart';

import '../transport/aifina_transport.dart';

class MigrationWizardSlot extends StatefulWidget {
  const MigrationWizardSlot({
    super.key,
    required this.api,
    required this.orgId,
  });
  final PersonaTransport api;
  final String orgId;
  @override
  State<MigrationWizardSlot> createState() => _Wizard();
}

class _Wizard extends State<MigrationWizardSlot> {
  late final schema = widget.api
      .load('migration.wizard')
      .then(UiSchemaV2.fromValidatedJson);
  final input = TextEditingController();
  PersonaJson? operation;
  String result = '', retry = '';
  bool busy = false;
  @override
  void dispose() {
    input.dispose();
    super.dispose();
  }

  Future<void> submit() async {
    final op = operation;
    if (busy || op == null) return;
    setState(() => busy = true);
    try {
      if (retry.isEmpty) retry = 'cmd_${Ulid().toString().toUpperCase()}';
      final value = await widget.api.migrationOperation(
        op,
        jsonDecode(input.text) as PersonaJson,
        widget.orgId,
        retry,
      );
      if (mounted)
        setState(
          () => result = const JsonEncoder.withIndent('  ').convert(value),
        );
    } catch (e) {
      if (mounted) setState(() => result = e.toString());
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => Scaffold(
    appBar: AppBar(title: const Text('Migration')),
    body: FutureBuilder<UiSchemaV2>(
      future: schema,
      builder: (ctx, snap) {
        if (snap.hasError) return Text(snap.error.toString());
        final doc = snap.data;
        if (doc == null) return const CircularProgressIndicator();
        final root = doc.rawJson['root'] as PersonaJson;
        final ops = doc.rawJson['operations'] as PersonaJson;
        return ListView(
          children: [
            Text(doc.title),
            Wrap(
              children: [
                for (final node
                    in (root['children'] as List<Object?>).cast<PersonaJson>())
                  TextButton(
                    onPressed: busy
                        ? null
                        : () => setState(() {
                            operation = ops[node['id']] as PersonaJson;
                            input.text = const JsonEncoder.withIndent('  ')
                                .convert(operation?['example']);
                            retry = '';
                            result = '';
                          }),
                    child: Text(node['title'] as String),
                  ),
              ],
            ),
            if (operation != null) ...[
              TextField(
                controller: input,
                enabled: !busy,
                maxLines: 10,
                onChanged: (_) => retry = '',
                decoration: const InputDecoration(labelText: 'Request JSON'),
              ),
              TextButton(
                onPressed: busy ? null : submit,
                child: Text(operation?['write'] == true ? 'Submit' : 'Read'),
              ),
            ],
            SelectableText(result),
          ],
        );
      },
    ),
  );
}
