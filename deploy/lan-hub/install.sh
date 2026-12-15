#!/usr/bin/env bash
# Install from a root-owned bundle with bin/{aifina-server,pg_ctl,initdb,...} and a private office/ directory.
set -euo pipefail
umask 077
cd /opt/aifina-hub
[[ $(id -u) == 0 && $(bin/pg_ctl --version) == *" 19."* ]]
for account in aifina-pg aifina-api; do
    id "$account" >/dev/null 2>&1 || useradd --system --user-group --shell /usr/sbin/nologin "$account"
done
export AIFINA_LAN_HOME=/var/lib/aifina-hub/api
data=/var/lib/aifina-hub/pgdata
install -d -m 755 /var/lib/aifina-hub
install -d -m 700 -o aifina-pg "$data"
install -d -m 700 -o aifina-api "$AIFINA_LAN_HOME"
for file in authority assertion sessions identity issuer.json hub.axlic hub.json; do
    install -o aifina-api -m 600 "office/$file" "$AIFINA_LAN_HOME/$file"
done
password=/var/lib/aifina-hub/installer
if [[ ! -s $data/PG_VERSION ]]; then
    openssl rand -hex 32 > "$password"
    chown aifina-pg "$password"
    runuser -u aifina-pg -- bin/initdb -D "$data" -U postgres --auth=scram-sha-256 --pwfile="$password"
fi
cat > /etc/systemd/system/aifina-hub-pg.service <<UNIT
[Unit]
Description=Office PostgreSQL 19
[Service]
Type=forking
User=aifina-pg
UMask=0077
PIDFile=$data/postmaster.pid
ExecStart=/opt/aifina-hub/bin/pg_ctl -D $data -w -o "-h 127.0.0.1 -p 5432 -k $data" start
ExecStop=/opt/aifina-hub/bin/pg_ctl -D $data -w -m fast stop
Restart=on-failure
[Install]
WantedBy=multi-user.target
UNIT
cat > /etc/systemd/system/aifina-hub-api.service <<UNIT
[Unit]
Description=Office API
Requires=aifina-hub-pg.service
After=aifina-hub-pg.service
[Service]
User=aifina-api
UMask=0077
Environment=AIFINA_LAN_HOME=$AIFINA_LAN_HOME
ExecStart=/opt/aifina-hub/bin/aifina-server
Restart=on-failure
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now aifina-hub-pg
if [[ -f $password ]]; then
    AIFINA_LAN_PG_PASSWORD=$(cat "$password") runuser -u aifina-api -- bin/aifina-server --lan-provision >/dev/null
    install -m 600 "$password" /root/aifina-hub-pg-password
    rm "$password"
fi
systemctl enable --now aifina-hub-api
