/// Live HTTP contract parsing, local-mode refusal, and in-shell journey tests (`J27a`: Z169, Z170).
library;

import 'dart:convert';

import 'package:aifina_client/src/shell/af_dual_persona_shell.dart';
import 'package:aifina_client/src/shell/rule_update_impact_controller.dart';
import 'package:aifina_client/src/shell/rule_update_impact_http_source.dart';
import 'package:aifina_client/src/transport/aifina_transport.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J00000000000000000000001';
const _orgB = 'org_01J00000000000000000000002';
const _shaA = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const _shaB = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';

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

Map<String, Object?> _envelope(Object? data, {Map<String, Object?>? meta}) => <String, Object?>{
  'data': data,
  'meta': meta ??
      const <String, Object?>{
        'requestId': 'req_01',
        'idempotencyReplayed': false,
        'policyEpoch': 7,
      },
};

Map<String, Object?> _problemJson(int status, String code, String detail) => <String, Object?>{
  'type': 'urn:aifina:problem:$code',
  'code': code,
  'title': code,
  'detail': detail,
  'status': status,
};

/// Mirrors the exact JSON emitted by Rust `PackImpactPreview` (`pack_impact.rs`).
Map<String, Object?> _rustPackImpactJson({
  required String orgId,
  Map<String, Object?>? applicability,
  Map<String, Object?>? updateEntitlement,
  bool canInstallNew = true,
}) => <String, Object?>{
  'orgId': orgId,
  'mutatesData': false,
  'extendsLicense': false,
  'confirmsFiling': false,
  'packCode': 'base-xx',
  'incomingSemver': '1.1.0',
  'incomingSha256': _shaB,
  'jurisdiction': 'XX',
  'channel': 'stable',
  'parent': const <String, Object?>{
    'installId': 'tax_01JPARENT0000000000000001',
    'packCode': 'base-xx',
    'packKind': 'federal_base',
    'semver': '1.0.0',
    'contentSha256': _shaA,
    'jurisdiction': 'XX',
    'extensionSlots': <String>['slot_a'],
  },
  'parentChangedSinceExpected': false,
  'applicability': applicability ?? const <String, Object?>{'status': 'APPLICABLE'},
  'updateEntitlement': updateEntitlement ??
      const <String, Object?>{
        'status': 'ENTITLED',
        'updates_until_ms': 1830297600000,
      },
  'canInstallNew': canInstallNew,
  'ruleImpacts': const <Object?>[
    <String, Object?>{
      'existingRuleId': 'tax_rule_r1',
      'ruleKey': 'base-xx/sales',
      'existingInterval': <String, Object?>{
        'validFrom': '2026-12-01',
        'validTo': '2027-01-01',
      },
      'incomingInterval': <String, Object?>{
        'validFrom': '2026-12-29',
        'validTo': '2026-12-31',
      },
      'split': <String, Object?>{
        'retainedBefore': <String, Object?>{
          'validFrom': '2026-12-01',
          'validTo': '2026-12-29',
        },
        'replaced': <String, Object?>{
          'validFrom': '2026-12-29',
          'validTo': '2026-12-31',
        },
        'retainedAfter': <String, Object?>{
          'validFrom': '2026-12-31',
          'validTo': '2027-01-01',
        },
      },
    },
  ],
  'affectedDocuments': const <Object?>[
    <String, Object?>{
      'snapshotId': 'tax_R2',
      'filingUnitId': 'tax_fu_01',
      'reportingPeriod': '2026-12',
      'formCode': 'general',
      'status': 'FILED_LOCKED',
      'packSha256': _shaA,
      'ruleSnapshotHash': _shaA,
      // 2027-01-05T00:00:00Z
      'knowledgeCutoffAtMs': 1799107200000,
      'filedLocked': true,
    },
  ],
  'reconciliationKey': 'recon-j27a-key',
};

Map<String, Object?> _shellJson(String orgId, String role) {
  const chief = <String, Object?>{
    'role': 'chief_accountant',
    'screenKey': 'studio.chief_workbench',
    'title': 'Главный бухгалтер',
    'navSections': <String>['primary_docs', 'ledger', 'reports'],
    'rowHeightPx': 28,
  };
  const admin = <String, Object?>{
    'role': 'org_admin',
    'screenKey': 'studio.org_admin',
    'title': 'Администратор',
    'navSections': <String>['roles', 'plugins'],
    'rowHeightPx': 28,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО «Север»',
    'period': '2026-12',
    'freshness': 'Снимок p7',
    'permissionsVersion': 'p7',
    'active': role == 'org_admin' ? admin : chief,
    'destinations': const <PersonaJson>[chief, admin],
    'help': const <String>['Помощь'],
  };
}

Map<String, Object?> _pageJson(String orgId, String role) => <String, Object?>{
  'orgId': orgId,
  'orgTitle': 'ООО «Север»',
  'role': role,
  'period': '2026-12',
  'permissionsVersion': 'p7',
  if (role == 'chief_accountant') 'drafts': const <Object?>[],
  'screen': <String, Object?>{
    'document': <String, Object?>{
      'formKey': role == 'org_admin' ? 'studio.org_admin' : 'studio.chief_workbench',
      'version': 1,
      'schemaSha256': '0' * 64,
      'schemaJson': _screenDocSchema(
        role == 'org_admin' ? 'studio.org_admin' : 'studio.chief_workbench',
        role == 'org_admin' ? 'Администратор' : 'Главный бухгалтер',
      ),
    },
  },
};

typedef _StubReply = ({int statusCode, Map<String, Object?> body});

HttpPersonaTransport _makeHttpTransport(
  Future<_StubReply> Function(
    String method,
    Uri uri,
    Map<String, String> headers,
    String? body,
  ) handler,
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
  test('PackImpactPreviewDto.fromJson parses live Rust PackImpactPreview contract and rejects malformed JSON', () {
    final dto = PackImpactPreviewDto.fromJson(_rustPackImpactJson(orgId: _orgA));
    expect(dto.orgId, _orgA);
    expect(dto.mutatesData, isFalse);
    expect(dto.extendsLicense, isFalse);
    expect(dto.confirmsFiling, isFalse);
    expect(dto.parent?.packCode, 'base-xx');
    expect(dto.isApplicable, isTrue);
    expect(dto.isEntitled, isTrue);
    expect(dto.canInstallNew, isTrue);
    expect(dto.reconciliationKey, 'recon-j27a-key');
    expect(dto.ruleImpacts.single.existingSource, 'tax_rule_r1');
    expect(dto.ruleImpacts.single.incomingSource, 'base-xx 1.1.0');
    expect(dto.ruleImpacts.single.recordedAtDate, '2027-01-05');
    expect(dto.ruleImpacts.single.retainedBefore?.display, '[2026-12-01, 2026-12-29)');
    expect(dto.ruleImpacts.single.replaced.display, '[2026-12-29, 2026-12-31)');
    expect(dto.ruleImpacts.single.retainedAfter?.display, '[2026-12-31, 2027-01-01)');
    expect(dto.affectedDocuments.single.isLocked, isTrue);

    // Tagged Rust enum snake_case detail fields surface in human-readable reasons.
    final scopeMismatch = PackImpactPreviewDto.fromJson(
      _rustPackImpactJson(
        orgId: _orgA,
        applicability: const <String, Object?>{
          'status': 'SCOPE_MISMATCH',
          'expected_jurisdiction': 'XX',
          'actual_jurisdiction': 'YY',
        },
        canInstallNew: false,
      ),
    );
    expect(scopeMismatch.applicabilityReason, contains('XX ≠ YY'));

    final expired = PackImpactPreviewDto.fromJson(
      _rustPackImpactJson(
        orgId: _orgA,
        updateEntitlement: const <String, Object?>{
          'status': 'EXPIRED',
          'updates_until_ms': 1798761600000, // 2027-01-01
        },
        canInstallNew: false,
      ),
    );
    expect(expired.entitlementReason, contains('2027-01-01'));

    // Malformed payload throws 502 instead of silently substituting defaults.
    expect(
      () => PackImpactPreviewDto.fromJson(const <String, Object?>{'orgId': _orgA}),
      throwsA(
        isA<RuleUpdateApiException>()
            .having((e) => e.status, 'status', 502)
            .having((e) => e.code, 'code', 'aifina.client.invalid_response'),
      ),
    );
  });

  test('HttpRuleUpdateImpactDataSource calls live routes, blocks org mismatch, and reconciles 503', () async {
    var previewOrg = _orgA;
    var applyStatus = 503;
    var actionStatus = 404;
    var applyCalls = 0;
    String? lastIdempotencyKey;

    final api = _makeHttpTransport((method, uri, headers, body) async {
      if (uri.path == '/api/v1/metadata/views/tax.preview_pack_impact') {
        expect(method, 'GET');
        final filters = jsonDecode(uri.queryParameters['filters'] ?? '{}') as Map<String, Object?>;
        expect(filters['packCode'], 'base-xx');
        return (statusCode: 200, body: _envelope(_rustPackImpactJson(orgId: previewOrg)));
      }
      if (uri.path == '/api/v1/tax/regcontent/apply-bundle') {
        expect(method, 'POST');
        applyCalls += 1;
        lastIdempotencyKey = headers['Idempotency-Key'];
        if (applyStatus == 503) {
          return (
            statusCode: 503,
            body: _problemJson(503, 'aifina.tax.regcontent_apply_disabled', 'route closed'),
          );
        }
        return (
          statusCode: 201,
          body: _envelope(
            const <String, Object?>{'aggregateId': 'tpi_01', 'outcome': 'Installed'},
            meta: const <String, Object?>{
              'requestId': 'req_apply',
              'cmdReceiptId': 'rcp_01',
              'idempotencyReplayed': false,
              'policyEpoch': 7,
            },
          ),
        );
      }
      if (uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
        expect(method, 'GET');
        if (actionStatus == 404) {
          return (statusCode: 404, body: _problemJson(404, 'aifina.action.not_found', 'missing'));
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'receiptId': 'rcp_01',
            'effects': 1,
            'idempotencyReplayed': true,
          },
        );
      }
      return (statusCode: 404, body: _problemJson(404, 'aifina.not_found', uri.path));
    });

    final source = HttpRuleUpdateImpactDataSource(
      api,
      signedBundlePayload: const <String, Object?>{'target': 'base-xx/1.1.0', 'archive': 'AA=='},
    );

    final preview = await source.previewImpact(orgId: _orgA, packCode: 'base-xx');
    expect(preview.packCode, 'base-xx');

    // Cross-org response is rejected with 403.
    previewOrg = _orgB;
    await expectLater(
      () => source.previewImpact(orgId: _orgA, packCode: 'base-xx'),
      throwsA(
        isA<RuleUpdateApiException>()
            .having((e) => e.status, 'status', 403)
            .having((e) => e.code, 'code', 'aifina.authz.access_denied'),
      ),
    );
    previewOrg = _orgA;

    // 503 during apply keeps unknownOutcome=true and tracks the attempt key.
    await expectLater(
      () => source.applyBundle(
        orgId: _orgA,
        attemptKey: 'att-http-1',
        packCode: 'base-xx',
        semver: '1.1.0',
        contentSha256: _shaB,
      ),
      throwsA(
        isA<RuleUpdateApiException>()
            .having((e) => e.status, 'status', 503)
            .having((e) => e.unknownOutcome, 'unknownOutcome', isTrue),
      ),
    );
    expect(lastIdempotencyKey, 'att-http-1');
    expect(applyCalls, 1);

    // 404 from /actions/{key}/result does NOT fabricate confirmation.
    expect(await source.loadApplyJournal(orgId: _orgA), isEmpty);

    // 200 receipt from /actions/{key}/result confirms the attempt with 0 extra POST calls.
    actionStatus = 200;
    final rows = await source.loadApplyJournal(orgId: _orgA);
    expect(rows, hasLength(1));
    expect(rows.single.attemptKey, 'att-http-1');
    expect(rows.single.entryId, 'rcp_01');
    expect(rows.single.goldenPassed, isTrue);
    expect(applyCalls, 1);

    // Missing signed bundle fails explicitly with 422 instead of fabricating payload.
    final unsignedSource = HttpRuleUpdateImpactDataSource(api);
    await expectLater(
      () => unsignedSource.applyBundle(
        orgId: _orgA,
        attemptKey: 'att-unsigned',
        packCode: 'base-xx',
        semver: '1.1.0',
        contentSha256: _shaB,
      ),
      throwsA(
        isA<RuleUpdateApiException>()
            .having((e) => e.status, 'status', 422)
            .having((e) => e.code, 'code', 'aifina.tax.signed_bundle_required'),
      ),
    );

    // Direct 201 apply parses InstallReceipt.
    applyStatus = 201;
    final ok = await source.applyBundle(
      orgId: _orgA,
      attemptKey: 'att-http-2',
      packCode: 'base-xx',
      semver: '1.1.0',
      contentSha256: _shaB,
    );
    expect(ok.installId, 'tpi_01');
    expect(ok.attemptKey, 'att-http-2');
  });

  test('LocalUnsupportedRuleUpdateImpactDataSource refuses explicitly and names supported entry', () async {
    const local = LocalUnsupportedRuleUpdateImpactDataSource();
    for (final fn in <Future<Object?> Function()>[
      () => local.previewImpact(orgId: _orgA, packCode: 'base-xx'),
      () => local.applyBundle(
        orgId: _orgA,
        attemptKey: 'att-local-1',
        packCode: 'base-xx',
        semver: '1.1.0',
        contentSha256: _shaB,
      ),
      () => local.loadApplyJournal(orgId: _orgA),
    ]) {
      await expectLater(
        fn,
        throwsA(
          isA<RuleUpdateApiException>()
              .having((e) => e.status, 'status', 503)
              .having((e) => e.code, 'code', kLocalRegcontentUnsupportedCode)
              .having((e) => e.message, 'message', contains('/api/v1/tax/regcontent/apply-bundle')),
        ),
      );
    }
  });

  testWidgets('AfDualPersonaShell journey: HTTP preview -> role switch -> 503 -> narrow journal Back -> chief return', (tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    var currentRole = 'chief_accountant';
    var applyCalls = 0;
    var actionResultReady = false;
    String? sentAttemptKey;

    final api = _makeHttpTransport((method, uri, headers, body) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellJson(_orgA, currentRole));
      }
      if (uri.path == '/api/v1/personas/activate') {
        final decoded = jsonDecode(body ?? '{}') as Map<String, Object?>;
        currentRole = (decoded['targetPersona'] as String?) ?? currentRole;
        return (statusCode: 200, body: const <String, Object?>{'ok': true});
      }
      if (uri.path.startsWith('/api/v1/ui/screens/')) {
        return (statusCode: 200, body: _pageJson(_orgA, currentRole));
      }
      if (uri.path == '/api/v1/metadata/views/tax.preview_pack_impact') {
        return (statusCode: 200, body: _envelope(_rustPackImpactJson(orgId: _orgA)));
      }
      if (uri.path == '/api/v1/tax/regcontent/apply-bundle') {
        applyCalls += 1;
        sentAttemptKey = headers['Idempotency-Key'];
        return (
          statusCode: 503,
          body: _problemJson(503, 'aifina.tax.unavailable', 'network dropped'),
        );
      }
      if (uri.path.startsWith('/api/v1/actions/') && uri.path.endsWith('/result')) {
        if (!actionResultReady) {
          return (statusCode: 404, body: _problemJson(404, 'aifina.action.not_found', 'pending'));
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'receiptId': 'rcp_shell_1',
            'effects': 1,
            'idempotencyReplayed': true,
          },
        );
      }
      return (statusCode: 200, body: const <String, Object?>{'items': <Object?>[]});
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        ruleUpdatePackCode: 'base-xx',
        ruleUpdateSignedBundle: const <String, Object?>{
          'target': 'base-xx/1.1.0',
          'archive': 'AA==',
        },
        account: const SizedBox.shrink(),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Open «Обновления правил → Влияние» directly inside AfDualPersonaShell as chief_accountant.
    expect(find.byKey(const ValueKey('shell_rule_updates_toggle')), findsOneWidget);
    await tester.tap(find.byKey(const ValueKey('shell_rule_updates_toggle')));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('rule_update_impact_view')), findsOneWidget);
    expect(find.textContaining('[2026-12-01, 2026-12-29)'), findsOneWidget);
    expect(find.textContaining('[2026-12-29, 2026-12-31)'), findsOneWidget);
    expect(find.textContaining('[2026-12-31, 2027-01-01)'), findsOneWidget);
    expect(find.textContaining('дата знания: 2027-01-05'), findsOneWidget);
    expect(find.textContaining('FILED_LOCKED (не изменяется)'), findsOneWidget);
    expect(find.textContaining('Нет права tax.regcontent.manage'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('rule_update_install_btn')));
    await tester.pumpAndSettle();
    expect(applyCalls, 0);

    // 2. Switch role inside same org to org_admin; apply hits 503 unknown outcome.
    await tester.tap(find.text('Администратор'));
    await tester.pumpAndSettle();

    expect(find.byKey(const ValueKey('rule_update_install_blocked_reason')), findsNothing);
    await tester.tap(find.byKey(const ValueKey('rule_update_install_btn')));
    await tester.pumpAndSettle();
    expect(applyCalls, 1);
    expect(sentAttemptKey, isNotNull);
    expect(find.byKey(const ValueKey('rule_update_pending_banner')), findsOneWidget);

    // 3. Resize to narrow viewport (< 1366): pending banner remains intact.
    tester.view.physicalSize = const Size(800, 900);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_pending_banner')), findsOneWidget);

    // 4. Open journal on narrow screen; explicit Back button is visible and Escape returns to preview.
    actionResultReady = true;
    await tester.tap(find.byKey(const ValueKey('rule_update_journal_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_journal_back_btn')), findsOneWidget);
    expect(find.byKey(const ValueKey('rule_update_receipt_banner')), findsOneWidget);
    expect(find.byKey(const ValueKey('rule_update_pending_banner')), findsNothing);
    expect(applyCalls, 1);

    await tester.tap(find.byKey(const ValueKey('rule_update_journal_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_preview_card')), findsOneWidget);

    // 5. Switch back to chief_accountant and return to calculation workspace via Back / Escape.
    await tester.tap(find.text('Главный бухгалтер'));
    await tester.pumpAndSettle();
    expect(find.textContaining('Нет права tax.regcontent.manage'), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_impact_view')), findsNothing);
    expect(find.byKey(const ValueKey('shell_rule_updates_toggle')), findsOneWidget);

    // 6. Re-open, switch org -> rule updates view closes and clears previous org state.
    await tester.tap(find.byKey(const ValueKey('shell_rule_updates_toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_impact_view')), findsOneWidget);

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgB,
        ruleUpdatePackCode: 'base-xx',
        account: const SizedBox.shrink(),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_impact_view')), findsNothing);
  });

  testWidgets('AfDualPersonaShell surfaces explicit local-mode refusal with supported entry', (tester) async {
    final api = _makeHttpTransport((method, uri, headers, body) async {
      if (uri.path == '/api/v1/ui/shell') {
        return (statusCode: 200, body: _shellJson(_orgA, 'chief_accountant'));
      }
      if (uri.path.startsWith('/api/v1/ui/screens/')) {
        return (statusCode: 200, body: _pageJson(_orgA, 'chief_accountant'));
      }
      return (statusCode: 200, body: const <String, Object?>{'items': <Object?>[]});
    });

    await tester.pumpWidget(
      AfDualPersonaShell(
        api: api,
        orgId: _orgA,
        ruleUpdatePackCode: 'base-xx',
        ruleUpdateImpactSource: const LocalUnsupportedRuleUpdateImpactDataSource(),
        account: const SizedBox.shrink(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const ValueKey('shell_rule_updates_toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_error_banner')), findsOneWidget);
    expect(find.textContaining(kLocalRegcontentUnsupportedCode), findsOneWidget);
    expect(find.textContaining('/api/v1/tax/regcontent/apply-bundle'), findsOneWidget);

    await tester.tap(find.byKey(const ValueKey('rule_update_back_btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const ValueKey('rule_update_impact_view')), findsNothing);
  });
}
