import {parseMoneyDto,parsePrefixedUlid} from '../transport/apiClient';
import type {WireMoney} from '../money/wireMoney';
import {canonicalBody} from '../transport/canonicalBody';

export type SigningIntentEnvelope={
  intent:{documentId:string; amount:WireMoney; sas:string; issuedAt:number; expiresAt:number};
  signature:string;
};
export interface SigningBridgePort {
  probeCapabilities():Promise<{provider:string;algorithm:string}>;
  listCertificates():Promise<{thumbprint:string;label:string}[]>;
  signIntent(envelope:SigningIntentEnvelope,certThumbprint:string):Promise<string>;
}
const bytes=(text:string)=>Uint8Array.from(atob(text),ch=>ch.charCodeAt(0));
const encode=(value:ArrayBuffer)=>btoa(String.fromCharCode(...new Uint8Array(value)));

export async function mock_wave1(hostPublicKey:string):Promise<SigningBridgePort> {
  const host=await crypto.subtle.importKey('raw',bytes(hostPublicKey),'Ed25519',false,['verify']);
  const pair=await crypto.subtle.generateKey('Ed25519',false,['sign','verify']) as CryptoKeyPair;
  const raw=await crypto.subtle.exportKey('raw',pair.publicKey);
  const thumbprint=encode(await crypto.subtle.digest('SHA-256',raw));
  const used=new Set<string>();
  return {
    async probeCapabilities(){return {provider:'mock_wave1',algorithm:'Ed25519'};},
    async listCertificates(){return [{thumbprint,label:'Тестовая подпись Ed25519',publicKey:encode(raw)}];},
    async signIntent({intent,signature},certThumbprint) {
      const now=Math.floor(Date.now()/1000);
      if(certThumbprint!==thumbprint || !parsePrefixedUlid(intent.documentId).startsWith('doc_') ||
        typeof intent.sas!=='string' || !/^\d{4}$/.test(intent.sas) ||
        !Number.isSafeInteger(intent.issuedAt) || !Number.isSafeInteger(intent.expiresAt) ||
        intent.issuedAt>now || intent.expiresAt<=now || intent.expiresAt-intent.issuedAt>120)
        throw Error('Invalid signing intent');
      parseMoneyDto(intent.amount);
      const body=canonicalBody(intent);
      const data=new TextEncoder().encode(body);
      if(!await crypto.subtle.verify('Ed25519',host,bytes(signature),data) || used.has(body))
        throw Error('Untrusted signing intent');
      used.add(body);
      return encode(await crypto.subtle.sign('Ed25519',pair.privateKey,data));
    },
  };
}
