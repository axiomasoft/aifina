// @vitest-environment happy-dom
import { createApp, nextTick } from 'vue';
import { expect, it, vi } from 'vitest';
import { App } from '../App';
import AfPersonaShell from './AfPersonaShell.vue';
import { ContributionRegistry, type Contribution } from '../extensions/ContributionRegistry';
import { parsePrefixedUlid, type UiSchemaV2 } from '../transport/apiClient';
import { type Destination, type Page, type PersonaTransport } from './personaTransport';
import {
  ACTION_CANCELLED_MESSAGE,
  ACTION_DENIED_MESSAGE,
  ACTION_TARGET_MISSING_MESSAGE,
  EXTENSION_DISABLED_MESSAGE,
  MISSING_FORM_HANDLER_MESSAGE,
  type FormActionRequest,
} from './formActionRouter';

const ORG_A = 'org_01J00000000000000000000001';
const EXT_ID = 'ext_01J00000000000000000000099';
const REV_ID = parsePrefixedUlid('cst_00000000000000000000000091');
const EXT_REV = parsePrefixedUlid('cst_00000000000000000000000092');

const DEST_CFO: Destination = {
  role: 'cfo',
  screenKey: 'studio.cfo',
  title: 'Финдиректор',
  navSections: ['reports'],
  rowHeightPx: 44,
};

function makeMainSchema(): UiSchemaV2 {
  return {
    schemaId: 'cfo.dashboard',
    schemaVersion: 'aifina.ui/v2',
    entityRef: 'doc',
    revisionId: REV_ID,
    title: 'Основная форма',
    brandOklch: ['0', '0', '0'],
    root: {
      component: 'AfPage',
      id: 'page',
      children: [
        {
          component: 'AfToolbar',
          id: 'main_toolbar',
          label: 'Команды',
          actions: [
            { actionId: 'act_read', label: 'Прочитать отчёт', command: 'reports.cash' },
            { actionId: 'act_write', label: 'Утвердить лимит', command: 'limits.approve' },
          ],
        } as UiSchemaV2['root']['children'] extends readonly (infer C)[] | undefined ? C : never,
      ],
    },
  };
}

function makeExtensionSchema(): UiSchemaV2 {
  return {
    schemaId: 'ext.helper',
    schemaVersion: 'aifina.ui/v2',
    entityRef: 'doc',
    revisionId: EXT_REV,
    title: 'Расширение',
    brandOklch: ['0', '0', '0'],
    root: {
      component: 'AfPage',
      id: 'ext_page',
      children: [
        {
          component: 'AfToolbar',
          id: 'ext_toolbar',
          label: 'Команды расширения',
          actions: [{ actionId: 'ext_read', label: 'Чтение расширения', command: 'ext.read' }],
        } as UiSchemaV2['root']['children'] extends readonly (infer C)[] | undefined ? C : never,
      ],
    },
  };
}

function makePage(): Page {
  return {
    orgId: ORG_A,
    screen: {
      document: { schemaJson: makeMainSchema() },
      bindings: {},
    },
    drafts: [],
  };
}

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await nextTick();
}

it('routes regular form events to App separately from extensions with distinct failure messages, confirmation cancel, and re-read', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const screenReads: string[] = [];
  const formCalls: FormActionRequest[] = [];
  const writes: string[] = [];

  const personaApi: PersonaTransport = {
    shell: async () => ({ orgId: ORG_A, active: DEST_CFO, destinations: [DEST_CFO] }),
    activate: async () => {},
    screen: async (key) => {
      screenReads.push(key);
      return makePage();
    },
    search: async () => [],
    post: async () => ({
      aggregateId: 'doc_1',
      cmdReceiptId: 'rcp_01J00000000000000000000001',
      journalEntryId: 'jrn_01J00000000000000000000001',
    }),
  };

  let mode: 'ok' | 'denied' | 'missing_target' | 'confirm' = 'ok';
  const app = createApp(App, {
    personaApi,
    orgId: ORG_A,
    orgTitle: 'ООО «А»',
    onFormAction: async (req: FormActionRequest) => {
      formCalls.push(req);
      if (mode === 'denied') {
        throw Object.assign(new Error('Forbidden'), { status: 403 });
      }
      if (mode === 'missing_target') {
        throw Object.assign(new Error('Not Found'), { status: 404 });
      }
      if (mode === 'confirm' && !req.confirmed) {
        return {
          status: 'needs_confirmation',
          receiver: 'form',
          message: 'Требуется подтверждение.',
          confirmPrompt: 'Подтвердить утверждение лимита?',
        };
      }
      if (req.confirmed) writes.push(req.command);
      return {
        status: 'ok',
        receiver: 'form',
        message: `Команда «${req.command}» выполнена.`,
        receiptRef: 'rcp_001',
      };
    },
  });

  try {
    app.mount(host);
    await flush();
    await flush();

    // 1. Regular form read hits App's onFormAction handler directly.
    const readBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.includes('Прочитать отчёт'))!;
    readBtn.focus();
    readBtn.click();
    await flush();
    expect(formCalls).toHaveLength(1);
    expect(formCalls[0]!.receiver).toBe('form');
    const resultEl = host.querySelector('[data-af-form-action-result]')!;
    expect(resultEl.getAttribute('data-af-action-receiver')).toBe('form');
    expect(resultEl.getAttribute('data-af-action-status')).toBe('ok');

    // 2. Denied role (403) gives distinct message and restores focus to initiating button.
    mode = 'denied';
    readBtn.click();
    await flush();
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain(ACTION_DENIED_MESSAGE);
    expect(document.activeElement).toBe(readBtn);

    // 3. Disappeared target (404) gives distinct message and shows return-to-list button.
    mode = 'missing_target';
    readBtn.click();
    await flush();
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain(ACTION_TARGET_MISSING_MESSAGE);
    expect(host.querySelector('[data-af-action-return-list]')).toBeTruthy();

    // 4. Confirmable write: cancel writes ZERO data and restores focus to the initiating button.
    mode = 'confirm';
    const writeBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.includes('Утвердить лимит'))!;
    writeBtn.focus();
    writeBtn.click();
    await flush();
    expect(host.querySelector('[data-af-action-confirm]')).toBeTruthy();
    host.querySelector<HTMLButtonElement>('[data-af-action-confirm-cancel]')!.click();
    await flush();
    expect(writes).toHaveLength(0);
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain(ACTION_CANCELLED_MESSAGE);
    expect(document.activeElement).toBe(writeBtn);

    // 5. Confirmable write: approve executes write and verifies by re-reading screen in same profile.
    const readsBefore = screenReads.length;
    writeBtn.click();
    await flush();
    host.querySelector<HTMLButtonElement>('[data-af-action-confirm-approve]')!.click();
    await flush();
    await flush();
    expect(writes).toEqual(['limits.approve']);
    expect(screenReads.length).toBe(readsBefore + 1);
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain('Повторное чтение подтверждено');
  } finally {
    app.unmount();
    host.remove();
  }
});

it('keeps extension actions isolated from regular form handler and distinguishes missing handler from disabled extension', async () => {
  const host = document.createElement('div');
  document.body.append(host);
  const regularCalls: FormActionRequest[] = [];
  const emitted: Array<[string, string]> = [];

  const extContribution: Contribution = {
    extensionUlid: EXT_ID,
    extensionSlug: 'demo-ext',
    slot: 'doc.sales_invoice.toolbar',
    schema: makeExtensionSchema(),
    epoch: { active: true, epoch: 1 },
    signature: '',
  } as unknown as Contribution;

  const registry = new ContributionRegistry();
  vi.spyOn(registry, 'toolbar').mockReturnValue({ inline: [extContribution], overflow: [] });
  vi.spyOn(registry, 'active').mockReturnValue(true);
  const invokeSpy = vi.spyOn(registry, 'invoke').mockImplementation(async (_c, fn) => {
    return fn(new AbortController().signal);
  });

  const personaApi: PersonaTransport = {
    shell: async () => ({ orgId: ORG_A, active: DEST_CFO, destinations: [DEST_CFO] }),
    activate: async () => {},
    screen: async () => ({ ...makePage(), toolbarSlot: 'doc.sales_invoice.toolbar' }),
    search: async () => [],
    post: async () => {
      throw new Error('unexpected');
    },
  };

  // Mount without formAction handler first -> regular form reports MISSING_FORM_HANDLER_MESSAGE.
  const appMissing = createApp(AfPersonaShell, {
    api: personaApi,
    orgId: ORG_A,
    registry,
    onAction: (cmd: string, id: string) => emitted.push([cmd, id]),
  });

  try {
    appMissing.mount(host);
    await flush();
    await flush();

    // Regular form click without handler gives distinct missing_handler error (never calls extension invoke).
    const readBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.includes('Прочитать отчёт'))!;
    readBtn.click();
    await flush();
    expect(invokeSpy).not.toHaveBeenCalled();
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain(MISSING_FORM_HANDLER_MESSAGE);
    expect(host.querySelector('[data-af-action-receiver]')?.getAttribute('data-af-action-receiver')).toBe('form');

    // Open extension tool and invoke its action -> calls registry.invoke and marks receiver="extension".
    const extToggle = [...host.querySelectorAll('button')].find((b) => b.textContent?.includes('Расширение'))!;
    extToggle.click();
    await flush();
    const extBtn = [...host.querySelectorAll('button')].find((b) => b.textContent?.includes('Чтение расширения'))!;
    extBtn.click();
    await flush();
    expect(invokeSpy).toHaveBeenCalledTimes(1);
    expect(regularCalls).toHaveLength(0);
    expect(host.querySelector('[data-af-action-receiver]')?.getAttribute('data-af-action-receiver')).toBe('extension');
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain('demo-ext');

    // When extension is disabled (invoke rejects), distinct extension message is shown.
    invokeSpy.mockRejectedValueOnce(new Error('disabled'));
    extBtn.click();
    await flush();
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).toContain(EXTENSION_DISABLED_MESSAGE);
    expect(host.querySelector('[data-af-form-action-result]')?.textContent).not.toContain(ACTION_DENIED_MESSAGE);
  } finally {
    appMissing.unmount();
    host.remove();
  }
});
