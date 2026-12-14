import 'package:aifina_ui/aifina_ui.dart';
import 'package:flutter/services.dart';

import '../routes/migration_wizard_slot.dart';
import '../cockpit/af_owner_cockpit_view.dart';
import '../workbench/detail_split_doc_workbench.dart';
import '../transport/aifina_transport.dart';

class AfDualPersonaShell extends StatefulWidget {
  const AfDualPersonaShell({super.key, required this.api, required this.account, this.orgId});
  final String? orgId;
  final PersonaTransport api;
  final Widget account;
  @override
  State<AfDualPersonaShell> createState() => _Shell();
}

class _Shell extends State<AfDualPersonaShell> {
  List<PersonaJson> choices = [];
  final pages = <String, PersonaJson>{};
  String active = '', error = '';
  String lastDraft = '';
  bool busy = true, account = false;
  @override
  void initState() {
    super.initState();
    open();
  }

  String _message(Object failure) {
    if (failure is ProblemDetails && RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$').hasMatch(failure.code)) {
      return failure.code;
    }
    return 'Unable to open workspace';
  }

  Future<void> open() async {
    try {
      final nav = await widget.api.load('studio.shell');
      if (!mounted) return;
      choices = (nav['destinations'] as List<Object?>).cast<PersonaJson>();
      if (nav['active'] case final PersonaJson d) {
        await select(d, false);
      }
    } catch (e) {
      if (mounted) error = _message(e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> select(PersonaJson d, bool switchRole) async {
    if (switchRole && busy) return;
    setState(() {
      busy = true;
      active = '';
      error = '';
    });
    try {
      if (switchRole) {
        await widget.api.activate(d['role'] as String);
        if (!mounted) return;
      }
      final page = await widget.api.load(
        d['screenKey'] as String,
        d['role'] == 'chief_accountant' && lastDraft.isNotEmpty ? '=$lastDraft' : '',
      );
      if (!mounted) return;
      final screen = page['screen'] as PersonaJson;
      UiSchemaV2.fromValidatedJson((screen['document'] as PersonaJson)['schemaJson'] as PersonaJson);
      active = d['role'] as String;
      pages[active] = page;
    } catch (e) {
      if (mounted) error = _message(e);
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  @override
  Widget build(BuildContext context) => AfAppRoot(
    home: AfPage(
      body: SafeArea(
        child: CallbackShortcuts(
          bindings: {
            const SingleActivator(LogicalKeyboardKey.keyP, alt: true): () {
              final d = choices.where((d) => d['role'] != active).firstOrNull;
              if (!busy && d != null) select(d, true);
            },
          },
          child: Column(
            children: [
              Wrap(
                children: [
                  AfButton(
                    onPressed: () => setState(() => account = !account),
                    child: Text(account ? 'Workspace' : 'Account card'),
                  ),
                  if (widget.orgId case final String org)
                    Builder(builder: (ctx) => AfButton(
                      onPressed: () => Navigator.of(ctx).push(PageRouteBuilder<void>(
                        pageBuilder: (_, _, _) => AfSelection(child: MigrationWizardSlot(api:widget.api, orgId:org)))),
                      child: const Text('Migration'))),
                  if (!account)
                    for (final d in choices)
                      AfButton(onPressed: busy ? null : () => select(d, true), child: Text(d['title'] as String)),
                ],
              ),
              if (error.isNotEmpty && !account) Text(error),
              Expanded(
                child: IndexedStack(
                  index: account
                      ? 0
                      : active == 'owner'
                      ? 1
                      : active == 'chief_accountant'
                      ? 2
                      : 3,
                  children: [
                    if (account) widget.account else const SizedBox(),
                    if (active == 'owner')
                      SingleChildScrollView(child: AfOwnerCockpitView(screen: pages[active]!['screen'] as PersonaJson))
                    else
                      const SizedBox(),
                    if (pages['chief_accountant'] case final PersonaJson page)
                      ExcludeFocus(
                        excluding: active != 'chief_accountant' || account,
                        child: DetailSplitDocWorkbench(
                          page: page,
                          api: widget.api,
                          bookmark: (id) => lastDraft = id,
                          active: active == 'chief_accountant' && !account,
                        ),
                      )
                    else
                      const SizedBox(),
                    const SizedBox(),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    ),
  );
}
