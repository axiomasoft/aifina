import 'dart:async';

import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_contracts/aifina_contracts.dart' show UiSchemaV2;
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

UiSchemaV2 _eightTypesAndNineHeaderFieldsSchema() => UiSchemaV2.fromValidatedJson({
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': 'docs.z11_form',
  'title': 'Форма Z11',
  'root': {
    'id': 'page_root',
    'component': 'AfPage',
    'children': [
      {
        'id': 'header_form',
        'component': 'AfForm',
        'children': [
          {
            'id': 'f_text',
            'component': 'AfField',
            'bind': '/note',
            'fieldKind': 'text',
            'label': 'Примечание',
          },
          {
            'id': 'f_money',
            'component': 'AfField',
            'bind': '/amount',
            'fieldKind': 'money',
            'label': 'Сумма',
          },
          {
            'id': 'f_date',
            'component': 'AfField',
            'bind': '/doc_date',
            'fieldKind': 'date',
            'label': 'Дата',
          },
          {
            'id': 'f_qty11',
            'component': 'AfField',
            'bind': '/qty_primary',
            'fieldKind': 'qty_scaled_11',
            'label': 'Количество (11)',
          },
          {
            'id': 'f_qty_micro',
            'component': 'AfField',
            'bind': '/qty_warehouse',
            'fieldKind': 'qty_micro',
            'label': 'Количество (микро)',
          },
          {
            'id': 'f_bool',
            'component': 'AfField',
            'bind': '/taxable',
            'fieldKind': 'bool',
            'label': 'Облагается НДС',
          },
          {
            'id': 'f_enum',
            'component': 'AfField',
            'bind': '/channel',
            'fieldKind': 'enum',
            'label': 'Канал',
            'options': [
              {'value': 'bank', 'label': 'Банк'},
              {'value': 'cash', 'label': 'Касса'},
            ],
          },
          {
            'id': 'f_basis',
            'component': 'AfField',
            'bind': '/contract',
            'fieldKind': 'ref',
            'label': 'Договор',
          },
          {
            'id': 'f_dependent',
            'component': 'AfField',
            'bind': '/appendix',
            'fieldKind': 'ref',
            'label': 'Приложение (9-е поле)',
            'dependsOn': 'f_basis',
          },
        ],
      },
    ],
  },
});

bool _fieldHasFocus(WidgetTester t, String id) {
  final widget = t.widget<AfTextField>(find.byKey(ValueKey('af_field_$id')));
  return widget.focusNode?.hasFocus == true;
}

void main() {
  testWidgets(
    'Z11: F4 and button open lookup, stale search reply discarded, dependent reset on basis change, error summary & 9th field disclosure',
    (t) async {
      await t.binding.setSurfaceSize(const Size(1366, 768));
      addTearDown(() => t.binding.setSurfaceSize(null));

      final staleSearch = Completer<List<FormLookupOption>>();
      final freshSearch = Completer<List<FormLookupOption>>();
      final changed = <String, Object?>{};
      var callNo = 0;

      await t.pumpWidget(
        AfFormRenderer(
          schema: _eightTypesAndNineHeaderFieldsSchema(),
          errors: const [
            FormFieldErrorItem(
              fieldId: 'f_money',
              rowId: 'row_2',
              message: 'Неверная сумма',
            ),
          ],
          onFieldChange: (id, value) => changed[id] = value,
          lookup: (req) {
            callNo++;
            if (req.query == 'slow') return staleSearch.future;
            if (req.query == 'fast') return freshSearch.future;
            if (req.fieldId == 'f_dependent') {
              return Future.value(const [
                FormLookupOption(value: 'app_1', label: 'Приложение №1'),
              ]);
            }
            return Future.value(const [
              FormLookupOption(value: 'ctr_1', label: 'Договор №1'),
              FormLookupOption(value: 'ctr_2', label: 'Договор №2'),
            ]);
          },
        ),
      );
      await t.pumpAndSettle();

      // 1. Verify error summary routes focus directly to the failing field.
      expect(find.byKey(const ValueKey('af_form_error_summary')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('af_error_item_0')));
      await t.pumpAndSettle();
      expect(_fieldHasFocus(t, 'f_money'), isTrue);

      // 2. Verify all 8 field kinds: fill text, money, date, qty11, qty_micro, bool, enum.
      await t.enterText(find.byKey(const ValueKey('af_field_f_text')), 'Заметка');
      await t.enterText(find.byKey(const ValueKey('af_field_f_money')), '1250,50');
      await t.enterText(find.byKey(const ValueKey('af_field_f_date')), '2026-12-26');
      await t.enterText(find.byKey(const ValueKey('af_field_f_qty11')), '2.5');
      await t.enterText(find.byKey(const ValueKey('af_field_f_qty_micro')), '1.25');
      await t.tap(find.textContaining('Облагается НДС'));
      await t.tap(find.text('Банк'));
      await t.pumpAndSettle();
      expect(changed['f_bool'], isTrue);
      expect(changed['f_enum'], 'bank');

      // 3. 9th header field is behind disclosure and becomes reachable when opened.
      expect(find.byKey(const ValueKey('af_field_f_dependent')), findsNothing);
      await t.tap(find.byKey(const ValueKey('af_header_more_header_form')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_field_f_dependent')), findsOneWidget);

      // 4. Open lookup via picker button -> slow query -> fast query -> fast wins -> stale ignored.
      await t.tap(find.byKey(const ValueKey('af_lookup_btn_f_basis')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_lookup_panel')), findsOneWidget);

      await t.enterText(find.byKey(const ValueKey('af_lookup_search_input')), 'slow');
      await t.pump();
      await t.enterText(find.byKey(const ValueKey('af_lookup_search_input')), 'fast');
      await t.pump();

      freshSearch.complete(const [
        FormLookupOption(value: 'ctr_fast', label: 'Актуальный договор'),
      ]);
      await t.pumpAndSettle();
      expect(find.text('Актуальный договор'), findsOneWidget);

      // Deliver stale first response AFTER second response — must NOT overwrite!
      staleSearch.complete(const [
        FormLookupOption(value: 'ctr_stale', label: 'Устаревший договор'),
      ]);
      await t.pumpAndSettle();
      expect(find.text('Устаревший договор'), findsNothing);
      expect(find.text('Актуальный договор'), findsOneWidget);

      // Select option -> focus returns to originating ref field `f_basis`.
      await t.tap(find.byKey(const ValueKey('af_lookup_opt_ctr_fast')));
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_lookup_panel')), findsNothing);
      expect(changed['f_basis'], 'ctr_fast');
      expect(_fieldHasFocus(t, 'f_basis'), isTrue);

      // 5. Fill dependent field via F4, then cancel a second F4 lookup and verify focus return.
      await t.tap(find.byKey(const ValueKey('af_field_f_dependent')));
      await t.pumpAndSettle();
      await t.sendKeyEvent(LogicalKeyboardKey.f4);
      await t.pumpAndSettle();
      expect(find.byKey(const ValueKey('af_lookup_panel')), findsOneWidget);
      await t.tap(find.byKey(const ValueKey('af_lookup_opt_app_1')));
      await t.pumpAndSettle();
      expect(changed['f_dependent'], 'app_1');
      expect(_fieldHasFocus(t, 'f_dependent'), isTrue);

      await t.sendKeyEvent(LogicalKeyboardKey.f4);
      await t.pumpAndSettle();
      await t.tap(find.byKey(const ValueKey('af_lookup_cancel')));
      await t.pumpAndSettle();
      expect(_fieldHasFocus(t, 'f_dependent'), isTrue);

      // 6. Change basis (`f_basis`): dependent resets with explanation, unrelated fields preserved!
      await t.enterText(find.byKey(const ValueKey('af_field_f_basis')), 'ctr_other');
      await t.pumpAndSettle();
      expect(changed['f_dependent'], isNull);
      expect(find.byKey(const ValueKey('af_field_note_f_dependent')), findsOneWidget);
      expect(find.textContaining('сброшено'), findsOneWidget);
      expect(find.text('Заметка'), findsWidgets);
      expect(find.text('1250,50'), findsWidgets);
      expect(callNo, greaterThanOrEqualTo(4));
      expect(t.takeException(), isNull);
    },
  );

  testWidgets('Z11: failed lookup keeps draft and allows retry cleanly', (t) async {
    var shouldFail = true;
    await t.pumpWidget(
      AfFormRenderer(
        schema: _eightTypesAndNineHeaderFieldsSchema(),
        lookup: (req) async {
          if (shouldFail) throw StateError('503 unavailable');
          return const [
            FormLookupOption(value: 'ctr_ok', label: 'Повторный договор'),
          ];
        },
      ),
    );
    await t.pumpAndSettle();
    await t.enterText(find.byKey(const ValueKey('af_field_f_text')), 'Черновик сохранён');
    await t.tap(find.byKey(const ValueKey('af_lookup_btn_f_basis')));
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('af_lookup_error')), findsOneWidget);
    expect(find.text('Черновик сохранён'), findsWidgets);

    shouldFail = false;
    await t.enterText(find.byKey(const ValueKey('af_lookup_search_input')), 'retry');
    await t.pumpAndSettle();
    expect(find.byKey(const ValueKey('af_lookup_error')), findsNothing);
    expect(find.text('Повторный договор'), findsOneWidget);
    await t.tap(find.byKey(const ValueKey('af_lookup_cancel')));
    await t.pumpAndSettle();
    expect(_fieldHasFocus(t, 'f_basis'), isTrue);
  });
}
