import {createApp, type App} from 'vue';
import {SeatSessionsPanel} from '../../src/shell/SeatSessionsPanel';
import {createSeatLeaseApi} from '../../src/transport/seatLease';

let currentApp: App | null = null;
const api = createSeatLeaseApi();

export function mountPanel(selector: string, scopeKey: string): void {
  unmountPanel();
  currentApp = createApp(SeatSessionsPanel, {
    seats: api,
    scopeKey,
    activeOrgId: scopeKey.split('::')[0] ?? '',
    activeRole: scopeKey.split('::')[1] ?? '',
  });
  currentApp.mount(selector);
}

export function unmountPanel(): void {
  currentApp?.unmount();
  currentApp = null;
}
