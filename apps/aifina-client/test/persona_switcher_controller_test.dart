import 'dart:async';

import 'package:aifina_client/aifina_client.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('only one activation reaches the server and late replies leave a disposed shell alone', () async {
    final initial = AfPersonaDescriptor.fromServerJson({'personaId': 'owner'});
    final controller = AfPersonaSwitcherController(initialDescriptor: initial);
    final pending = Completer<Map<String, Object?>>();
    final first = controller.switchPersona('accountant', (_) => pending.future);
    await expectLater(
      controller.switchPersona('owner', (_) async => fail('duplicate activation')),
      throwsStateError,
    );
    controller.dispose();
    pending.complete({'personaId': 'accountant'});
    expect((await first).personaId, 'accountant');
    expect(controller.activeDescriptor, same(initial));
  });

  test('only the problem code reaches shell state', () async {
    final initial = AfPersonaDescriptor.fromServerJson({'personaId': 'owner'});
    final controller = AfPersonaSwitcherController(initialDescriptor: initial);
    addTearDown(controller.dispose);
    final problem = ProblemDetails.fromJson({'code': 'aifina.auth.denied', 'detail': 'private'});
    for (final (error, code) in <(Object, String)>[
      (problem, problem.code),
      (StateError('private'), 'aifina.client.activation_failed'),
    ]) {
      await expectLater(controller.switchPersona('accountant', (_) async => throw error), throwsA(same(error)));
      expect(controller.lastErrorCode, code);
      expect(controller.isSwitching, isFalse);
      expect(controller.activeDescriptor, same(initial));
    }
  });

  test('AfPersonaSwitcherController switches Owner (44px) -> Accountant (28px) in < 20 ms from server descriptor', () async {
    final ownerDesc = AfPersonaDescriptor.fromServerJson(<String, Object?>{
      'personaId': 'owner',
      'displayTitle': 'Owner / Executive',
      'density': 'comfortable',
      'rowHeightPx': 44,
      'navRailLimit': 5,
      'navSections': <Object?>['Overview', 'Cash', 'Profit', 'Counterparties', 'Approvals', 'HiddenExtra'],
      'keyboardFirst': false,
      'hideGlDebitCredit': true,
      'readSensitive': true,
      'catalogMerkleRoot': 'root_owner_1',
    });

    final controller = AfPersonaSwitcherController(
      initialDescriptor: ownerDesc,
      availablePersonas: <AfPersonaDescriptor>[ownerDesc],
    );

    expect(controller.rowHeightPx, 44);
    expect(controller.density, AfUiDensity.comfortable);
    expect(controller.activeDescriptor.hideGlDebitCredit, isTrue);
    expect(controller.activeDescriptor.readSensitive, isTrue);
    expect(controller.visibleNavSections.length, 5);

    var notifications = 0;
    controller.addListener(() {
      notifications += 1;
    });

    final sw = Stopwatch()..start();
    final updated = await controller.switchPersona('accountant', (String target) async {
      expect(target, 'accountant');
      return <String, Object?>{
        'activePersona': 'accountant',
        'readSensitive': false,
        'catalogMerkleRoot': 'root_acct_2',
        'descriptor': <String, Object?>{
          'personaId': 'accountant',
          'displayTitle': 'Chief / Staff Accountant',
          'density': 'compact',
          'rowHeightPx': 28,
          'navRailLimit': 9,
          'navSections': <Object?>['Journal', 'PrimaryDocs', 'FixedAssets', 'Inventory', 'VAT', 'Closing', 'Reports'],
          'keyboardFirst': true,
          'hideGlDebitCredit': false,
          'readSensitive': false,
        },
      };
    });
    sw.stop();

    expect(updated.personaId, 'accountant');
    expect(controller.rowHeightPx, 28);
    expect(controller.density, AfUiDensity.compact);
    expect(controller.activeDescriptor.keyboardFirst, isTrue);
    expect(controller.activeDescriptor.hideGlDebitCredit, isFalse);
    expect(controller.activeDescriptor.readSensitive, isFalse);
    expect(controller.activeDescriptor.catalogMerkleRoot, 'root_acct_2');
    expect(controller.visibleNavSections.length, 7);
    expect(notifications, greaterThanOrEqualTo(2));
    expect(sw.elapsedMicroseconds, lessThan(20000), reason: 'Descriptor switch took ${sw.elapsedMicroseconds} us');

    // Verify 100 rapid toggles p99 stays well under 20 ms.
    final latenciesUs = <int>[];
    for (var i = 0; i < 100; i += 1) {
      final t = i.isEven ? 'owner' : 'accountant';
      final px = i.isEven ? 44 : 28;
      final d = i.isEven ? 'comfortable' : 'compact';
      final s = Stopwatch()..start();
      await controller.switchPersona(t, (_) async => <String, Object?>{
        'catalogMerkleRoot': 'root_$i',
        'descriptor': <String, Object?>{
          'personaId': t,
          'displayTitle': t,
          'density': d,
          'rowHeightPx': px,
          'navRailLimit': 5,
          'navSections': <Object?>['A', 'B'],
          'keyboardFirst': i.isOdd,
          'hideGlDebitCredit': i.isEven,
          'readSensitive': i.isEven,
        },
      });
      s.stop();
      latenciesUs.add(s.elapsedMicroseconds);
    }
    latenciesUs.sort();
    final p99Us = latenciesUs[98];
    // ignore: avoid_print
    print('METRIC flutter_descriptor_p99_us=$p99Us');
    expect(p99Us, lessThan(20000), reason: 'Flutter descriptor switch p99=$p99Us us');
  });
}
