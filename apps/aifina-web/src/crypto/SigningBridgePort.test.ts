import {expect,it,vi} from 'vitest';
import {mock_wave1} from './SigningBridgePort';

it('requires a trusted 120 second envelope, a certificate match and one fresh four-digit SAS',async()=>{
  const keys=await crypto.subtle.generateKey('Ed25519',true,['sign','verify']) as CryptoKeyPair;
  const host=Buffer.from(await crypto.subtle.exportKey('raw',keys.publicKey)).toString('base64');
  const bridge=await mock_wave1(host);
  expect(await bridge.probeCapabilities()).toEqual({algorithm:'Ed25519',provider:'mock_wave1'});
  const [certificate]=await bridge.listCertificates();
  const thumbprint=certificate!.thumbprint;
  const body='{"amount":{"currency":"RUB","minor":"9007199254740993"},"documentId":"doc_00000000000000000000000001","expiresAt":1000120,"issuedAt":1000000,"sas":"0042"}';
  const signature=Buffer.from(await crypto.subtle.sign('Ed25519',keys.privateKey,Buffer.from(body))).toString('base64');
  const intent={documentId:'doc_00000000000000000000000001',issuedAt:1000000,expiresAt:1000120,
    sas:'0042',amount:{minor:'9007199254740993',currency:'RUB'}};
  const clock=vi.spyOn(Date,'now').mockReturnValue(1000000000);
  try {
    await expect(bridge.signIntent({intent,signature},'unknown')).rejects.toThrow('Invalid signing intent');
    for(const change of [{expiresAt:1000121},{issuedAt:1000001},{sas:'042'}])
      await expect(bridge.signIntent({intent:{...intent,...change},signature},thumbprint)).rejects.toThrow('Invalid signing intent');
    await expect(bridge.signIntent({intent:{...intent,sas:'0043'},signature},thumbprint)).rejects.toThrow('Untrusted signing intent');
    const result=await bridge.signIntent({intent,signature},thumbprint);
    expect(Buffer.from(result,'base64')).toHaveLength(64);
    await expect(bridge.signIntent({intent,signature},thumbprint)).rejects.toThrow('Untrusted signing intent');
    clock.mockReturnValue(1000120000);
    await expect(bridge.signIntent({intent,signature},thumbprint)).rejects.toThrow('Invalid signing intent');
  } finally {clock.mockRestore();}
});
