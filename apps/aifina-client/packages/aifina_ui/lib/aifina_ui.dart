/// Thin Flutter Native Managed Forms 2.0 UI renderer (`0%` business logic, `0%` direct DB).
library;

import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:flutter/widgets.dart';
export 'package:flutter/widgets.dart';
export 'src/atelier.dart';
export 'src/aifina_tokens.g.dart';
export 'src/primitives/controls.dart';
export 'src/overlays.dart';

/// Stateless renderer displaying a validated [`UiSchemaV2`] title and money preview.
final class ManagedFormShellView extends StatelessWidget {
  const ManagedFormShellView({
    required this.schema,
    this.previewAmount,
    super.key,
  });

  final UiSchemaV2 schema;
  final MoneyDto? previewAmount;

  @override
  Widget build(BuildContext context) {
    final String amountText = previewAmount?.formatDisplay() ?? '0,00 RUB';
    return Directionality(
      textDirection: TextDirection.ltr,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(schema.title),
          Text(amountText),
        ],
      ),
    );
  }
}
