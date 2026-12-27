import 'dart:convert';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/tax_return_export_controller.dart';
import 'package:aifina_client/src/shell/tax_return_export_http_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _returnR1 = 'tax_01J00000000000000000000R1';
const _returnR2 = 'tax_01J00000000000000000000R2';
const _shaR1 = '1111111111111111111111111111111111111111111111111111111111111111';
const _shaR2 = '2222222222222222222222222222222222222222222222222222222222222222';
const _archiveDocId = 'doc_01J00000000000000000000A1';

Map<String, Object?> _screenDocSchema(String schemaId, String title) => <String, Object?>{
  'schemaVersion': 'aifina.ui/v2',
  'schemaId': schemaId,
  'title': title,
  'root': <String, Object?>{
    'component': 'AfPage',
    'id': 'page_root',
    'children': <Object?>[],
  },
};

Map<String, Object?> _envelope(Object? data) => <String, Object?>{
  'data': data,
  'meta': const <String, Object?>{
    'requestId': 'req_01',
    'idempotencyReplayed': false,
    'policyEpoch': 7,
  },
};

Map<String, Object?> _problemJson(int status, String code, String detail, {String traceId = ''}) =>
    <String, Object?>{
      'type': 'urn:aifina:problem:$code',
      'code': code,
      'title': code,
      'detail': detail,
      'status': status,
      if (traceId.isNotEmpty) 'traceId': traceId,
    };

Map<String, Object?> _ownerShellJson(String orgId) {
  const owner = <String, Object?>{
    'role': 'owner',
    'screenKey': 'studio.owner_cockpit',
    'title': 'Руководитель',
    'navSections': <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'],
    'rowHeightPx': 36,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': owner,
    'destinations': <PersonaJson>[owner],
    'help': <String>['Помощь'],
  };
}

Map<String, Object?> _ownerPageJson(String orgId) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'ООО «Север»',
  'role': 'owner',
  'period': '2026-12',
  'permissionsVersion': 'p7',
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'studio.owner_cockpit',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': _screenDocSchema('studio.owner_cockpit', 'Руководитель'),
    },
  },
};

Map<String, Object?> _chiefShellJson(String orgId) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'reports'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': chief,
    'destinations': <PersonaJson>[chief],
    'help': <String>['Помощь'],
  };
}

Map<String, Object?> _chiefPageJson(String orgId) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'ООО «Север»',
  'role': 'chief_accountant',
  'period': '2026-12',
  'permissionsVersion': 'p7',
  'drafts': const <Object?>[],
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': 'studio.chief_workbench',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': _screenDocSchema('studio.chief_workbench', 'Главный бухгалтер'),
    },
  },
};

Map<String, Object?> _exportPayload({
  required String returnId,
  required String sha256,
  required bool historical,
}) => <String, Object?>{
  'aggregateId': returnId,
  'status': historical ? 'FILED_LOCKED' : 'READY_FOR_SIGN',
  'contentSha256': sha256,
  'formVersion': '5.12',
  'formKnd': '1151001',
  'xmlB64': 'PD94bWwvPg==',
  'pdfB64': 'JVBERi0xLjQ=',
  'historical': historical,
  'signingAllowed': false,
  'archiveAccess': false,
  if (!historical) 'digestToSign': 'aa' * 32,
};

typedef _StubReply = ({int statusCode, Map<String, Object?> body});

HttpPersonaTransport _makeHttpTransport(
  Future<_StubReply> Function(String method, Uri uri, Map<String, String> headers, String? body)
      handler,
) {
  final ws = HttpWsTransport(
    baseUri: Uri.parse('http://127.0.0.1:0'),
    httpExecutor: ({
      required String method,
      required Uri uri,
      required Map<String, String> headers,
      String? bodyJson,
    }) => handler(method, uri, headers, bodyJson),
  );
  return HttpPersonaTransport(ws);
}

void main() {
  test('HttpTaxReturnExportDataSource hits live backend routes and enforces strict contracts',
      () async {
    final seenRequests = <Uri>[];
    var exportMode = 'ok';
    var outboxOrg = '';
    var archiveMode = 'ok';

    final api = _makeHttpTransport((method, uri, headers, body) async {
      expect(method, 'GET');
      seenRequests.add(uri);
      if (uri.path == '/api/v1/metadata/views/ru.tks.outbox') {
        return (
          statusCode: 200,
          body: _envelope(<Object?>[
            <String, Object?>{
              if (outboxOrg.isNotEmpty) 'orgId': outboxOrg,
              'id': 'sub_01',
              'snapshot_id': _returnR1,
              'artifact_sha256': _shaR1,
              'state': 'FILED_LOCKED',
              'operator_name': 'ASTRAL_PLATFORM',
              'operator_docflow_id': 'S1',
            },
            <String, Object?>{
              'id': 'ev_signed_only',
              'snapshot_id': null,
              'artifact_sha256': null,
              'state': 'SENT',
              'operator_name': 'ASTRAL_PLATFORM',
              'operator_docflow_id': 'ev_signed_only',
            },
          ]),
        );
      }
      if (uri.path == '/api/v1/metadata/views/ru.tks.export') {
        final rawFilters = uri.queryParameters['filters'] ?? '{}';
        final filters = jsonDecode(rawFilters) as Map<String, Object?>;
        // Backend uses #[serde(rename_all = "camelCase", deny_unknown_fields)].
        expect(
          filters.keys.toSet().difference(const <String>{
            'returnId',
            'expectedContentSha256',
            'authorityCode',
          }),
          isEmpty,
        );
        if (exportMode == '503') {
          return (
            statusCode: 503,
            body: _problemJson(503, 'aifina.tax.export_unavailable', 'gateway down'),
          );
        }
        if (exportMode == 'mismatch') {
          return (
            statusCode: 200,
            body: _envelope(_exportPayload(returnId: _returnR1, sha256: _shaR2, historical: true)),
          );
        }
        return (
          statusCode: 200,
          body: _envelope(
            _exportPayload(
              returnId: '${filters['returnId']}',
              sha256: _shaR1,
              historical: true,
            ),
          ),
        );
      }
      if (uri.path == '/api/v1/docs/archive/$_archiveDocId/manifest') {
        if (archiveMode == '403') {
          return (
            statusCode: 403,
            body: _problemJson(403, 'aifina.authz.access_denied', 'missing doc.archive.export_93nk'),
          );
        }
        return (
          statusCode: 200,
          body: _envelope(<String, Object?>{
            'orgId': _orgA,
            'manifestId': 'arc_01',
            'originals': <Object?>[
              <String, Object?>{'id': 'o1'},
              <String, Object?>{'id': 'o2'},
              <String, Object?>{'id': 'o3'},
            ],
            'totalMinor': '67600',
            'currency': 'RUB',
          }),
        );
      }
      return (statusCode: 404, body: _problemJson(404, 'aifina.resource.not_found', 'not found'));
    });

    // 1. Archive path fails closed when document ID is missing.
    final sourceNoArchive = HttpTaxReturnExportDataSource(api);
    await expectLater(
      sourceNoArchive.inspectArchive(orgId: _orgA, permissionsVersion: 'p7'),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
    );

    // 2. Live listSnapshots skips rows without snapshot_id and never fabricates missing money.
    final source = HttpTaxReturnExportDataSource(api, archiveDocumentId: _archiveDocId);
    final rows = await source.listSnapshots(orgId: _orgA, permissionsVersion: 'p7');
    expect(rows, hasLength(1));
    expect(rows.single.returnId, _returnR1);
    expect(rows.single.contentSha256, _shaR1);
    expect(rows.single.status, TaxReturnStatus.filedLocked);
    expect(rows.single.receiptId, 'S1');
    expect(rows.single.taxAmount.display, '—');

    // 3. Cross-org outbox row is rejected with 403.
    outboxOrg = _orgB;
    await expectLater(
      source.listSnapshots(orgId: _orgA, permissionsVersion: 'p7'),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
    );
    outboxOrg = '';

    // 4. Export 503 preserves attempt for read-only reconcileExport; unknown key returns null.
    exportMode = '503';
    await expectLater(
      source.exportReturn(
        orgId: _orgA,
        returnId: _returnR1,
        expectedContentSha256: _shaR1,
        attemptKey: 'att-1',
        permissionsVersion: 'p7',
      ),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 503)),
    );
    expect(
      await source.reconcileExport(orgId: _orgA, attemptKey: 'unknown', permissionsVersion: 'p7'),
      isNull,
    );
    expect(
      await source.reconcileExport(orgId: _orgB, attemptKey: 'att-1', permissionsVersion: 'p7'),
      isNull,
    );
    exportMode = 'ok';
    final recovered = await source.reconcileExport(
      orgId: _orgA,
      attemptKey: 'att-1',
      permissionsVersion: 'p7',
    );
    expect(recovered?['aggregateId'], _returnR1);
    expect(recovered?['contentSha256'], _shaR1);

    // 5. Digest mismatch fails closed with 409.
    exportMode = 'mismatch';
    await expectLater(
      source.exportReturn(
        orgId: _orgA,
        returnId: _returnR1,
        expectedContentSha256: _shaR1,
        attemptKey: 'att-2',
        permissionsVersion: 'p7',
      ),
      throwsA(
        isA<ProblemDetails>()
            .having((e) => e.status, 'status', 409)
            .having((e) => e.code, 'code', 'aifina.tax.return_binding_mismatch'),
      ),
    );

    // 6. clearAttempts drops saved targets so old attemptKeys cannot be replayed after revocation.
    source.clearAttempts();
    expect(
      await source.reconcileExport(orgId: _orgA, attemptKey: 'att-1', permissionsVersion: 'p8'),
      isNull,
    );

    // 7. Archive manifest reads real endpoint and propagates 403.
    final arc = await source.inspectArchive(orgId: _orgA, permissionsVersion: 'p7');
    expect(arc.archiveId, 'arc_01');
    expect(arc.originalCount, 3);
    expect(arc.totalMinor, '67600');
    archiveMode = '403';
    await expectLater(
      source.inspectArchive(orgId: _orgA, permissionsVersion: 'p7'),
      throwsA(isA<ProblemDetails>().having((e) => e.status, 'status', 403)),
    );
  });

  testWidgets('AfDualPersonaShell owner taxes route uses live HttpPersonaTransport and revokes on 403',
      (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    var exportMode = 'ok';
    var outboxMode = 'ok';
    final requests = <String>[];

    final api = _makeHttpTransport((method, uri, headers, body) async {
      requests.add(uri.path);
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _ownerShellJson(_orgA));
      }
      if (uri.path == '/api/v1/ui/screens/studio.owner_cockpit') {
        return (statusCode: 200, body: _ownerPageJson(_orgA));
      }
      if (uri.path == '/api/v1/personas/approvals') {
        return (statusCode: 200, body: _envelope(const <Object?>[]));
      }
      if (uri.path == '/api/v1/metadata/views/ru.tks.outbox') {
        if (outboxMode == '403') {
          return (
            statusCode: 403,
            body: _problemJson(403, 'aifina.authz.access_denied', 'revoked p8', traceId: 'trc_99'),
          );
        }
        return (
          statusCode: 200,
          body: _envelope(<Object?>[
            <String, Object?>{
              'id': 'sub_01',
              'snapshot_id': _returnR1,
              'artifact_sha256': _shaR1,
              'state': 'FILED_LOCKED',
              'operator_name': 'ASTRAL_PLATFORM',
              'operator_docflow_id': 'S1',
            },
          ]),
        );
      }
      if (uri.path == '/api/v1/metadata/views/ru.tks.export') {
        if (exportMode == '503') {
          return (
            statusCode: 503,
            body: _problemJson(503, 'aifina.tax.export_unavailable', 'gateway down'),
          );
        }
        return (
          statusCode: 200,
          body: _envelope(_exportPayload(returnId: _returnR1, sha256: _shaR1, historical: true)),
        );
      }
      return (statusCode: 404, body: _problemJson(404, 'aifina.resource.not_found', 'not found'));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        initialOwnerRoute: 'taxes',
        account: const SizedBox.shrink(),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('tax_return_export_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_row_$_returnR1')), findsOneWidget);
    expect(requests, contains('/api/v1/metadata/views/ru.tks.outbox'));

    // Select R1, hit 503 on export, confirm pending banner, then reconcile via live HTTP view.
    await tester.tap(find.byKey(const ValueKey('tax_return_select_$_returnR1')));
    await tester.pump();
    exportMode = '503';
    await tester.tap(find.byKey(const ValueKey('tax_return_export_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_pending_banner')), findsOneWidget);

    exportMode = 'ok';
    await tester.tap(find.byKey(const ValueKey('tax_return_reconcile_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_export_banner')), findsOneWidget);
    expect(find.textContaining('Отпечаток файла: $_shaR1'), findsOneWidget);

    // Archive button fails closed with doc.archive.export_93nk denial message.
    await tester.tap(find.byKey(const ValueKey('tax_return_archive_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_archive_error')), findsOneWidget);

    // Escape closes detail panel back to list.
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pump();
    expect(find.byKey(const ValueKey('tax_return_archive_panel')), findsNothing);

    // 403 revocation wipes loaded snapshots and active export.
    outboxMode = '403';
    await tester.tap(find.byKey(const ValueKey('tax_return_refresh_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_row_$_returnR1')), findsNothing);
    expect(find.byKey(const ValueKey('tax_return_export_banner')), findsNothing);
    expect(find.textContaining('aifina.authz.access_denied'), findsWidgets);
  });

  testWidgets('AfDualPersonaShell chief_accountant reports section mounts TaxReturnExportView',
      (tester) async {
    tester.view.physicalSize = const Size(1100, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final api = _makeHttpTransport((method, uri, headers, body) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _chiefShellJson(_orgA));
      }
      if (uri.path == '/api/v1/ui/screens/studio.chief_workbench') {
        return (statusCode: 200, body: _chiefPageJson(_orgA));
      }
      if (uri.path == '/api/v1/metadata/views/ru.tks.outbox') {
        return (
          statusCode: 200,
          body: _envelope(<Object?>[
            <String, Object?>{
              'id': 'sub_02',
              'snapshot_id': _returnR2,
              'artifact_sha256': _shaR2,
              'state': 'READY_FOR_SIGN',
              'operator_name': 'ASTRAL_PLATFORM',
              'operator_docflow_id': 'doc_02',
            },
          ]),
        );
      }
      if (uri.path == '/api/v1/metadata/views/ru.tks.export') {
        return (
          statusCode: 200,
          body: _envelope(_exportPayload(returnId: _returnR2, sha256: _shaR2, historical: false)),
        );
      }
      return (statusCode: 404, body: _problemJson(404, 'aifina.resource.not_found', 'not found'));
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        initialSection: 'reports',
        account: const SizedBox.shrink(),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('tax_return_export_view')), findsOneWidget);
    expect(find.byKey(const ValueKey('tax_return_row_$_returnR2')), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('tax_return_select_$_returnR2')));
    await tester.pump();
    await tester.tap(find.byKey(const ValueKey('tax_return_export_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('tax_return_export_banner')), findsOneWidget);
    expect(find.textContaining('Отпечаток файла: $_shaR2'), findsOneWidget);
  });
}
