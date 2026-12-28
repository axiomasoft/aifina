import 'dart:async';

import 'package:aifina_client/src/grid/ax_windowed_grid_source.dart';
import 'package:aifina_client/src/ui_schema/af_form_renderer.dart';
import 'package:aifina_contracts/aifina_contracts.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

UiSchemaV2 _projectSchema() => UiSchemaV2.fromValidatedJson(<String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'revisionId': 'cst_00000000000000000000000001',
      'schemaId': 'project.card',
      'entityRef': 'doc.order',
      'brandOklch': <String>['0', '0', '0'],
      'title': 'Проект заказа',
      'root': <String, Object?>{
        'id': 'project_page',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{
            'id': 'project_section',
            'component': 'AfSection',
            'title': 'Реквизиты проекта',
            'children': <Object?>[
              <String, Object?>{
                'id': 'project_name',
                'component': 'AfField',
                'label': 'Название проекта',
                'value': 'Запуск филиала',
              },
            ],
          },
        ],
      },
    });

SlotContribution _hostContribution() => SlotContribution(
      moduleId: 'host_project',
      generation: 1,
      extensionUlid: 'ext_00000000000000000000000010',
      extensionSlug: 'pubhub.host.project',
      trustTier: 'first_party',
      priority: 1,
      targetSlot: kFallbackExtraAttributesSlot,
      schema: UiSchemaV2.fromValidatedJson(<String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'revisionId': 'cst_00000000000000000000000010',
        'schemaId': 'host_meta',
        'entityRef': 'doc.order',
        'brandOklch': <String>['0', '0', '0'],
        'title': 'Карточка проекта',
        'root': <String, Object?>{
          'id': 'host_page',
          'component': 'AfPage',
          'children': <Object?>[
            <String, Object?>{
              'id': 'host_section',
              'component': 'AfSection',
              'title': 'Проект сохранён',
            },
          ],
        },
      }),
    );

SlotContribution _curatorContribution({
  required int generation,
  required String targetSlot,
  bool fieldRequired = false,
  bool topRequired = false,
  String? initialValue,
  String trustTier = 'verified',
}) =>
    SlotContribution(
      moduleId: 'curator_mod',
      generation: generation,
      extensionUlid: 'ext_00000000000000000000000020',
      extensionSlug: 'pubhub.vendor.curator',
      trustTier: trustTier,
      priority: 2,
      targetSlot: targetSlot,
      required: topRequired,
      schema: UiSchemaV2.fromValidatedJson(<String, Object?>{
        'schemaVersion': 'aifina.ui/v2',
        'revisionId': 'cst_0000000000000000000000002$generation',
        'schemaId': 'curator_ext',
        'entityRef': 'doc.order',
        'brandOklch': <String>['0', '0', '0'],
        'title': 'Куратор',
        'root': <String, Object?>{
          'id': 'curator_page',
          'component': 'AfPage',
          'children': <Object?>[
            <String, Object?>{
              'id': 'curator_section',
              'component': 'AfSection',
              'title': 'Куратор проекта',
              'children': <Object?>[
                <String, Object?>{
                  'id': 'curator_field',
                  'component': 'AfField',
                  'bind': '/curator',
                  'label': 'Куратор',
                  'fieldKind': 'text',
                  if (fieldRequired) 'required': true,
                  if (initialValue != null) 'value': initialValue,
                },
              ],
            },
          ],
        },
      }),
    );

void main() {
  test(
    'enforces Flutter slot capabilities, rejects forbidden/invalid slots, and returns exact unavailable node',
    () {
      final registry = ContributionRegistry.slots(
        aliases: const <String, String>{'doc.alias': kForbiddenThirdPartySlot},
      );
      registry.applyModuleEpoch(
        'host_project',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      registry.applyModuleEpoch(
        'curator_mod',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      registry.register(_hostContribution());

      // Forbidden third-party sidebar slot (direct and via alias).
      for (final slot in <String>[kForbiddenThirdPartySlot, 'doc.alias']) {
        expect(
          () => registry.register(
            _curatorContribution(generation: 1, targetSlot: slot),
          ),
          throwsA(
            isA<SlotPlacementException>()
                .having((e) => e.code, 'code', kSlotForbiddenError),
          ),
        );
      }

      // Unknown non-doc.* slot is rejected outright.
      expect(
        () => registry.register(
          _curatorContribution(generation: 1, targetSlot: 'custom.panel'),
        ),
        throwsA(
          isA<SlotPlacementException>()
              .having((e) => e.code, 'code', 'Unknown slot'),
        ),
      );

      // Forbidden boundary key (org_id) is rejected.
      final badBoundary = SlotContribution(
        moduleId: 'curator_mod',
        generation: 1,
        extensionUlid: 'ext_00000000000000000000000021',
        extensionSlug: 'pubhub.vendor.bad',
        trustTier: 'verified',
        priority: 3,
        targetSlot: kFallbackExtraAttributesSlot,
        schema: UiSchemaV2.fromValidatedJson(<String, Object?>{
          'schemaVersion': 'aifina.ui/v2',
          'schemaId': 'bad_ext',
          'title': 'Bad',
          'org_id': 'org_01J00000000000000000000001',
          'root': <String, Object?>{'id': 'p', 'component': 'AfPage'},
        }),
      );
      expect(
        () => registry.register(badBoundary),
        throwsA(isA<FormatException>()),
      );

      // Desktop capability resolves header.right directly.
      final desktopSlots = flutterSlotsForSize(const Size(1280, 800));
      final desktopPlacement = registry.register(
        _curatorContribution(
          generation: 1,
          targetSlot: 'doc.sales_invoice.header.right',
          fieldRequired: true,
        ),
        supportedSlots: desktopSlots,
      );
      expect(
        desktopPlacement,
        const SlotPlacement(
          requestedSlot: 'doc.sales_invoice.header.right',
          resolvedSlot: 'doc.sales_invoice.header.right',
          fallbackUsed: false,
          fallbackPath: null,
        ),
      );

      // Mobile/compact capability rejects required header.right with exact unavailable node.
      final mobileSlots = flutterSlotsForSize(const Size(390, 844));
      final mobileRegistry = ContributionRegistry.slots(
        supportedSlots: mobileSlots,
      );
      mobileRegistry.applyModuleEpoch(
        'host_project',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      mobileRegistry.applyModuleEpoch(
        'curator_mod',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      mobileRegistry.register(_hostContribution());

      expect(
        () => mobileRegistry.register(
          _curatorContribution(
            generation: 1,
            targetSlot: 'doc.sales_invoice.header.right',
            fieldRequired: true,
          ),
        ),
        throwsA(
          isA<SlotPlacementException>()
              .having((e) => e.code, 'code', kRequiredSlotUnavailableError)
              .having(
                (e) => e.requestedSlot,
                'requestedSlot',
                'doc.sales_invoice.header.right',
              )
              .having((e) => e.unavailableNodeId, 'nodeId', 'curator_field')
              .having((e) => e.unavailableNodeLabel, 'nodeLabel', 'Куратор')
              .having((e) => e.unavailableNodePath, 'nodePath', '/curator'),
        ),
      );
      // Host entry untouched after blocked registration.
      expect(
        mobileRegistry
            .resolve(kFallbackExtraAttributesSlot)
            .map((e) => e.extensionSlug),
        <String>['pubhub.host.project'],
      );

      // Optional header.right on mobile falls back to Inspector -> Extra attributes.
      final mobileOpt = mobileRegistry.register(
        _curatorContribution(
          generation: 1,
          targetSlot: 'doc.sales_invoice.header.right',
        ),
      );
      expect(
        mobileOpt,
        const SlotPlacement(
          requestedSlot: 'doc.sales_invoice.header.right',
          resolvedSlot: kFallbackExtraAttributesSlot,
          fallbackUsed: true,
          fallbackPath: kFallbackExtraAttributesPath,
        ),
      );

      // Legacy payload without `required` resolves cleanly on unknown doc.*.
      final legacyPlaced = registry.register(
        SlotContribution(
          moduleId: 'curator_mod',
          generation: 1,
          extensionUlid: 'ext_00000000000000000000000030',
          extensionSlug: 'pubhub.vendor.legacy',
          trustTier: 'verified',
          priority: 5,
          targetSlot: 'doc.removed',
          schema: UiSchemaV2.fromValidatedJson(<String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'revisionId': 'cst_00000000000000000000000030',
            'schemaId': 'legacy_route',
            'entityRef': 'route',
            'title': 'Legacy',
            'root': <String, Object?>{'id': 'lp', 'component': 'AfPage'},
          }),
        ),
      );
      expect(legacyPlaced.fallbackUsed, isTrue);
      expect(legacyPlaced.fallbackPath, kFallbackExtraAttributesPath);

      // Legacy toolbar overflow constructor still orders by trust tier.
      final toolbar = ContributionRegistry(<Json>[
        <String, Object?>{
          'label': 'Community',
          'extensionId': 'ext_1',
          'trustTier': 'community',
        },
        <String, Object?>{
          'label': 'First',
          'extensionId': 'ext_1',
          'trustTier': 'first_party',
        },
      ]);
      expect(toolbar.inline.single['label'], 'First');
      expect(toolbar.more.single['label'], 'Community');
    },
  );

  testWidgets(
    'H20: blocks required curator in unknown doc.*, falls back optional to Inspector, persists across reopen/resize, upgrades and revokes preserving project',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 800));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final registry = ContributionRegistry.slots();
      registry.applyModuleEpoch(
        'host_project',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      registry.applyModuleEpoch(
        'curator_mod',
        const ModuleEpoch(generation: 1, state: ModuleEpochState.active),
      );
      registry.register(_hostContribution());

      // 1. Required curator field in unknown doc.* blocks publication (field-level & top-level).
      expect(
        () => registry.register(
          _curatorContribution(
            generation: 1,
            targetSlot: 'doc.unknown_order.header.right',
            fieldRequired: true,
          ),
        ),
        throwsA(
          isA<SlotPlacementException>()
              .having((e) => e.code, 'code', kRequiredSlotUnavailableError)
              .having((e) => e.unavailableNodeId, 'nodeId', 'curator_field')
              .having((e) => e.unavailableNodePath, 'nodePath', '/curator'),
        ),
      );
      expect(
        () => registry.register(
          _curatorContribution(
            generation: 1,
            targetSlot: 'doc.unknown_order.header.right',
            topRequired: true,
          ),
        ),
        throwsA(
          isA<SlotPlacementException>()
              .having((e) => e.code, 'code', kRequiredSlotUnavailableError)
              .having((e) => e.unavailableNodeId, 'nodeId', 'curator_page'),
        ),
      );
      expect(
        registry
            .resolve(kFallbackExtraAttributesSlot)
            .map((e) => e.extensionSlug),
        <String>['pubhub.host.project'],
      );

      // 2. Optional curator field moves to fallback slot with explicit Inspector path.
      final placedV1 = registry.register(
        _curatorContribution(
          generation: 1,
          targetSlot: 'doc.unknown_order.header.right',
          initialValue: 'Петров П.П.',
        ),
      );
      expect(placedV1.resolvedSlot, kFallbackExtraAttributesSlot);
      expect(placedV1.fallbackUsed, isTrue);
      expect(placedV1.fallbackPath, kFallbackExtraAttributesPath);

      final fieldValues = <String, String>{};
      final projectSchema = _projectSchema();

      await tester.pumpWidget(
        AfFormRenderer(
          schema: projectSchema,
          slotRegistry: registry,
          fieldValues: fieldValues,
        ),
      );
      await tester.pumpAndSettle();

      // Host project is visible immediately; fallback disclosure shows exact Inspector path.
      expect(find.text('Проект сохранён'), findsOneWidget);
      expect(find.text(kFallbackExtraAttributesPath), findsOneWidget);
      expect(find.text('Куратор'), findsNothing);

      // Expand Inspector -> Extra attributes and edit curator value.
      await tester.tap(find.text(kFallbackExtraAttributesPath));
      await tester.pumpAndSettle();
      expect(find.text('Куратор'), findsOneWidget);
      expect(
        find.text(
          'Запрошено: doc.unknown_order.header.right · Размещено: doc.common.extra_attributes',
        ),
        findsOneWidget,
      );
      final curatorField = find.byKey(const ValueKey('af_field_curator_field'));
      expect(curatorField, findsOneWidget);
      await tester.enterText(
        find.descendant(of: curatorField, matching: find.byType(EditableText)),
        'Иванов И.И.',
      );
      await tester.pumpAndSettle();
      expect(fieldValues['curator_field'], 'Иванов И.И.');

      // 3. Upgrade module gen 1 -> gen 2; gen 1 is cleared while host stays intact.
      registry.applyModuleEpoch(
        'curator_mod',
        const ModuleEpoch(generation: 2, state: ModuleEpochState.active),
      );
      await tester.pumpAndSettle();
      expect(find.text('Проект сохранён'), findsOneWidget);
      expect(find.text('Куратор'), findsNothing);

      final placedV2 = registry.register(
        _curatorContribution(
          generation: 2,
          targetSlot: 'doc.unknown_order.header.right',
        ),
      );
      expect(placedV2.fallbackPath, kFallbackExtraAttributesPath);
      final resolvedV2 = registry
          .resolve(kFallbackExtraAttributesSlot)
          .firstWhere((e) => e.extensionSlug == 'pubhub.vendor.curator');

      // Close form, resize to compact mobile viewport, and reopen to re-read value.
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.binding.setSurfaceSize(const Size(390, 844));
      await tester.pumpWidget(
        AfFormRenderer(
          schema: projectSchema,
          slotRegistry: registry,
          fieldValues: fieldValues,
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.text(kFallbackExtraAttributesPath));
      await tester.pumpAndSettle();
      final reopenedEditable = tester.widget<EditableText>(
        find.descendant(
          of: find.byKey(const ValueKey('af_field_curator_field')),
          matching: find.byType(EditableText),
        ),
      );
      expect(reopenedEditable.controller.text, 'Иванов И.И.');

      // 4. Start an in-flight call, revoke module -> action closed synchronously (< 50ms),
      //    UI removes curator immediately, host project and draft are preserved.
      final gate = Completer<String>();
      late bool Function() checkRevoked;
      final pending = registry.invoke(resolvedV2, (isRevoked) {
        checkRevoked = isRevoked;
        return gate.future;
      });
      final sw = Stopwatch()..start();
      registry.applyModuleEpoch(
        'curator_mod',
        const ModuleEpoch(
          generation: 3,
          state: ModuleEpochState.securityRevoked,
        ),
      );
      sw.stop();
      expect(sw.elapsedMilliseconds, lessThan(50));
      expect(checkRevoked(), isTrue);
      gate.complete('late');
      await expectLater(pending, throwsA(isA<StateError>()));
      expect(registry.describePlacement(resolvedV2), isNull);

      // Stale registration against revoked module is blocked.
      expect(
        () => registry.register(
          _curatorContribution(
            generation: 2,
            targetSlot: 'doc.sales_invoice.tabs',
          ),
        ),
        throwsA(isA<StateError>()),
      );

      await tester.pumpAndSettle();
      expect(find.text('Куратор'), findsNothing);
      expect(find.text(kFallbackExtraAttributesPath), findsNothing);
      expect(find.text('Проект сохранён'), findsOneWidget);
      expect(fieldValues['curator_field'], 'Иванов И.И.');
      expect(find.text('Название проекта'), findsOneWidget);
    },
  );
}
