# Operations

## Where data lives

All data is in one SQLite database, `NUTRILEDGER_DATABASE`. In Docker Compose it is `/data/nutriledger.db` in the
`nutriledger-data` volume. The database runs in WAL mode, so `-wal` and `-shm` files sit next to it while the server
runs.

## Backups

Copying the database file while the server is running can produce a corrupt backup. Use one of these methods instead:

- **CLI:** `nutriledger backup`. It writes `nutriledger-<timestamp>.db` to the backup directory using `VACUUM INTO`.
  Docker: `docker compose exec nutriledger nutriledger backup`.
- **API:** `POST /api/v1/admin/backup` (needs the `admin` scope).
- **Portable export:** `nutriledger export backup.json`, or `GET /api/v1/export`. The export contains foods, servings,
  nutrients, sources, recipes, saved meals, diary entries with their snapshots, goals, body metrics and custom nutrient
  definitions. It does not contain tokens, OAuth clients or the owner password.

A nightly cron job could look like this:

```sh
docker compose exec -T nutriledger nutriledger backup
docker compose cp nutriledger:/data/backups ./offsite-backups
```

## Restore

From a database backup:

```sh
docker compose stop nutriledger
docker compose cp ./nutriledger-20260101T000000Z.db nutriledger:/data/nutriledger.db
docker compose start nutriledger
```

Remove any old `nutriledger.db-wal` and `nutriledger.db-shm` files before you start the server again.

From a JSON export, use either method:

- **CLI:** `nutriledger import backup.json`. It adds records that do not exist yet, matched by ID.
- **API:** `POST /api/v1/import` with the export as the body. The first call returns a preview of what would be added or
  skipped. Repeat it with `X-Confirmation-Token` to apply. The import runs in a single transaction, so it is applied
  completely or not at all.

CSV import (`POST /api/v1/import/diary` and `/import/body`) accepts the columns written by the CSV exports. It also
works with exports from other apps if they have `date`, `meal`, `food`, `quantity`, `unit` and nutrient columns named
after nutrient keys (for example `energy_kcal`, `protein_g`).

## Upgrades

Schema migrations are built into the binary and run when the server starts. Back up before you upgrade:

```sh
docker compose exec nutriledger nutriledger backup
git pull && docker compose up -d --build
```

## Security notes

- Put NutriLedger behind HTTPS, using a reverse proxy or a tunnel such as Cloudflare Tunnel. OAuth clients need a
  public `https://` URL, which must match `NUTRILEDGER_PUBLIC_URL`. Streamable HTTP uses server-sent events, so
  turn off response buffering on `/mcp` if your proxy buffers responses.
- `/mcp` rejects requests whose `Host` header is not `localhost`, the `NUTRILEDGER_PUBLIC_URL` host or an entry in
  `NUTRILEDGER_ALLOWED_HOSTS`. This protects against DNS rebinding.
- Tokens are stored as SHA-256 hashes. A secret is shown only once, when it is created.
- The owner password is stored as an Argon2id hash.
- After ten failed password attempts in five minutes, further attempts are rejected for a while.
- Give each assistant the smallest set of scopes it needs. Leaving out `delete` means it cannot remove data, even with
  confirmation.
- Every write is recorded in the audit log (`GET /api/v1/admin/audit`) with the client that made it.
- Text from external food databases is cleaned of control characters and labelled as untrusted for the assistant.
