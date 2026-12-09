import 'package:material_ui/material_ui.dart';

import '../transport/aifina_transport.dart';

Iterable<PersonaJson> screenNodes(PersonaJson root) sync* {
  yield root;
  for (final child in (root['children'] as List<Object?>? ?? []).cast<PersonaJson>()) {
    yield* screenNodes(child);
  }
}

class AfOwnerCockpitView extends StatelessWidget {
  const AfOwnerCockpitView({super.key, required this.screen});
  final PersonaJson screen;
  @override
  Widget build(BuildContext context) {
    final schema = (screen['document'] as PersonaJson)['schemaJson'] as PersonaJson;
    final bindings = screen['bindings'] as PersonaJson;
    String money(Object? value) => MoneyDto.fromJson(value as PersonaJson).formatDisplay();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(schema['title'] as String),
        for (final n in screenNodes(schema['root'] as PersonaJson))
          if (bindings[n['id']] case final PersonaJson b)
            if (b['kind'] == 'AxfNarrativeData')
              Text(b['text'] as String)
            else if (b['kind'] == 'AxfSignalData')
              Semantics(
                label: b['intent'] as String,
                child: Card(
                  key: ValueKey(n['id'] as String),
                  child: ListTile(
                    title: Text(n['label'] as String),
                    subtitle: Text(
                      'Comparison ${money(b['comparison'])}${b['scheduledDays'] == null ? '' : ' · ${(b['scheduledDays'] as List<Object?>).join(' / ')}'}',
                    ),
                    trailing: Text(money(b['value'])),
                  ),
                ),
              ),
      ],
    );
  }
}
