# Run GTT Cloud

GTT Cloud is the optional server of Gameplay Time Tracker. You run it yourself, as a Docker image.
This guide is for the person who runs the server. It covers the first start, the first admin, TLS, backups and upgrades.
The design and its reasons are in [architecture/cloud.md](../architecture/cloud.md).

## What you need

- A Linux host with Docker Engine 23 or later and **Compose v2** (`docker compose version`).
- For TLS: a domain name, for example `gtt.example.com`. A DNS record must point it at the host,
  and the ports 80 and 443 must be open from the internet.
- Without a domain, you can run on plain HTTP on a LAN. Read [Plain HTTP on a LAN](#plain-http-on-a-lan) first.

The example setup runs three containers:

```mermaid
flowchart LR
    client["Browser or desktop app"] -->|"HTTPS"| proxy["proxy (Caddy)<br/>172.30.0.10"]
    subgraph edge["edge network"]
        proxy -->|"HTTP, port 8080"| gtt["gtt"]
    end
    subgraph backend["backend network (internal)"]
        gtt -->|"SQL"| db[("db (Postgres 17)")]
    end
    gtt -.-> data["gtt-data volume<br/>/data"]
```

`gtt` is on both networks. `db` is only on `backend`, which has no route to the outside.
Only `proxy` has published ports.

The server keeps its state in two places. Back up both ([Backups](#backups)).

| Where                       | What                                                                           |
|-----------------------------|--------------------------------------------------------------------------------|
| Postgres (volume `gtt-db`)  | Everything the server knows: users, sessions, settings, the audit log.         |
| `/data` (volume `gtt-data`) | Save files, from milestone M7 on. The server writes nothing there before that. |

Caddy keeps its certificates in the volume `caddy-data`. Keep it. Without it, Caddy asks for new certificates at every
start, and the certificate authority limits how often it does that.

## Build the image

The project publishes no image yet. You build it yourself.
The first build compiles the server, so it takes several minutes. Later builds reuse the cache.

1. Get the code. Check out the version that you want to run.

   ```sh
   git clone https://github.com/PeterKelemen2/GameplayTimeTracker.git <checkout>
   ```

2. Build the image from the root of the checkout:

   ```sh
   cd <checkout>
   docker build -f docker/Dockerfile -t gtt-cloud:local .
   ```

   You can skip this step: `docker compose up -d --build` in the next part builds the same image.
   `docker compose build` in `<checkout>/docker` builds it alone.

The image runs as the user 65532, not as root. It has no shell and no `curl`.

## First start

Do these steps in `<checkout>/docker`. Git ignores the files `compose.yml` and `Caddyfile` and the folder `secrets/`
there.

1. Copy the example files:

   ```sh
   cp compose.example.yml compose.yml
   cp Caddyfile.example Caddyfile
   ```

   Keep `compose.yml` in this folder. It builds the image from `..` and reads `./secrets` and `./Caddyfile`.
   The commands in this guide use `compose.yml`. If you use `compose.example.yml` as it is, add
   `-f compose.example.yml` to every `docker compose` command.

2. Create the three secrets, as the header of the compose file says. There are two passwords:

   ```sh
   mkdir secrets && chmod 700 secrets
   printf '%s' "$(openssl rand -hex 32)" > secrets/postgres_password
   gtt_pw=$(openssl rand -hex 32)
   printf '%s' "$gtt_pw" > secrets/gtt_db_password
   printf 'postgres://gtt:%s@db:5432/gtt' "$gtt_pw" > secrets/gtt_database_url
   unset gtt_pw
   chmod 644 secrets/*
   ```

   | File                | What it holds                                                                     |
   |---------------------|-----------------------------------------------------------------------------------|
   | `postgres_password` | The password of the database superuser `postgres`. Only you use it.              |
   | `gtt_db_password`   | The password of the role `gtt`, which the server connects as.                    |
   | `gtt_database_url`  | `postgres://gtt:<gtt_db_password>@db:5432/gtt`, the same password inside the URL. |

   - At the first start, Postgres runs `postgres-init/10-gtt-role.sh`. It creates the role `gtt` with the password
     from `gtt_db_password`, and the database `gtt` that this role owns. The role is not a superuser, and it cannot
     create databases or roles. So a fault in the server cannot use superuser rights: it cannot read files or run
     programs on the database host, or reach other databases. The server warns at start when its role is a superuser.
   - The passwords are hex, so they need no escaping in the URL.
     If you write the URL by hand, percent-encode `/`, `@` and `:` in the password.
   - The files are `0644` and the folder is `0700` for a reason. Compose mounts each file with the owner and mode of
     the host file. The containers do not run as you (the server runs as user 65532), so a `0600` file gives
     `Permission denied`. The private folder keeps the other users of the host out.
   - Postgres sets both passwords once, when it creates its data. If you change the secret files later, the passwords
     inside the existing database do not change ([Troubleshooting](#troubleshooting) says how to change them).

3. Put your domain on the first line of `Caddyfile`, in place of `gtt.example.com`.
   Caddy gets and renews the certificate by itself.

4. In `compose.yml`, set `GTT_PUBLIC_URL` to the address that users open, for example `https://gtt.example.com`.
   Give the origin only: scheme, host, and a port if it is not the default. No path.
   If the subnet `172.30.0.0/24` clashes with a network on your host, change it, and change the address of `proxy`
   and `GTT_TRUSTED_PROXIES` to match.

5. Start everything:

   ```sh
   docker compose up -d --build
   ```

6. Wait about a minute, then check:

   ```sh
   docker compose ps
   curl https://gtt.example.com/healthz
   ```

   `gtt` and `db` must show `healthy`, and `/healthz` answers `ok`. It answers `503` when the database does not
   answer. The first health check runs 30 seconds after the start, and `proxy` starts when `gtt` is healthy.

The server writes its log as JSON lines to stdout (`docker compose logs gtt`). `RUST_LOG` sets the level.
The default is `info`.

## Create the first admin

At the first start no user exists. Use one of two ways.

### With the setup token

1. Find the link in the log:

   ```sh
   docker compose logs gtt | grep setup
   ```

   The line looks like this. The token is a random string.

   ```json
   {"level":"WARN","fields":{"message":"no user exists yet: open https://gtt.example.com/setup?token=<token> within 1 hour to create the first admin (or set GTT_BOOTSTRAP_ADMIN_EMAIL and GTT_BOOTSTRAP_ADMIN_PASSWORD)"},"target":"cloud_server::bootstrap"}
   ```

2. Open the link. Enter an email, a username and a password of at least 12 characters.
   You are logged in as the first admin.

- The token works once, and for 1 hour. Anyone who can read the log can use it, so create the admin soon.
- If the hour passes, run `docker compose restart gtt`. While no user exists, each start prints a new token.
- With several replicas, each replica prints its own token. Any one of them works.
- Without `GTT_PUBLIC_URL`, the line has only the path `/setup?token=…`. Put your address in front.

### With the environment

Use this for a scripted setup. The password goes in a secret file, as for the database.

1. Create the file:

   ```sh
   printf '%s' '<a password of at least 12 characters>' > secrets/bootstrap_admin_password
   chmod 644 secrets/bootstrap_admin_password
   ```

2. Add these keys to `compose.yml`, next to the keys that are there:

   ```yaml
   services:
     gtt:
       environment:
         GTT_BOOTSTRAP_ADMIN_EMAIL: admin@example.com
         GTT_BOOTSTRAP_ADMIN_USERNAME: admin # optional, the default is admin
         GTT_BOOTSTRAP_ADMIN_PASSWORD_FILE: /run/secrets/bootstrap_admin_password
       secrets:
         - bootstrap_admin_password # in addition to gtt_database_url
   secrets:
     bootstrap_admin_password:
       file: ./secrets/bootstrap_admin_password
   ```

3. Run `docker compose up -d`. The log says `created the first admin from GTT_BOOTSTRAP_ADMIN_*`, and the server
   prints no setup token. This admin does not have to change the password at the first login.
4. **Remove the variables and the secret, then run `docker compose up -d` again.**

Why remove them? The server reads them only while no user exists. After the first start they do nothing, and the
server warns at every start: `GTT_BOOTSTRAP_ADMIN_* is set but users exist, so it is ignored`.
They also leave a password in your files. If the database is ever empty again, the server creates an admin with it.

New accounts are `closed` by default: only admins create users. An admin can set the registration mode to `invite`
or `open` in the web UI. The server sends no email, so an admin resets a password by hand
([cloud.md § Users](../architecture/cloud.md#users)). If the only admin forgets their password, see
[Recovering an admin](#recovering-an-admin).

## Recovering an admin

When nobody can log in as an admin, reset the password from the host
([ADR 0049](../decisions/0049-recovering-an-admin-from-the-command-line-and-no-published-image-yet.md)):

```sh
docker compose exec gtt /cloud-server reset-password admin@example.com
```

Give an email or a username. An argument with `@` is an email; anything else is a username. Case does not matter for
either. The command prints:

```text
Temporary password for admin: <20 characters>
Give it to the user over a safe channel. They must choose a new password at the next login.
Signed out: 2 session(s) and 1 paired device(s); the desktops show "re-pair needed".
```

The command:

- sets a random temporary password of 20 characters (letters and digits, without `0`, `O`, `o`, `1`, `l` and `I`), and
  prints it once on stdout. It never goes to the log.
- makes the user choose a new password at the next login.
- logs the user out everywhere: every web session and every paired desktop.
- writes `user.password_reset` to the audit log, with no actor and the details
  `{ "via": "cli", "revoked_sessions": …, "revoked_devices": … }`.
- does not enable a disabled account. It says so with a note; another admin can enable it on the Users page.

It works for any user, not only admins. It reads only `GTT_DATABASE_URL` or `GTT_DATABASE_URL_FILE` from the
container's settings, as the server does.

It exits with code 1, changes nothing, and says why on stderr:

- when no user has that email or username;
- when the database is not exactly the one this version of the server expects. It never migrates. A new or upgraded
  install needs one start of the server first ("start the server once first"). A database from a newer server
  version needs the same version of the command.

Anyone who can run `docker compose exec` on the host can use this command on any account. Keep access to the host
as tight as access to the database.

## TLS and reverse proxies

The server accepts plain HTTP ([ADR 0003](../decisions/0003-plain-http-allowed.md)) and does not make TLS itself.
Put a reverse proxy that does in front of it. The example uses Caddy.
Over TLS, the server sends `Strict-Transport-Security` for one year, and the session cookie is `__Host-gtt_session`
with `Secure`.

### What every proxy must do

1. **Pass the original `Host` header.**
2. **Set `X-Forwarded-For` and `X-Forwarded-Proto`.** The server reads the client address and the TLS status from them.
3. **Set `GTT_PUBLIC_URL`** to the public `https` origin, such as `https://gtt.example.com`.
   The server compares the `Origin` header of every write with this address. If it is not set, the server uses the
   `Host` header, but only when it is an IP address or `localhost`. **A server reached by a host name needs
   `GTT_PUBLIC_URL`**: without it, every write fails with `403 csrf.rejected`, and nobody can log in. The server warns
   at start when `GTT_PUBLIC_URL` is not set. It never reads `X-Forwarded-Host`.
4. **Set `GTT_TRUSTED_PROXIES`** to the exact address of the proxy, with `/32` for IPv4 (`/128` for IPv6).
   The server reads the two forwarding headers only from these addresses.

Never put a whole Docker range in `GTT_TRUSTED_PROXIES`. Then these peers can forge the headers:

- any container on the host
- a client that reaches a published port through the userland proxy of Docker. It appears with the gateway address.

A client that forges the headers can pretend to have any IP address, to get around the rate limits, and can fake the
TLS status. For the same reason, give the proxy a fixed address, as the example does (`172.30.0.10` on `edge`).
A proxy on the host, outside Docker, is harder to trust: `gtt` sees the gateway address as its peer, and so does
everything else that arrives through a published port. Prefer a proxy container. If a CDN sits in front of your proxy,
list the exact address of every hop.

**If `GTT_TRUSTED_PROXIES` is missing**, the server ignores the forwarding headers. Then:

- All clients share the address of the proxy, so they share the per-IP rate limits ([Rate limits](#rate-limits-and-replicas)).
  One busy client can lock out everyone at once.
- The server does not see that the browser uses TLS. The web UI shows the "unencrypted" banner, and the cookie has no
  `Secure`.
- The server logs one warning per process. It says that it saw `X-Forwarded-*` headers from an untrusted peer.

### Caddy

The example `Caddyfile` has one block:

```
gtt.example.com {
	reverse_proxy gtt:8080
}
```

Caddy passes `Host` and sets `X-Forwarded-For` and `X-Forwarded-Proto` by default. You need no more lines.

### Traefik

Traefik passes `Host` and sets the `X-Forwarded-*` headers by default. Remove the `proxy` service, and run Traefik on
the `edge` network with a fixed address. Put that address in `GTT_TRUSTED_PROXIES`. Add labels to `gtt`.
The names of the entry point and the certificate resolver come from your Traefik setup.

```yaml
  gtt:
    labels:
      - traefik.enable=true
      - traefik.http.routers.gtt.rule=Host(`gtt.example.com`)
      - traefik.http.routers.gtt.entrypoints=websecure
      - traefik.http.routers.gtt.tls.certresolver=<your-resolver>
      - traefik.http.services.gtt.loadbalancer.server.port=8080
```

### nginx

nginx sets `Host` to the name in `proxy_pass` (here `gtt:8080`) unless you say otherwise. Run nginx as a container on
the `edge` network with a fixed address, and set the headers:

```nginx
server {
    listen 443 ssl;
    server_name gtt.example.com;
    # ssl_certificate and ssl_certificate_key: your certificate

    location / {
        proxy_pass http://gtt:8080;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

## Plain HTTP on a LAN

Use this only on a network that you trust. On plain HTTP, anyone on the path between the browser and the server can
read passwords, session cookies and tokens ([ADR 0003](../decisions/0003-plain-http-allowed.md)).
Do not forward the port to the internet.

1. In `compose.yml`, remove the `proxy` service and the volumes `caddy-data` and `caddy-config`.
2. In the `gtt` service, remove `GTT_TRUSTED_PROXIES` and publish the port. To listen on one address only,
   write `'<lan-address>:8080:8080'`.

   ```yaml
       ports:
         - '8080:8080'
   ```

3. Set `GTT_PUBLIC_URL`, or leave it unset:
   - **People open the server by a host name**, such as `http://gtt.lan:8080`: set `GTT_PUBLIC_URL` to that exact
     address. Without it, the server refuses every write from a host name with `csrf.rejected`, because a host name
     could be a name that an attacker points at your server (DNS rebinding).
   - **People open it by its IP address only**, such as `http://192.168.1.20:8080`: you can leave it unset. Then the
     server accepts the address in the `Host` header when it is an IP address or `localhost`. It warns at start; on a
     LAN you can ignore that warning.

   With `GTT_PUBLIC_URL` set, only that address works for writes, not another name or the IP address.
4. Run `docker compose up -d` and open `http://<host>:8080`.

What changes:

- The web UI shows a banner on every page: passwords and tokens are sent in plain text.
- The desktop app shows the same warning at pairing, and asks you to confirm it once per server.
- The session cookie is `gtt_session`, without `Secure`, and the server sends no HSTS.
- A session on HTTP does not carry over to HTTPS. When you add TLS later, users log in again.

## Rate limits and replicas

The server limits requests. A refused request gets `429 rate_limited` with `Retry-After`.
Per client IP, every route allows 600 requests a minute (burst 300), and a login allows 20 attempts in 5 minutes.
A session cookie also has its own limit of 300 requests a minute (burst 120).
A failed login also slows the next attempts for that email, and a login never locks an account.
Setup and registration allow 10 requests in 15 minutes per IP. The exact rules are in
[cloud.md § Users](../architecture/cloud.md#users).

The limiter keeps its state in the memory of each server process. **The limits apply per replica.**
With N replicas, a client can make up to N times each limit, and a restart clears the counters.
The example runs one replica, which is right for most home servers.

The server also limits connections. `GTT_MAX_CONNECTIONS` (default 1024) is the most connections open at once. When
all are in use, a new connection waits until one closes. A client must send each request head within 10 s, and the
server closes an idle connection 10 s after its last answer. A request body that stops for 10 s, or a request that
takes more than 30 s, gets `408 request.timeout`. So a client that sends slowly on purpose cannot hold connections
open for long. On a small host, set `GTT_MAX_CONNECTIONS` lower: each open connection costs a little memory.
On `docker stop` (SIGTERM) or Ctrl-C, the server stops accepting connections and lets open requests finish for up to
10 s.

Password hashing has its own limit. One Argon2id hash uses 19 MiB of memory. `GTT_HASH_CONCURRENCY` says how many
hashes run at once. When all slots are taken, a login gets `429 auth.busy`, and the client tries again after one
second. On a small host, set it low: the peak memory for hashing is about `GTT_HASH_CONCURRENCY` times 19 MiB.

Replicas can start at the same time. They take a lock in Postgres, so one of them runs the migrations and the others wait.

## Backups

Back up **two things together**: the Postgres database and the `/data` volume.

Why together? From milestone M7, the save files live in `/data`, and the rows in the database point at them.
A database from one moment and a volume from another can disagree. A row can name a file that the volume does not
have, and then that save cannot be restored. The volume is still empty in M6: the devices, games and synced sessions
are rows in Postgres. Back up the volume anyway, so that your routine is right when it starts to matter.

Run the `docker compose` commands in `<checkout>/docker`. The volume name is the project name of the example
(`gtt-cloud`), then `_gtt-data`. Run `docker volume ls` to see yours. `<backup-dir>` must be an absolute path.
Make it private. The dump holds password hashes, session hashes and the audit log:

```sh
mkdir -m 700 <backup-dir>
```

### Make a backup

1. Stop `gtt`, so that the two copies match. `db` keeps running. The site is down until step 4.

   ```sh
   docker compose stop gtt
   ```

2. Dump the database. The command runs inside the `db` container and needs no password there.

   ```sh
   docker compose exec -T db pg_dump -U gtt -Fc gtt > <backup-dir>/gtt-$(date +%F).dump
   ```

3. Copy the volume. Any image with `tar` works. This one is on the host already (use the tag from your compose file).

   ```sh
   docker run --rm -v gtt-cloud_gtt-data:/data:ro -v <backup-dir>:/backup \
     --entrypoint tar postgres:17.12-bookworm \
     czf /backup/gtt-data-$(date +%F).tar.gz --numeric-owner -C /data .
   ```

4. Start `gtt` again:

   ```sh
   docker compose start gtt
   ```

Run these steps from cron or a systemd timer, and keep several generations. Copy `<backup-dir>` to another machine.
Keep a copy of `compose.yml`, `Caddyfile` and `secrets/` too.

### Restore on the same host

1. Stop `gtt`: `docker compose stop gtt`.
2. Make an empty database, and load the dump:

   ```sh
   docker compose exec -T db dropdb -U postgres --force gtt
   docker compose exec -T db createdb -U postgres -O gtt gtt
   docker compose exec -T db pg_restore -U gtt -d gtt --exit-on-error < <backup-dir>/gtt-<date>.dump
   ```

   The superuser `postgres` makes the database, because the role `gtt` may not. `gtt` loads the dump, so it owns
   every table, as after a first start.

3. Empty the volume, and unpack the copy that matches the dump:

   ```sh
   docker run --rm -v gtt-cloud_gtt-data:/data -v <backup-dir>:/backup:ro \
     --entrypoint sh postgres:17.12-bookworm \
     -c 'find /data -mindepth 1 -delete && tar xzf /backup/gtt-data-<date>.tar.gz --numeric-owner -C /data'
   ```

4. Start `gtt`: `docker compose start gtt`. Log in, and check your data.

### Restore on a new host

1. Do [Build the image](#build-the-image) and [First start](#first-start) up to step 4. New secrets are fine,
   because a dump holds no database password.
2. Start only the database, and wait until `docker compose ps` shows it `healthy`: `docker compose up -d db`.
3. Load the dump into the new, empty database. Do not run `dropdb` or `createdb`.

   ```sh
   docker compose exec -T db pg_restore -U gtt -d gtt --exit-on-error < <backup-dir>/gtt-<date>.dump
   ```

4. Run `docker compose create gtt`. It creates the volume with the right owner. Unpack the volume as in step 3 above.
5. Run `docker compose up -d`. The server prints no setup token, because the restored database has users.

**Test your restore** before you need it. Try it on another machine, or in a scratch project without the proxy
(`docker compose -p gtt-restore-test …`), and log in. A backup that you never restored is a guess.

## Upgrades

1. [Make a backup](#make-a-backup).
2. Get the new version in your checkout (`git pull`, or check out the tag).
3. Compare the example compose file with your copy, in case the new version changes it:

   ```sh
   git diff <old-version> <new-version> -- docker/compose.example.yml
   ```

4. Build the image, and restart:

   ```sh
   docker compose build
   docker compose up -d
   ```

   Compose recreates `gtt`, because its image changed.
5. Run `docker compose ps`. In `docker compose logs gtt`, look for `database migrations are up to date`.

The server runs its migrations at start, under a lock in Postgres. There are no down migrations.
To go back to an older version, restore the backup from step 1, and start the older image.

Keep the Postgres image in the 17 series. A newer major version cannot open the data of the older one.
To move to a new major version, dump the database and restore it into a new one.

### From an install where `gtt` is a superuser

Before [ADR 0042](../decisions/0042-m5-security-review-decisions.md), the example compose file made `gtt` the
database superuser. The server then warns at every start: `the database role is a superuser`. The init script does not
run on an existing database, so change the roles by hand:

1. Make a superuser for yourself, then take the rights away from `gtt`. `<new-password>` is a new hex password
   (`openssl rand -hex 32`).

   ```sh
   docker compose exec -T db psql -U gtt -d gtt -c "CREATE ROLE postgres LOGIN SUPERUSER PASSWORD '<new-password>'"
   docker compose exec -T db psql -U postgres -d gtt \
     -c "ALTER ROLE gtt NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS"
   ```

2. Put `<new-password>` in `secrets/postgres_password`. Copy the password of `gtt` (the one in `gtt_database_url`)
   into a new file `secrets/gtt_db_password`, and make it `0644`.
3. Compare your `compose.yml` with the example, and add the `gtt_db_password` secret and the `postgres-init` mount.
4. Run `docker compose up -d`. The warning is gone.

## Configuration reference

The server reads these environment variables. An invalid setting stops the server. The message names the variable
and never contains a secret.

| Variable                       | Default                    | `_FILE` | Meaning                                                              |
|--------------------------------|----------------------------|---------|----------------------------------------------------------------------|
| `GTT_BIND`                     | `0.0.0.0:8080`             | no      | IP address and port to listen on. The image sets it. The health check reads it too. |
| `GTT_DATABASE_URL`             | required                   | yes     | `postgres://user:password@host:5432/database`. The server uses no TLS to Postgres: keep the database on a private network. |
| `GTT_PUBLIC_URL`               | unset                      | no      | The public origin, `http` or `https`, with no path. For the CSRF check and the setup link. Required when people open the server by a host name. |
| `GTT_TRUSTED_PROXIES`          | empty                      | no      | IP addresses or CIDRs, separated by commas. A CIDR with host bits set (`10.0.0.1/8`) is refused. |
| `GTT_DB_MAX_CONNECTIONS`       | `10`                       | no      | Size of the connection pool. A whole number above 0.                 |
| `GTT_MAX_CONNECTIONS`          | `1024`                     | no      | HTTP connections open at once. A new one waits until one closes. A whole number above 0. |
| `GTT_HASH_CONCURRENCY`         | number of CPU threads      | no      | Password hashes that may run at once. A whole number above 0.        |
| `GTT_BOOTSTRAP_ADMIN_EMAIL`    | unset                      | no      | Email of the first admin. Needs the password too.                    |
| `GTT_BOOTSTRAP_ADMIN_USERNAME` | `admin`                    | no      | Username of the first admin. Needs the email and the password.       |
| `GTT_BOOTSTRAP_ADMIN_PASSWORD` | unset                      | yes     | Password of the first admin, 12 characters or more. Needs the email. |
| `GTT_DATA_DIR`                 | `/data` (set by the image) | no      | The data volume. The server does not read it before M7.              |
| `GTT_SGDB_API_KEY`             | unset                      | yes     | A SteamGridDB API key (1 to 128 ASCII letters and digits). Turns on the SGDB search for all users, so they can identify games without a key of their own. Each user may make 30 requests a minute, and the server makes at most 2 requests a second to SGDB with your key. Without it, the search answers `404 sgdb.disabled` and desktops use their own key. From M6. |
| `RUST_LOG`                     | `info`                     | no      | Log filter. The server logs JSON lines to stdout.                    |

Rules for all variables:

- An empty value counts as not set.
- A secret that you give both ways (`GTT_DATABASE_URL` and `GTT_DATABASE_URL_FILE`) is an error.
- The server removes one trailing newline (`\n` or `\r\n`) from the content of a `_FILE` file.
- Use the `_FILE` form. Plain environment variables show up in `docker inspect` and in process lists.

Later milestones add more settings, such as `GTT_DEFAULT_QUOTA_BYTES`.
The server does not read them yet.

## Troubleshooting

**Every write fails with `403 csrf.rejected`, and login does nothing.**
The `Origin` that the browser sends does not match the server's origin. Behind a proxy, set `GTT_PUBLIC_URL` to
the public `https` origin, as people type it. Check that the proxy passes the original `Host`
(nginx: `proxy_set_header Host $host;`). Without `GTT_PUBLIC_URL`, the server accepts writes only when the address is
an IP address or `localhost`: to open it by a host name, set `GTT_PUBLIC_URL` to that address. With
`GTT_PUBLIC_URL` set, open the server under that exact address.

**`gtt` is `unhealthy`, or restarts again and again.**
Read `docker compose logs gtt`. A bad setting stops the server with `Error: invalid configuration` and a
`Caused by` line that names the variable. When the database refuses connections at the start, the server tries again
every second for 30 s, then stops. A wrong password or a missing database stops it at once.
To run the check yourself, use `docker compose exec gtt /cloud-server healthcheck`. It prints one line when it fails.
`/healthz` answers `503` when Postgres does not answer: read `docker compose logs db`.
A common cause is a changed secret. The database keeps its old passwords ([First start](#first-start), step 2).
To change the password of `gtt`, run
`docker compose exec -T db psql -U postgres -c "ALTER ROLE gtt PASSWORD '<new>'"`, then put the same password in
`gtt_db_password` and inside `gtt_database_url`. For `postgres`, use `ALTER ROLE postgres` and `postgres_password`.

**`GTT_DATABASE_URL_FILE: cannot read /run/secrets/gtt_database_url: Permission denied`.**
The secret file is not readable by user 65532. Run `chmod 644 secrets/*`, and keep the folder `0700`.
The `db` container gives the same error for `postgres_password` and `gtt_db_password`.

**The log says `the database role is a superuser`.**
The server connects as a superuser. It works, but a superuser can read files and run programs on the database host,
and change every database there. Connect as a role that owns the database and is nothing more:
[From an install where `gtt` is a superuser](#from-an-install-where-gtt-is-a-superuser).

**`db` stops at the first start with `10-gtt-role.sh: /run/secrets/gtt_db_password is missing or empty`.**
Create `secrets/gtt_db_password` ([First start](#first-start), step 2). Then remove the half-made database with
`docker compose down -v`, which deletes the volumes, and start again. Do this only on a new install.

**A warning about `X-Forwarded-*` headers from an untrusted peer, or all users get `429` together.**
`GTT_TRUSTED_PROXIES` is missing or has the wrong address. Put the exact address of the proxy in it, with `/32`.
Find the address with `docker network inspect gtt-cloud_edge`.

**The web UI shows the "unencrypted" banner, but you use `https`.**
The server does not trust the proxy, or the proxy does not send `X-Forwarded-Proto`. Check `GTT_TRUSTED_PROXIES`
and the settings of the proxy above.

**The setup link does not work.**
It works once, and for 1 hour. While no user exists, run `docker compose restart gtt` to get a new one.
If the link shows only a path, put your address in front. If a user exists, use the login page.
