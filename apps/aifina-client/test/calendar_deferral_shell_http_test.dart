import 'dart:convert';
import 'dart:io';

import 'package:aifina_client/aifina_client.dart';
import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';

const _orgA = 'org_01J0000000000000000000000A';
const _rentId = 'pay_01J0000000000000000000RENT';
const _supplyId = 'pay_01J00000000000000000SUPPLY';
const _snapZ125 = 'snp_01J0000000000000000000Z125';
const _snapZ139 = 'snp_01J0000000000000000000Z139';
const _ownerSections = <String>['cockpit', 'cash', 'taxes', 'pnl', 'approvals'];

PersonaJson _money(String minor, [String currency = 'RUB']) => <String, Object?>{
  'minor': minor,
  'currency': currency,
};

PersonaJson _flow(String day, String reason, String minor, String sourceId) => <String, Object?>{
  'day': day,
  'reason': reason,
  'sourceId': sourceId,
  'contribution': <String, Object?>{
    'p10': _money(minor),
    'p50': _money(minor),
    'p90': _money(minor),
  },
};

PersonaJson _dayPoint(String day, String p50Minor) => <String, Object?>{
  'day': day,
  'p10': _money(p50Minor),
  'p50': _money(p50Minor),
  'p90': _money(p50Minor),
};

PersonaJson _z125Forecast({String orgId = _orgA, String id = _snapZ125}) => <String, Object?>{
  'orgId': orgId,
  'id': id,
  'asOfDay': '2026-12-21',
  'horizonDays': 30,
  'currency': 'RUB',
  'freeCashB0': _money('28000000'),
  'ensUpcomingReserve': _money('0'),
  'minBalance': <String, Object?>{
    'p10': _money('-19000000'),
    'p50': _money('-19000000'),
    'p90': _money('-19000000'),
  },
  'firstGapDays': <Object?>[null, '2026-12-28', null],
  'dailySeries': <PersonaJson>[
    _dayPoint('2026-12-21', '28000000'),
    _dayPoint('2026-12-28', '-19000000'),
  ],
  'drilldownTrace': <PersonaJson>[
    _flow('2026-12-28', 'rent', '-11000000', _rentId),
    _flow('2026-12-28', 'supplier_payment', '-36000000', _supplyId),
  ],
  'narrativeSummaryRu': 'Первый дефицит и минимум 28 декабря (−190 000 ₽).',
};

PersonaJson _makeShellPayload({required String orgId, required String role}) {
  final dest = <String, Object?>{
    'role': role,
    'title': role == 'owner' ? 'Владелец' : 'Казначей',
    'screenKey': 'studio.owner_cockpit',
    'navSections': _ownerSections,
  };
  return <String, Object?>{
    'orgId': orgId,
    'orgTitle': 'ООО Синтетика',
    'period': '2026-12',
    'freshness': 'as-of 2026-12-21',
    'selectedDay': '2026-12-28',
    'permissionsVersion': 'p7',
    'active': dest,
    'destinations': <PersonaJson>[dest],
  };
}

PersonaJson _makeCockpitScreen({String orgId = _orgA, String snapshotId = _snapZ125}) {
  final fixture = jsonDecode(
    File('../../crates/aifina-studio/tests/fixtures/dual_persona.json').readAsStringSync(),
  ) as PersonaJson;
  final screen = Map<String, Object?>.from(fixture['owner'] as PersonaJson);
  final bindings = Map<String, Object?>.from(screen['bindings'] as PersonaJson);
  bindings['forecast_minimum'] = <String, Object?>{
    'kind': 'AxfSignalData',
    'intent': 'danger',
    'value': _money('-19000000'),
    'comparison': _money('0'),
    'snapshotId': snapshotId,
    'asOfDay': '2026-12-21',
    'currency': 'RUB',
    'horizonDays': 30,
    'permissionsVersion': 'p7',
    'firstGap': <String, Object?>{
      'day': '2026-12-28',
      'balance': _money('-19000000'),
    },
    'minimum': <String, Object?>{
      'day': '2026-12-28',
      'balance': _money('-19000000'),
    },
  };
  screen['operationContext'] = <String, Object?>{
    'snapshotId': snapshotId,
    'asOfDay': '2026-12-21',
    'permissionsVersion': 'p7',
  };
  screen['bindings'] = bindings;
  screen['orgId'] = orgId;
  screen['permissionsVersion'] = 'p7';
  screen['navSections'] = _ownerSections;
  screen['snapshotId'] = snapshotId;
  screen['asOfDay'] = '2026-12-21';
  screen['currency'] = 'RUB';
  screen['horizonDays'] = 30;
  return screen;
}

Future<void> _waitFor(WidgetTester tester, Finder finder, {int maxTicks = 120}) async {
  for (var i = 0; i < maxTicks; i++) {
    await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 25)));
    await tester.pump();
    if (finder.evaluate().isNotEmpty) return;
  }
  expect(finder, findsWidgets);
}

Future<void> _tapVisible(WidgetTester tester, Finder finder) async {
  await _waitFor(tester, finder);
  await Scrollable.ensureVisible(tester.element(finder.first), alignment: 0.5);
  await tester.pump();
  await tester.tap(finder.first);
  await tester.pump();
  await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 40)));
  await tester.pump();
}

void main() {
  testWidgets(
    'B50a shell live HTTP contract: Z125/Z139/Z140 via AfDualPersonaShell + HttpPersonaTransport without fake transport',
    (tester) async {
      final prevOverrides = HttpOverrides.current;
      HttpOverrides.global = null;
      addTearDown(() => HttpOverrides.global = prevOverrides);

      // Strict wire-contract mirror of crates/aifina-api/src/routes/treasury.rs:
      // enforces deny_unknown_fields from deferral.rs and deferral_decision.rs.
      final allowedRequestKeys = <String>{
        'attemptKey',
        'obligationId',
        'sourceDay',
        'requestedDay',
        'reason',
        'snapshotId',
        'requestedRemainder',
      };
      final allowedDecideKeys = <String>{
        'attemptKey',
        'approve',
        'decisionReason',
        'targetLimitId',
      };

      final seenRequests = <({String method, String path, String? idem, PersonaJson? body})>[];
      final recordsByAttempt = <String, PersonaJson>{};
      int seq = 0;
      bool dropNextRegister = true;
      bool returnUnverifiedLink = false;
      int? forceNextRegisterStatus;
      String? forceNextRegisterCode;
      const activeOrg = _orgA;
      const activeRole = 'owner';

      final server = await HttpServer.bind(InternetAddress.loopbackIPv4, 0);
      addTearDown(() => server.close(force: true));

      server.listen((req) async {
        final rawBody = await utf8.decodeStream(req);
        final parsed = rawBody.isEmpty ? null : jsonDecode(rawBody) as PersonaJson;
        final path = req.uri.path;
        final idem = req.headers.value('Idempotency-Key');
        seenRequests.add((method: req.method, path: path, idem: idem, body: parsed));

        req.response.persistentConnection = false;
        req.response.headers.contentType = ContentType.json;

        void writeJson(int status, Object body) {
          req.response.statusCode = status;
          req.response.write(jsonEncode(body));
        }

        if (req.method == 'GET' && path == '/api/v1/ui/shell') {
          writeJson(200, _makeShellPayload(orgId: activeOrg, role: activeRole));
        } else if (req.method == 'GET' && path.startsWith('/api/v1/ui/screens/')) {
          writeJson(200, <String, Object?>{
            'orgId': activeOrg,
            'orgTitle': 'ООО Синтетика',
            'period': '2026-12',
            'freshness': 'as-of 2026-12-21',
            'selectedDay': '2026-12-28',
            'permissionsVersion': 'p7',
            'snapshotId': _snapZ125,
            'asOfDay': '2026-12-21',
            'currency': 'RUB',
            'screen': _makeCockpitScreen(orgId: activeOrg),
          });
        } else if (req.method == 'GET' && path == '/api/v1/treasury/forecast') {
          writeJson(200, <String, Object?>{'data': _z125Forecast(orgId: activeOrg)});
        } else if (req.method == 'GET' && path == '/api/v1/personas/approvals') {
          writeJson(200, <String, Object?>{'data': <Object?>[]});
        } else if (req.method == 'POST' && path == '/api/v1/treasury/deferrals') {
          expect(parsed, isNotNull);
          expect(idem, isNotNull);
          expect(parsed!.keys.toSet().difference(allowedRequestKeys), isEmpty);
          expect(
            parsed['requestedRemainder'],
            parsed['obligationId'] == _rentId ? _money('11000000') : _money('36000000'),
          );

          if (forceNextRegisterStatus != null) {
            final st = forceNextRegisterStatus!;
            final code = forceNextRegisterCode ?? 'aifina.treasury.conflict';
            forceNextRegisterStatus = null;
            forceNextRegisterCode = null;
            writeJson(st, <String, Object?>{
              'type': 'urn:aifina:problem:$code',
              'code': code,
              'status': st,
              'title': code,
              'detail': 'Refused by authoritative guard ($code)',
              'traceId': 'trc_b50a_neg',
            });
            await req.response.close();
            return;
          }

          if (returnUnverifiedLink) {
            returnUnverifiedLink = false;
            writeJson(201, <String, Object?>{
              'data': <String, Object?>{
                'status': 'UNVERIFIED_LINK_DATED_CALC',
                'isPromise': false,
                'linkConfirmed': false,
                'deferralRegistered': false,
                'asOfDay': '2026-12-28',
                'sourceDay': parsed['sourceDay'],
                'requestedDay': parsed['requestedDay'],
                'observedRemainder': parsed['requestedRemainder'],
                'calculatedAtMs': 1800000000000,
                'reason': 'forecast_snapshot_unconfirmed',
              },
            });
            await req.response.close();
            return;
          }

          final key = parsed['attemptKey']! as String;
          final rec = recordsByAttempt.putIfAbsent(key, () {
            seq++;
            return <String, Object?>{
              'deferralId': 'dfr_01J0000000000000000000000$seq',
              'attemptKey': key,
              'intentDigest': 'sha256:synthetic$seq',
              'orgId': activeOrg,
              'obligationId': parsed['obligationId'],
              'originalDay': parsed['sourceDay'],
              'requestedDay': parsed['requestedDay'],
              'effectiveDay': parsed['sourceDay'],
              'revision': 1,
              'reason': parsed['reason'],
              'snapshotId': parsed['snapshotId'],
              'requestedRemainder': parsed['requestedRemainder'],
              'requestedBy': 'usr_owner',
              'decidedBy': null,
              'decisionReason': null,
              'status': 'PENDING_TREASURER',
              'policyEpoch': 7,
              'dateHistory': <Object?>[
                <String, Object?>{
                  'revision': 1,
                  'effectiveDay': parsed['sourceDay'],
                  'reason': 'original_schedule',
                  'actorId': 'usr_owner',
                },
              ],
            };
          });

          if (dropNextRegister) {
            dropNextRegister = false;
            writeJson(503, <String, Object?>{
              'type': 'urn:aifina:problem:upstream',
              'code': 'aifina.infra.upstream_unavailable',
              'status': 503,
              'title': 'Upstream dropped after commit',
              'detail': 'Connection interrupted after persistence',
              'retryable': true,
              'traceId': 'trc_b50a_503',
            });
          } else {
            writeJson(201, <String, Object?>{'data': rec});
          }
        } else if (req.method == 'GET' && path.startsWith('/api/v1/treasury/deferrals/')) {
          final key = Uri.decodeComponent(path.substring('/api/v1/treasury/deferrals/'.length));
          final rec = recordsByAttempt[key];
          writeJson(200, <String, Object?>{
            'data': rec == null
                ? null
                : <String, Object?>{
                    ...rec,
                    'latestSnapshotId': _snapZ125,
                    'asOfDay': '2026-12-28',
                    'currentRemainder': rec['requestedRemainder'],
                    'currentPlannedDay': rec['effectiveDay'],
                    'linkConfirmed': true,
                    'isPromise': false,
                  },
          });
        } else if (req.method == 'POST' && path == '/api/v1/treasury/deferrals/decide') {
          expect(parsed, isNotNull);
          expect(idem, isNotNull);
          expect(parsed!.keys.toSet().difference(allowedDecideKeys), isEmpty);
          final key = parsed['attemptKey']! as String;
          final approve = parsed['approve']! as bool;
          final decisionReason = parsed['decisionReason']! as String;
          final rec = recordsByAttempt[key];
          if (rec == null) {
            writeJson(404, <String, Object?>{
              'code': 'aifina.treasury.deferral_not_found',
              'status': 404,
              'title': 'Not found',
              'detail': 'Deferral request not found',
            });
          } else if (!approve) {
            final updated = <String, Object?>{
              ...rec,
              'status': 'REJECTED',
              'decidedBy': 'usr_treasurer',
              'decisionReason': decisionReason,
            };
            recordsByAttempt[key] = updated;
            writeJson(200, <String, Object?>{
              'data': <String, Object?>{
                ...updated,
                'paidRPreserved': _money('7000000'),
                'calendar': <String, Object?>{
                  'closings': <String, Object?>{'2026-12-28': _money('-19000000')},
                  'firstNegativeDay': '2026-12-28',
                  'firstNegativeClosing': _money('-19000000'),
                  'minDay': '2026-12-28',
                  'minClosing': _money('-19000000'),
                  'paidRPreserved': _money('7000000'),
                },
              },
            });
          } else {
            final updated = <String, Object?>{
              ...rec,
              'status': 'APPROVED',
              'effectiveDay': rec['requestedDay'],
              'revision': 2,
              'snapshotId': _snapZ139,
              'decidedBy': 'usr_treasurer',
              'decisionReason': decisionReason,
              'dateHistory': <Object?>[
                ...(rec['dateHistory']! as List<Object?>),
                <String, Object?>{
                  'revision': 2,
                  'effectiveDay': rec['requestedDay'],
                  'reason': decisionReason,
                  'actorId': 'usr_treasurer',
                },
              ],
            };
            recordsByAttempt[key] = updated;
            writeJson(200, <String, Object?>{
              'data': <String, Object?>{
                ...updated,
                'paidRPreserved': _money('7000000'),
                'calendar': <String, Object?>{
                  'closings': <String, Object?>{
                    '2026-12-28': _money('-8000000'),
                    '2026-12-30': _money('-19000000'),
                  },
                  'firstNegativeDay': '2026-12-28',
                  'firstNegativeClosing': _money('-8000000'),
                  'minDay': '2026-12-30',
                  'minClosing': _money('-19000000'),
                  'paidRPreserved': _money('7000000'),
                },
              },
            });
          }
        } else {
          writeJson(404, <String, Object?>{'code': 'not_found', 'status': 404});
        }
        await req.response.close();
      });

      final wsTransport = HttpWsTransport(baseUri: Uri.parse('http://127.0.0.1:${server.port}'));
      final api = HttpPersonaTransport(wsTransport);

      tester.view.physicalSize = const Size(1366, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      // Mount REAL AfDualPersonaShell WITHOUT calendarDeferralTransport override —
      // it automatically derives HttpCalendarDeferralTransport from HttpPersonaTransport!
      await tester.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          allowDeferralRequest: true,
          canActAsTreasurer: true,
          account: const SizedBox.shrink(),
        ),
      );
      await tester.pumpAndSettle();

      // Open Z125 day drilldown from overview signal into real owner day view.
      await _tapVisible(tester, find.byKey(const ValueKey('owner_signal_open_first_gap_forecast_minimum')));
      await _waitFor(tester, find.byKey(const ValueKey('owner_day_payments_card')));
      await _waitFor(tester, find.byKey(const ValueKey('owner_day_request_deferral_0')));

      // Trigger rent deferral request (negative drilldown amount normalized to positive 11000000).
      await _tapVisible(tester, find.byKey(const ValueKey('owner_day_request_deferral_0')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_draft_form')));
      await tester.enterText(find.byKey(const ValueKey('deferral_target_day_input')), '2026-12-30');
      await tester.enterText(find.byKey(const ValueKey('deferral_reason_input')), 'Перенос аренды');
      await tester.pump();

      // Submit hits 503 after persistence -> pendingUnknown state.
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_submit_btn')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_pending_view')));
      expect(recordsByAttempt.length, 1);

      // Resize 1366 -> 390: draft, attemptKey, and pendingUnknown survive outside panel widget!
      tester.view.physicalSize = const Size(390, 844);
      await tester.pumpAndSettle();
      expect(find.byKey(const ValueKey('deferral_pending_view')), findsOneWidget);
      expect(find.byKey(const ValueKey('deferral_preserved_draft_day')), findsOneWidget);

      // Recover via GET /api/v1/treasury/deferrals/{attemptKey} -> exactly 1 record!
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_recover_btn')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_record_card')));
      expect(find.byKey(const ValueKey('deferral_recovery_time')), findsOneWidget);
      expect(recordsByAttempt.length, 1);

      // Back button returns focus cleanly on narrow screen.
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_back_btn')));
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();

      // Re-open pending request and approve as treasurer -> distinct gap (Dec 28 -8M) & min (Dec 30 -19M).
      tester.view.physicalSize = const Size(1366, 900);
      await tester.pumpAndSettle();
      await _tapVisible(tester, find.byKey(const ValueKey('owner_day_request_deferral_0')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_decision_reason_input')));
      await tester.enterText(find.byKey(const ValueKey('deferral_decision_reason_input')), 'Лимиты проверены');
      await tester.pump();
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_approve_btn')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_series_comparison')));
      expect(find.textContaining('2026-12-28'), findsWidgets);
      expect(find.textContaining('2026-12-30'), findsWidgets);
      expect(find.byKey(const ValueKey('deferral_preserved_r')), findsOneWidget);

      // Verify exact HTTP routes were called against live backend contract.
      expect(
        seenRequests.any((r) => r.method == 'POST' && r.path == '/api/v1/treasury/deferrals'),
        isTrue,
      );
      expect(
        seenRequests.any((r) => r.method == 'GET' && r.path.startsWith('/api/v1/treasury/deferrals/')),
        isTrue,
      );
      expect(
        seenRequests.any((r) => r.method == 'POST' && r.path == '/api/v1/treasury/deferrals/decide'),
        isTrue,
      );

      // Test unverified link (Z140) on second row (supply).
      returnUnverifiedLink = true;
      await _tapVisible(tester, find.byKey(const ValueKey('owner_day_request_deferral_1')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_target_day_input')));
      await tester.enterText(find.byKey(const ValueKey('deferral_target_day_input')), '2026-12-31');
      await tester.enterText(find.byKey(const ValueKey('deferral_reason_input')), 'Проверка ссылки');
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_submit_btn')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_unconfirmed_basis_note')));

      // Rollback toggle (while authorized) hides new-request buttons while keeping history & dated series visible.
      await tester.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          allowDeferralRequest: false,
          canActAsTreasurer: true,
          account: const SizedBox.shrink(),
        ),
      );
      await tester.pumpAndSettle();
      await _waitFor(tester, find.byKey(const ValueKey('owner_day_first_gap')));
      expect(find.byKey(const ValueKey('owner_day_request_deferral_0')), findsNothing);
      expect(find.byKey(const ValueKey('owner_day_first_gap')), findsOneWidget);
      expect(find.byKey(const ValueKey('deferral_rollback_banner')), findsOneWidget);
      expect(find.byKey(const ValueKey('deferral_history')), findsOneWidget);

      // Re-enable to verify 403 basis revocation fails closed (hides basis details AND history).
      await tester.pumpWidget(
        AfDualPersonaShell(
          api: api,
          orgId: _orgA,
          allowDeferralRequest: true,
          canActAsTreasurer: true,
          account: const SizedBox.shrink(),
        ),
      );
      await tester.pumpAndSettle();
      await _tapVisible(tester, find.byKey(const ValueKey('owner_day_request_deferral_1')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_target_day_input')));
      await tester.enterText(find.byKey(const ValueKey('deferral_target_day_input')), '2026-12-31');
      await tester.enterText(find.byKey(const ValueKey('deferral_reason_input')), 'Проверка отзыва');
      forceNextRegisterStatus = 403;
      forceNextRegisterCode = 'aifina.treasury.basis_access_denied';
      await _tapVisible(tester, find.byKey(const ValueKey('deferral_submit_btn')));
      await _waitFor(tester, find.byKey(const ValueKey('deferral_forbidden_view')));
      expect(find.byKey(const ValueKey('deferral_history')), findsNothing);
      expect(find.byKey(const ValueKey('deferral_request_access_btn')), findsOneWidget);

      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pump(const Duration(seconds: 16));
    },
  );
}
