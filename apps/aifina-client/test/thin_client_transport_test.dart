import 'dart:async';
import 'dart:typed_data';

import 'package:aifina_client/aifina_client.dart';
import 'package:flutter_test/flutter_test.dart';

final class _FakeNativeInvoker implements NativeRustBridgeInvoker {
  bool triggerPanic = false;
  ProblemDetails? forcedError;

  @override
  Future<Map<String, Object?>> dispatchCommand(
    Map<String, Object?> envelopeJson,
  ) async {
    if (triggerPanic) {
      throw const RustPanicContainedException('intentional_frb_panic: test');
    }
    if (forcedError != null) {
      throw forcedError!;
    }
    return <String, Object?>{
      'cmdReceiptId': envelopeJson['cmdId'] ?? 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'aggregateId': 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'newVersion': 1,
      'idempotencyReplayed': false,
      'committedAtUtcMs': 1796550000000,
    };
  }

  @override
  Future<Map<String, Object?>> fetchUiSchemaV2(String schemaId) async {
    return <String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'schemaId': schemaId,
      'revisionId': 'cst_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      'title': 'Ledger Memo',
      'entityRef': 'ledger.manual_memo',
      'root': <String, Object?>{
        'id': 'page_root',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{
            'id': 'main_form',
            'component': 'AfForm',
            'children': <Object?>[
              <String, Object?>{
                'id': 'amount_field',
                'component': 'AfField',
              },
            ],
          },
        ],
      },
    };
  }

  @override
  Future<Uint8List> loadAttachmentBytes(String attachmentId, {int? maxWidthPx}) async =>
      Uint8List.fromList(<int>[0x25, 0x50, 0x44, 0x46]);

  @override
  Future<({BinaryDocumentMeta meta, Uint8List bytes})> renderDocumentPdfA({
    required String templateId,
    required String documentId,
    required String standard,
  }) async =>
      (
        meta: const BinaryDocumentMeta(
          mimeType: 'application/pdf',
          pdfStandard: 'PDF/A-2u+UA-1',
          sha256Hex: '00',
          pageCount: 1,
        ),
        bytes: Uint8List.fromList(<int>[0x25, 0x50, 0x44, 0x46]),
      );

  @override
  Future<void> resumeStorage() async {}

  @override
  Future<Map<String, Object?>> shutdownGraceful(int timeoutMs) async =>
      <String, Object?>{
        'walBusy': 0,
        'walLogFrames': 4,
        'walCheckpointedFrames': 4,
        'openSqliteConnections': 0,
        'drainedCleanly': true,
      };

  @override
  Stream<IntentEvent> subscribeIntents() => const Stream<IntentEvent>.empty();

  @override
  Future<Map<String, Object?>> suspendStorage() async => <String, Object?>{
        'walBusy': 0,
        'walLogFrames': 2,
        'walCheckpointedFrames': 2,
        'openSqliteConnections': 0,
        'drainedCleanly': true,
      };
}

void main() {
  test('money_dto_rejects_numbers_and_formats_int64', () {
    // Reject JSON numbers, floats, and non-canonical leading zeros.
    expect(
      () => MoneyDto.fromJson(<String, Object?>{'minor': 1250050, 'currency': 'RUB'}),
      throwsFormatException,
    );
    expect(
      () => MoneyDto.fromJson(<String, Object?>{'minor': '12500.50', 'currency': 'RUB'}),
      throwsFormatException,
    );
    expect(
      () => MoneyDto.fromJson(<String, Object?>{'minor': '0125', 'currency': 'RUB'}),
      throwsFormatException,
    );
    expect(
      () => MoneyDto.fromJson(<String, Object?>{'minor': '-0', 'currency': 'RUB'}),
      throwsFormatException,
    );

    // Exact > 2^53 int64 round-trip and formatting without any `double`.
    final MoneyDto big = MoneyDto.fromJson(
      <String, Object?>{'minor': '9007199254740993', 'currency': 'RUB'},
    );
    expect(big.toJson(), <String, String>{
      'minor': '9007199254740993',
      'currency': 'RUB',
    });
    expect(big.minorInt64, 9007199254740993);
    expect(big.formatDisplay(), '90\u00A0071\u00A0992\u00A0547\u00A0409,93 RUB');

    final MoneyDto neg = MoneyDto.fromJson(
      <String, Object?>{'minor': '-999999999999999', 'currency': 'RUB'},
    );
    expect(neg.toJson()['minor'], '-999999999999999');
    expect(neg.formatDisplay(), '−9\u00A0999\u00A0999\u00A0999\u00A0999,99 RUB');
  });

  test('client_catalog_guard_enforces_31_edges', () {
    int allowedCount = 0;
    int rejectedCount = 0;

    for (final AfComponentKind parent in AfComponentKind.values) {
      for (final AfComponentKind child in AfComponentKind.values) {
        final Map<String, Object?> schema;
        if (parent == AfComponentKind.afPage) {
          schema = <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'root': <String, Object?>{
              'id': 'root_page',
              'component': 'AfPage',
              'children': <Object?>[
                <String, Object?>{
                  'id': 'child_node',
                  'component': child.wireName,
                },
              ],
            },
          };
        } else {
          // Wrap non-AfPage parent directly under AfPage (except AfField which lives under AfSection).
          final Map<String, Object?> parentNode = <String, Object?>{
            'id': 'parent_node',
            'component': parent.wireName,
            'children': <Object?>[
              <String, Object?>{
                'id': 'child_node',
                'component': child.wireName,
              },
            ],
          };
          final List<Object?> rootChildren = parent == AfComponentKind.afField
              ? <Object?>[
                  <String, Object?>{
                    'id': 'sec_wrap',
                    'component': 'AfSection',
                    'children': <Object?>[parentNode],
                  },
                ]
              : <Object?>[parentNode];
          schema = <String, Object?>{
            'schemaVersion': 'aifina.ui/v2',
            'root': <String, Object?>{
              'id': 'root_page',
              'component': 'AfPage',
              'children': rootChildren,
            },
          };
        }

        final bool expectedAllowed =
            ClientCatalogGuard.allowedChildren[parent]!.contains(child);
        if (expectedAllowed) {
          ClientCatalogGuard.assertValidTree(schema);
          allowedCount++;
        } else {
          expect(
            () => ClientCatalogGuard.assertValidTree(schema),
            throwsFormatException,
            reason: 'Expected ${parent.wireName} -> ${child.wireName} to be rejected',
          );
          rejectedCount++;
        }
      }
    }

    expect(allowedCount, 31);
    expect(rejectedCount, 113);

    // Container depth 3 (AfTabs -> AfSection -> AfCard) MUST fail AXF_MAX_CONTAINER_DEPTH_EXCEEDED.
    final Map<String, Object?> depth3 = <String, Object?>{
      'schemaVersion': 'aifina.ui/v2',
      'root': <String, Object?>{
        'id': 'page_1',
        'component': 'AfPage',
        'children': <Object?>[
          <String, Object?>{
            'id': 'tabs_1',
            'component': 'AfTabs',
            'children': <Object?>[
              <String, Object?>{
                'id': 'sec_2',
                'component': 'AfSection',
                'children': <Object?>[
                  <String, Object?>{
                    'id': 'card_3',
                    'component': 'AfCard',
                  },
                ],
              },
            ],
          },
        ],
      },
    };
    expect(
      () => ClientCatalogGuard.assertValidTree(depth3),
      throwsA(
        isA<FormatException>().having(
          (FormatException e) => e.message,
          'message',
          contains('AXF_MAX_CONTAINER_DEPTH_EXCEEDED'),
        ),
      ),
    );
  });

  test('transport_parity_money_dto_rfc9457_and_panic_containment', () async {
    final _FakeNativeInvoker invoker = _FakeNativeInvoker();
    final FrbNativeTransport offline = FrbNativeTransport(invoker);

    String? capturedIdemKey;
    final HttpWsTransport cloud = HttpWsTransport(
      baseUri: Uri.parse('https://cloud.aifina.local'),
      httpExecutor: ({
        required String method,
        required Uri uri,
        required Map<String, String> headers,
        String? bodyJson,
      }) async {
        capturedIdemKey = headers['Idempotency-Key'];
        if (uri.path.contains('/ui/screens/')) {
          return (
            statusCode: 200,
            body: await invoker.fetchUiSchemaV2('ledger.manual_memo'),
          );
        }
        if (uri.path.contains('fail_problem')) {
          return (
            statusCode: 422,
            body: <String, Object?>{
              'type': 'urn:aifina:problem:core:invalid_money_minor',
              'code': 'aifina.core.invalid_money_minor',
              'status': 422,
              'title': 'Invalid Money',
              'detail': 'minor must be string',
              'hint': 'Pass minor as canonical i64 string.',
            },
          );
        }
        return (
          statusCode: 200,
          body: <String, Object?>{
            'cmdReceiptId': 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
            'aggregateId': 'doc_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
            'newVersion': 1,
            'idempotencyReplayed': false,
            'committedAtUtcMs': 1796550000000,
          },
        );
      },
    );

    const CommandEnvelope env = CommandEnvelope(
      cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      idempotencyKey: 'idem_0000000000000001',
      orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      commandType: 'ledger.post_manual_memo',
      payloadJcs: '{"amount":{"currency":"RUB","minor":"-999999999999999"}}',
    );

    final UiSchemaV2 offlineSchema = await offline.fetchUiSchemaV2('ledger.manual_memo');
    final UiSchemaV2 cloudSchema = await cloud.fetchUiSchemaV2('ledger.manual_memo');
    expect(offlineSchema.schemaId, cloudSchema.schemaId);

    final CommandReceipt offlineReceipt = await offline.dispatchCommand(env);
    final CommandReceipt cloudReceipt = await cloud.dispatchCommand(env);
    expect(offlineReceipt.cmdReceiptId, cloudReceipt.cmdReceiptId);
    expect(capturedIdemKey, 'idem_0000000000000001');

    // RFC 9457 ProblemDetails parity across FrbNativeTransport and HttpWsTransport.
    const ProblemDetails expectedProblem = ProblemDetails(
      type: 'urn:aifina:problem:core:invalid_money_minor',
      code: 'aifina.core.invalid_money_minor',
      status: 422,
      title: 'Invalid Money',
      detail: 'minor must be string',
      hint: 'Pass minor as canonical i64 string.',
    );
    invoker.forcedError = expectedProblem;

    const CommandEnvelope failingEnv = CommandEnvelope(
      cmdId: 'cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W1',
      idempotencyKey: 'idem_0000000000000002',
      orgId: 'org_01J9Z8K4M2N6P8Q0R2S4T6V8W0',
      commandType: 'fail_problem',
      payloadJcs: '{}',
    );

    ProblemDetails? offlineErr;
    ProblemDetails? cloudErr;
    try {
      await offline.dispatchCommand(failingEnv);
    } on ProblemDetails catch (e) {
      offlineErr = e;
    }
    try {
      await cloud.dispatchCommand(failingEnv);
    } on ProblemDetails catch (e) {
      cloudErr = e;
    }
    expect(offlineErr, expectedProblem);
    expect(cloudErr, expectedProblem);

    // Rust panic containment maps cleanly to RFC 9457 `aifina.ffi.rust_panic_contained` without crashing.
    invoker.forcedError = null;
    invoker.triggerPanic = true;
    await expectLater(
      () => offline.dispatchCommand(env),
      throwsA(
        isA<ProblemDetails>().having(
          (ProblemDetails p) => p.code,
          'code',
          'aifina.ffi.rust_panic_contained',
        ),
      ),
    );

    final ShutdownReport? report = await offline.shutdownGraceful();
    expect(report?.drainedCleanly, isTrue);
    expect(report?.openSqliteConnections, 0);
    await cloud.dispose();
  });
}
