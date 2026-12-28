import 'dart:io';
import 'dart:convert';

import 'package:aifina_client/main.dart';
import 'package:aifina_client/src/grid/grid_edit_session.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('Four choices at launch without registration', (t) async {
    await t.pumpWidget(
      const AfAppRoot(
        home: AppLaunchGate(config: AifinaLaunchConfig(appDataDir: 'test/fixtures')),
      ),
    );
    for (final title in ['Начать с компанией', 'Перенести базу из 1С', 'Подключиться к команде', 'Демо-компания']) {
      expect(find.text(title), findsOneWidget);
    }
    await t.tap(find.text('Начать с компанией'));
    await t.pumpAndSettle();
    expect(find.text('Продолжить'), findsOneWidget);
  });
  testWidgets('Offline setup needs sign-off, supports skipping statements and opens workspace', (t) async {
    final root = Directory.systemTemp.createTempSync('offline_setup');
    addTearDown(() => root.deleteSync(recursive: true));
    final config = AifinaLaunchConfig(
      appDataDir: '${root.path}/db',
      authoritySealDir: '${root.path}/seal',
      nativeLibraryPath: Platform.environment['AIFINA_NATIVE_BRIDGE_LIB'],
      osVaultMode: 'in_memory_test',
    );
    await t.pumpWidget(AfAppRoot(home: AppLaunchGate(config: config)));
    final clock = Stopwatch()..start();
    Future<void> invoke(String label) async {
      final button = t.widget<AfButton>(find.widgetWithText(AfButton, label));
      await t.runAsync(button.onPressed! as Future<void> Function());
      await t.pumpAndSettle();
    }

    await invoke('Начать с компанией');
    await t.enterText(find.byType(EditableText), 'Local setup password');
    await invoke('Продолжить');
    await invoke('Слова сохранены');
    await t.enterText(find.byType(EditableText).first, '7707083893');
    await invoke('Найти компанию');
    expect(find.textContaining('Автозаполнение не подключено'), findsOneWidget);
    await t.enterText(find.byType(EditableText).last, 'Example');
    await t.tap(find.text('ОСНО'));
    await t.pump();
    expect(find.text('Создать компанию'), findsNothing);
    final sign = find.text('Подтверждаю налоговый режим');
    await t.ensureVisible(sign);
    await t.tap(sign);
    await t.pumpAndSettle();
    await invoke('Создать компанию');
    await invoke('Пропустить');
    expect(find.byType(AifinaApp), findsOneWidget);
    expect(clock.elapsedMilliseconds, lessThan(300000));
    final host = t.widget<AifinaApp>(find.byType(AifinaApp)).session.transport!;
    await t.pumpWidget(const SizedBox.shrink());
    await t.runAsync(() async {
      await host.shutdownGraceful();
      await host.dispose();
    });
  });
  test('Native offline tax confirmation and isolated demo invoice and reports', () async {
    await initAifinaRustLib(libraryPath: Platform.environment['AIFINA_NATIVE_BRIDGE_LIB']);
    for (final branch in ['company', 'demo']) {
      final watch = Stopwatch()..start();
      final root = await Directory.systemTemp.createTemp('desktop_flow');
      const org = 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0';
      final init = await FrbNativeRustBridgeInvoker.initializeLocalCore(
        appDataDir: '${root.path}/db',
        orgId: org,
        masterPassword: 'Local test password',
        authoritySealDir: '${root.path}/seal',
        osVaultMode: 'in_memory_test',
      );
      final host = FrbNativeTransport(init.invoker);
      final api = NativePersonaTransport(host);
      int seq = 0;
      Future<PersonaJson> call(String key, PersonaJson body, {bool write = true}) =>
          api.migrationOperation({'key': key, 'write': write}, body, org, 'cmd_${(++seq).toString().padLeft(26, "0")}');
      try {
        final setup = {'branch': branch, 'persona': 'owner', 'taxId': '7707083893', 'regime': 'ОСНО'};
        if (branch == 'company') {
          await expectLater(
            call('onboarding.start', setup),
            throwsA(
              isA<ProblemDetails>().having((e) => e.status, 'status', 422).having((e) => e.code, 'code', 'aifina.onboarding.invalid'),
            ),
          );
        }
        final receipt = await call('onboarding.start', {...setup, 'confirmed': true});
        expect(receipt['aggregateId'], startsWith('onb_'));
        expect(watch.elapsedMilliseconds, lessThan(branch == 'demo' ? 3000 : 300000));
        final state = await call('onboarding.state', {}, write: false);
        expect(state['branch'], branch);
        if (branch != 'demo') {
          expect(state['confirmedBy'], 'usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0');
          expect(state['confirmedAt'], isPositive);
          expect(state['pending'], true);
          continue;
        }
        for (final (command, code) in [
          ('bank.push_payment_order_draft', 'aifina.auth.ai_execution_forbidden'),
          ('ledger.post_manual_memo', 'aifina.onboarding.demo_restricted'),
        ]) {
          await expectLater(call(command, {}), throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403).having((e) => e.code, 'code', code)));
        }
        await call('onboarding.demo_invoice', {});
        const filters = {
          'bookCode': 'MGMT',
          'currency': 'RUB',
          'period': {'start': '2026-03-01', 'end': '2026-03-31'},
        };
        final report = await call('reports.osv', filters, write: false);
        final rows = (report['rows'] as List<Object?>).cast<PersonaJson>();
        for (final leg in ['turnoverDr', 'turnoverCr']) {
          expect(
            rows.map((r) => r[leg]),
            unorderedEquals([
              {'minor': '1250050', 'currency': 'RUB'},
              {'minor': '0', 'currency': 'RUB'},
            ]),
          );
        }
        for (final ext in ['pdf', 'xlsx']) {
          final data = await call('reports.osv.$ext', filters, write: false);
          final bytes = base64Decode(data['content'] as String);
          expect(bytes.take(ext == 'pdf' ? 5 : 4), ext == 'pdf' ? [37, 80, 68, 70, 45] : [80, 75, 3, 4]);
        }
        final edits = GridEditSession();
        await edits.paste((q) => host.formRequest(true, q), ['row_01J9Z8K4M2N6P8Q0R2S4T6V8W0'], ['price', 'tax'], 'RUB', '12 500,50\t3');
        expect(edits.values.values.map((v) => v['minor']), unorderedEquals(['1250050', '300']));
      } finally {
        await host.shutdownGraceful();
        await host.dispose();
        await root.delete(recursive: true);
      }
    }
  });
}
