# Office LAN Hub

Use a dedicated PG19 cluster. The installer initializes its postgres database and
sets passwords for four runtime roles. Keep the bundle administrator-owned.
Place the portable PostgreSQL 19 distribution with aifina-server in bin/,
the install scripts at the bundle root, and WinSW.exe alongside them on Windows.
Use /opt/aifina-hub on Linux. The service uses loopback port 5432 and HTTPS 8443.

1. Set AIFINA_LAN_HOME to the absolute location of a private office/ directory.
   Run bin/aifina-server --lan-identity once. Supply its printed public key to the issuer.
   Save the signed v1.1 envelope as hub.axlic and the trusted publisher key ring as
   issuer.json in office/. The license must bind this key and the configured instance.
2. Save hub.json beside them. Use a stable DNS name for host. Supply an instance_admin
   and one entry per employee. Generate each access key from 32 random bytes, encode
   as lowercase hex, and put the lowercase SHA-256 hex of that 64-character string
   in access_sha256. Give the original key only to its employee.

```json
{
  "host":"office.example","instance":"inst_01J00000000000000000000001","pg_port":5432,
  "org":"org_01J00000000000000000000001","name":"Office","jurisdiction":"US",
  "currency":"USD","numeric_code":"840","minor_exponent":2,
  "staff":[{"actor":"usr_01J00000000000000000000001","role":"instance_admin",
            "access_sha256":"REPLACE_WITH_DIGEST","directions":"*"}]
}
```

3. Run install.sh as root or install.ps1 in elevated PowerShell 7.4+. On Linux
   the live office directory becomes /var/lib/aifina-hub/api. Securely archive the
   original key files. Use the live directory for subsequent commands.
4. Transfer binding.json out of band. Check its Ed25519 signature over the JCS
   binding with the licensed key, instance, expiry and leaf SPKI hash before
   sending credentials. Compare the first 12 hash characters locally with the SAS.
   POST the current pair.json contents to /api/v1/lan/pair. Store device privately.
   POST device, actor and access to /api/v1/lan/login for a 15-minute bearer token.
   Remove a device by deleting devices/<SHA-256 hex of device>.
5. For a signed update replace hub.axlic atomically and run bin/aifina-server
   --lan-activate with the live AIFINA_LAN_HOME. Retain the previous file until
   acceptance. Back up PGDATA cold and the private office directory separately.
   Restore the matching pair with both services stopped. Start PG before the API
   and run bin/aifina-server --healthcheck.
