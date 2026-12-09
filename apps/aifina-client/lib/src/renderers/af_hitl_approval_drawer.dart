import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import '../transport/aifina_transport.dart';
import '../grid/ax_windowed_grid_source.dart' show Json;

class AfHitlApprovalDrawer extends StatefulWidget {
  const AfHitlApprovalDrawer({super.key, required this.transport});
  final ConfirmationTransport transport;
  @override
  State<AfHitlApprovalDrawer> createState() => _ApprovalState();
}

class _ApprovalState extends State<AfHitlApprovalDrawer> {
  Json? handoff;
  String account = '', proof = '', challenge = '', review = '', message = '';
  bool busy = false;
  void open(String text) {
    setState(() {
      handoff = null;
      challenge = '';
      proof = '';
      review = '';
      try {
        final v = jsonDecode(text) as Json;
        final preview = (v['proposal'] as Json)['preview'] as Json;
        MoneyDto.fromJson(preview['before'] as Json);
        MoneyDto.fromJson(preview['after'] as Json);
        account = (v['arguments'] as Json)['cost_account'] as String;
        handoff = v;
        message = '';
      } catch (e) {
        message = e.toString();
      }
    });
  }

  Future<void> send(String action) async {
    final v = handoff;
    if (v == null || busy) return;
    setState(() => busy = true);
    try {
      final native = widget.transport is FrbNativeTransport;
      final submit = review == action && proof.isNotEmpty;
      final rpc = <String, Object?>{
        'jsonrpc': '2.0',
        'id': 'confirmation',
        'method': 'tools/call',
        'params': {
          'name': 'aifina_edo_post_primary_doc',
          'arguments': v['arguments'],
          '_meta': {
            'confirmation': {
              'requestState': v['requestState'],
              'action': action,
              if (action == 'edit_and_commit') 'costAccount': account,
              if (submit && !native) 'proofToken': proof,
            },
          },
        },
        if (submit && native) 'nativeApproval': jsonDecode(proof),
      };
      final reply = await widget.transport.confirmation(rpc);
      final result = reply['result'] as Json?;
      if (result == null)
        throw FormatException(
          (reply['hint'] ?? reply['detail'] ?? 'Confirmation failed')
              .toString(),
        );
      if (!mounted) return;
      setState(() {
        if (result['resultType'] == 'completed') {
          handoff = null;
          review = '';
          proof = '';
          message = action == 'reject' ? 'Rejected' : 'Committed';
        } else {
          challenge = result['challenge'] as String;
          review = action;
          handoff = {...v, 'journal': result['journal']};
        }
      });
    } catch (e) {
      if (mounted) setState(() => message = e.toString());
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final v = handoff;
    final p = v?['proposal'] as Json?;
    final preview = p?['preview'] as Json?;
    return ExpansionTile(
      title: const Text('Review proposal'),
      children: [
        TextField(
          decoration: const InputDecoration(labelText: 'Prepared result'),
          onChanged: open,
        ),
        if (v != null && preview != null) ...[
          Text(p!['targetId'].toString()),
          for (final k in ['before', 'after'])
            Text(
              '$k (minor units) ' +
                  MoneyDto.fromJson(preview[k] as Json).minorString +
                  ' ' +
                  (preview[k] as Json)['currency'].toString(),
            ),
          SelectableText(jsonEncode(v['journal'])),
          TextFormField(
            key: ValueKey(v['requestState']),
            initialValue: account,
            decoration: const InputDecoration(labelText: 'Expense account'),
            onChanged: (s) => setState(() {
              account = s;
              review = '';
              proof = '';
            }),
          ),
          if (review.isNotEmpty) ...[
            SelectableText(challenge),
            TextField(
              obscureText: true,
              decoration: InputDecoration(
                labelText: widget.transport is FrbNativeTransport
                    ? 'Signed native approval'
                    : 'Verified proof token',
              ),
              onChanged: (s) => proof = s,
            ),
          ],
          for (final action in ['approve', 'edit_and_commit', 'reject'])
            TextButton(
              onPressed: busy ? null : () => send(action),
              child: Text(action.replaceAll('_', ' ')),
            ),
        ],
        Text(message),
      ],
    );
  }
}
