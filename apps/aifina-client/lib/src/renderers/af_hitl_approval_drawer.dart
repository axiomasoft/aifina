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
  final _prepared = TextEditingController();
  final _proof = TextEditingController();
  String account = '', challenge = '', review = '', message = '';
  bool busy = false;
  @override
  void dispose() {
    _prepared.dispose();
    _proof.dispose();
    super.dispose();
  }

  void open(String text) {
    if (busy) return;
    setState(() {
      handoff = null;
      challenge = '';
      _proof.clear();
      review = '';
      try {
        final v = jsonDecode(text) as Json;
        final preview = (v['proposal'] as Json)['preview'] as Json;
        MoneyDto.fromJson(preview['before'] as Json);
        MoneyDto.fromJson(preview['after'] as Json);
        account = (v['arguments'] as Json)['cost_account'] as String;
        if (v['requestState'] is! String ||
            (v['requestState'] as String).isEmpty ||
            (v['proposal'] as Json)['targetId'] is! String) {
          throw const FormatException();
        }
        handoff = v;
        message = '';
      } catch (_) {
        message = 'A prepared result is required.';
      }
    });
  }

  Future<void> send(String action) async {
    final v = handoff;
    if (v == null || busy) return;
    final proof = _proof.text;
    _proof.clear();
    setState(() {
      busy = true;
      message = '';
    });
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
      if (result == null) throw const FormatException();
      final completed = result['resultType'] == 'completed';
      final next = result['challenge'];
      if (!completed &&
          (result['resultType'] != 'input_required' ||
              next is! String ||
              next.isEmpty)) {
        throw const FormatException();
      }
      if (!mounted) return;
      setState(() {
        if (completed) {
          _prepared.clear();
          handoff = null;
          review = '';
          _proof.clear();
          message = action == 'reject' ? 'Rejected' : 'Committed';
        } else {
          challenge = next as String;
          review = action;
          handoff = {...v, 'journal': result['journal']};
        }
      });
    } catch (_) {
      if (mounted) setState(() => message = 'Confirmation failed.');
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
          enabled: !busy,
          controller: _prepared,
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
            enabled: !busy,
            initialValue: account,
            decoration: const InputDecoration(labelText: 'Expense account'),
            onChanged: (s) => setState(() {
              account = s;
              review = '';
              _proof.clear();
            }),
          ),
          if (review.isNotEmpty) ...[
            SelectableText(challenge),
            TextField(
              enabled: !busy,
              controller: _proof,
              obscureText: true,
              decoration: InputDecoration(
                labelText: widget.transport is FrbNativeTransport
                    ? 'Signed native approval'
                    : 'Verified proof token',
              ),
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
