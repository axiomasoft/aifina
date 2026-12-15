// Same-origin sign-in host exchanges its short-lived bearer without navigating the form.
import {bff} from './bffClient';
export async function startSession(bearer:string) {
  await bff.login(bearer);
  window.dispatchEvent(new Event('aifina:session-ready'));
}
