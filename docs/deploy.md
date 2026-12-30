# Deploy Data2Dash

One Linux machine runs three containers with Docker Compose:

| Container | What it does                                                        |
| --------- | ------------------------------------------------------------------- |
| `server`  | The platform server and the web app. It listens on `127.0.0.1` only |
| `db`      | PostgreSQL 18. No port is published                                 |
| `backup`  | Dumps the database each night                                       |

Your HTTPS proxy stands in front of the server. It is not part of Compose. This guide uses nginx behind Cloudflare.

All data is in two Docker volumes: the database and the backups. All settings are in one file, `deploy/.env`.

## What you need

- Linux with [Docker Engine](https://docs.docker.com/engine/install/) 28 or newer and Docker Compose. Older Docker versions let other machines in the same network reach ports on `127.0.0.1`.
- `git`, `curl`, `openssl` and `bash`.
- A user that may run `docker`. Use the same user for every command below.
- About 1.5 GB of free memory. The containers have limits of 512 MB, 512 MB and 256 MB.
- A host name and an HTTPS proxy.
- A mail server, for accounts. The server does not start without one.

## Install

```sh
git clone https://github.com/Ming-doan/data2dash.git
cd data2dash/deploy
cp .env.example .env
chmod 600 .env
openssl rand -hex 32    # the database password
```

Open `.env` and fill it in:

- `D2D_PUBLIC_URL`: the address visitors open, such as `https://data.example.com`.
- `D2D_DB_PASSWORD`: the password from `openssl`. Set it before the first start. A later change does not change the database.
- `D2D_PORT`: a free port on this machine, default `8081`.
- `D2D_SMTP_HOST`, `D2D_SMTP_FROM` and the login of your mail server.
- `D2D_SIGNUP_ALLOWED_EMAILS`: your own address, so that you can create the first account.

Optional OAuth login and Google Sheets settings (`D2D_GOOGLE_CLIENT_ID`, `D2D_GOOGLE_CLIENT_SECRET`, `D2D_GOOGLE_PICKER_KEY`) are described in [docs/oauth.md](oauth.md).

The server README lists [all server settings](../crates/server/README.md).

Then start a version. A version is a release, such as `0.1.0`, or `edge`, the newest build of the `main` branch.

```sh
./deploy.sh edge
curl -i http://127.0.0.1:8081/readyz    # use your D2D_PORT
```

`200 OK` means that the server and the database work.

The server image offers the runner from the same build, so [installing a runner](runner-install.md) needs no setting here.

A value with a `$` needs single quotes, such as `'pa$word'`. Otherwise a part of it is lost.

After a change in `.env`, apply it with `docker compose up -d`. The first `docker compose up -d` after an update restarts the server once, also without a change. For `D2D_SUBNET`, run `docker compose down` first. It keeps the data. Without it, the server no longer finds the database, and the scripts say so.

## HTTPS with nginx

Run these commands in the `deploy` folder.

If this nginx serves other sites, note how they answer now, so that you can compare afterwards.

### 1. Certificate

With Cloudflare, create an [Origin CA certificate](https://developers.cloudflare.com/ssl/origin-configuration/origin-ca/) for your host name (SSL/TLS, Origin Server, Create Certificate). Without Cloudflare, use any certificate that browsers accept. Save the two files:

```sh
[ -d /etc/nginx/ssl ] || sudo install -d -m 700 /etc/nginx/ssl
sudo nano /etc/nginx/ssl/data.example.com.pem    # the certificate
sudo nano /etc/nginx/ssl/data.example.com.key    # the private key
sudo chmod 600 /etc/nginx/ssl/data.example.com.key
```

### 2. Cloudflare's address ranges

nginx takes the visitor's address from the `CF-Connecting-IP` header only when the request comes from Cloudflare. This script writes [Cloudflare's published ranges](https://www.cloudflare.com/ips/) to a file:

```sh
sudo install -d /etc/nginx/snippets
sudo ./cloudflare-ips.sh /etc/nginx/snippets/data2dash-cloudflare-ips.conf
```

The ranges change sometimes. Run the script once a week. When the file changes, the script checks nginx, reloads it and reads its error log. If nginx does not take the change, the script says so, fails, and tries again next time. Name another log with `NGINX_LOG`. From the `deploy` folder:

```sh
echo "17 4 * * 1 root NGINX=/usr/sbin/nginx $PWD/cloudflare-ips.sh /etc/nginx/snippets/data2dash-cloudflare-ips.conf" |
    sudo tee /etc/cron.d/data2dash-cloudflare-ips
```

Without Cloudflare, skip this step and remove the `include` and `real_ip_header` lines from the site file.

### 3. Site file

[`deploy/nginx.example.conf`](../deploy/nginx.example.conf) is one site file. It sets nothing for other sites.

First, see how the other sites of this nginx listen:

```sh
sudo nginx -T 2>/dev/null | grep -E '^\s*listen'
```

- No other site, or at least one line `listen 443 ssl` without an address: keep the `listen` lines of the example.
- Every line for port 443 names an address, such as `listen 192.0.2.1:443 ssl`: put the same address in both `listen` lines of this file, also for port 80. nginx cannot add a site for all addresses while it runs.
- Lines with `[::]`: add `listen [::]:80;` and `listen [::]:443 ssl;`, or with their address.

Then put your host name and port in the file, and save it next to your other site files:

```sh
sed 's/data\.example\.com/YOUR.HOST.NAME/g; s/127\.0\.0\.1:8081/127.0.0.1:YOUR_PORT/' nginx.example.conf |
    sudo tee /etc/nginx/conf.d/zz-data2dash.conf >/dev/null
sudo nginx -t && sudo systemctl reload nginx
```

**Check that nginx took it.** The reload succeeds also when nginx then keeps its old configuration.

```sh
sudo tail -n 5 /var/log/nginx/error.log    # no new line with [emerg]
curl -sk --resolve YOUR.HOST.NAME:443:127.0.0.1 https://YOUR.HOST.NAME/readyz -o /dev/null -w '%{http_code}\n'
```

The second command prints `200`. If you put an address in the `listen` lines, use it instead of `127.0.0.1`. After a `[emerg]` line, correct the file and reload again, or delete it and reload.

nginx gives a request for an unknown name to the first site it reads, unless a site says `default_server`. So this file must not be read first. If your other sites are in `/etc/nginx/sites-enabled`, put it there too, because nginx on Debian and Ubuntu reads `conf.d` before that folder. Keep the `zz-` at the start of the name.

### 4. Cloudflare

- The DNS record of your host name points at this machine and is proxied.
- SSL/TLS mode is **Full (strict)**. If your zone uses another mode, add a [configuration rule](https://developers.cloudflare.com/rules/configuration-rules/settings/) that sets it for this host name only.
- Network, WebSockets is on.
- Turn off features that add scripts to pages, such as Rocket Loader and automatic Web Analytics. The server's Content-Security-Policy blocks such scripts.

### 5. Check

- Your address shows the app over HTTPS.
- `docker compose logs --tail 20 server` shows your own public address as `client_ip`, not an address of Cloudflare.
- From **another** machine, the server's port does not answer: `curl -m 5 http://THIS.MACHINE:YOUR_PORT/readyz` must fail.
- Other sites on this nginx answer as before.

The server believes the `X-Forwarded-For` header of requests from this machine, because nginx sends them. So a program on this machine can claim any visitor address. Other machines cannot, because the port is on `127.0.0.1`.

## Updates

```sh
cd data2dash
git pull
cd deploy
./deploy.sh 0.2.0
```

`deploy.sh` does this:

1. It pulls the image. If that fails, nothing changes.
2. It stops the server and dumps the database.
3. It starts the new version. The server applies its database migrations when it starts.
4. It waits until the server is healthy, for at most 120 seconds (`D2D_HEALTH_TIMEOUT`, in `.env` or in the shell).

The site is down from step 2 until the new version runs, usually some seconds.

**If the new version does not become healthy**, the script stops it and starts the previous version. It exits with an error. Ctrl+C during the update starts this too. Ctrl+C during the way back does nothing.

**If the new version had changed the database** before it failed, the old server must not run on it. So the script first restores the dump of step 2. The changed database is kept as `data2dash_failed_update_<time>`. Anything that visitors wrote while the new version ran is only there. [Restore](#restore) says how to delete it.

### An update that did not finish

The script can be killed, or the machine can lose power. The file `deploy/.update` then stays, and the other scripts refuse to work. Run:

```sh
./deploy.sh --roll-back
```

It goes back to the previous version, and restores the dump if the new version had changed the database. If it stops with an error, run it again.

After a restart of the machine, Docker starts the database and the backup by itself. It does not start a new version that was not yet known to work, so the site can be down until you run the command. Until then, do not run `docker compose up` or `docker compose start`.

If the dump cannot be restored, or `.update` is damaged, give up the way back: `rm .update`, then `./restore.sh` with an older dump, then `./deploy.sh` with the old version.

### Back to an older version

After a successful update, run `./deploy.sh` with the old version. The database stays as it is, and the old server ignores the newer migrations. If the old version does not work with that database, restore the dump that `deploy.sh` named for the update. Everything written since then is lost from the running database.

## Backups

The `backup` container writes a dump each night after 02:00 UTC (`D2D_BACKUP_HOUR`). If the machine was off, it writes one when it starts again. It keeps dumps for 14 days. `deploy.sh` also writes a dump before each update. The newest of these stays, also when it is older.

It is a container and not a systemd timer, so that it needs no setup on the machine and moves with Compose.

A failed backup is visible:

- `docker compose ps` shows `backup` as `unhealthy` when the last dump failed, or the newest one is older than 26 hours.
- `docker compose logs backup` shows `BACKUP FAILED` and the reason. It tries again every 10 minutes.

No message is sent. Watch the health state with your monitoring.

The dumps are on the same disk as the database. Copy them to another machine regularly. They hold all data, so keep them private.

```sh
./backup.sh /somewhere/safe/data2dash.dump    # a new dump, and a copy of it
docker compose cp backup:/backups ./copies    # all dumps of the last 14 days
```

## Restore

```sh
./restore.sh                                            # lists the dumps and the copies
./restore.sh data2dash-20261231-020000-nightly.dump     # a dump in the backup volume
./restore.sh /somewhere/safe/data2dash.dump             # or a file
```

The script stops the server, loads the dump into a new database, puts it in the place of the old one and starts the server. If loading fails, nothing changes.

**Nothing is deleted.** Each replaced database is kept as a copy with a time in its name, such as `data2dash_before_restore_20261231_101500`. If you restored the wrong dump, go back with the name of the copy:

```sh
./restore.sh data2dash_before_restore_20261231_101500
```

Each copy uses as much disk as the database. When you no longer need one, delete it by hand:

```sh
docker compose exec db psql -U data2dash -d postgres -c 'DROP DATABASE data2dash_before_restore_20261231_101500'
```

It also works on a new installation with an empty database, as in the next section.

This was tested on 2026-12-28. A dump of one installation was restored into the empty database of a second one, with the steps of the next section. All 1000 test rows were there, with the same checksum, and the server became healthy.

## Move to another machine

On the **old** machine, in the `deploy` folder. Stop the server first, so that nothing is written after the dump:

```sh
docker compose stop server
./backup.sh ~/data2dash-move.dump
grep '^D2D_VERSION=' .env
```

Copy `~/data2dash-move.dump` and `deploy/.env` to the new machine, over an encrypted connection such as `scp`. Both are secret.

On the **new** machine:

```sh
git clone https://github.com/Ming-doan/data2dash.git
cd data2dash/deploy
cp /path/to/the/copied/env .env
chmod 600 .env
./restore.sh ~/data2dash-move.dump
./deploy.sh edge    # the version of the old machine
curl -i http://127.0.0.1:8081/readyz
```

Change `D2D_PORT` in `.env` first if the port is taken on the new machine.

Then set up [HTTPS with nginx](#https-with-nginx) on the new machine, and point the DNS record at it. The certificate can be copied or created again.

When all works, run `docker compose down` on the old machine. It keeps the volumes. `docker compose down -v` deletes them, with all data and backups.

If something is wrong, run `docker compose start server` on the old machine and point the DNS record back.

Delete the copied files when you are done: `rm ~/data2dash-move.dump`.
