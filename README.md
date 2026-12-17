# MyNutritionPal

MyNutritionPal is a self-hosted nutrition ledger that AI assistants use through MCP. There is no app to open. You tell
Claude, ChatGPT or any other MCP client what you ate. The assistant looks the food up, works out the portion and logs it.
Later it can answer questions such as "how much protein did I average this week?"

Your data stays in one SQLite file on your own server. The same data is also available through a plain REST API.

## What it does

- **Food library.** Custom foods hold full nutrition, brands, barcodes, servings (mass, volume or count) and density.
  Each food records its provenance: sources, confidence (`verified`, `calculated`, `estimated`) and assumptions.
- **Unknown is not zero.** A nutrient with no value is unknown. It is never treated as 0. When some entries lack a
  nutrient, its totals are marked as lower bounds and show how many entries have a value (for example, `3/5`).
- **Diary snapshots.** Each diary entry keeps a frozen copy of its nutrients. Editing or deleting a food later does not
  change history.
- **Recipes and saved meals.** Recipes support cooked yield, servings and partial ingredients (for example, 80 % of the
  frying oil is absorbed). Their nutrition is calculated deterministically.
- **Goals with history.** Goals can be set for calories, macros, any micronutrient and body weight. A new goal applies
  from its date and does not rewrite past days.
- **Analytics.** Today's calories against your goals, intake history over the last 24 hours, 7, 30 or 90 days or all
  time, and summaries for a day, a week, a month or any custom range. They include remaining amounts, adherence,
  rolling trends, the top sources of each nutrient and body-weight change.
- **External food databases (optional).** MyNutritionPal can search Open Food Facts, USDA FoodData Central and the Canadian
  Nutrient File. Imported foods keep their licence and citation. Text from these databases is treated as untrusted data.
- **Extensible nutrients.** The built-in registry covers energy, macros, fats, sugars, fibre, minerals and vitamins.
  You can define more, such as amino acids. Each value can hold an absolute amount, a %DV, or both. The DV reference it
  used (US FDA or Health Canada) is saved with it.
- **Import and export.** Data can be exported and imported as a full JSON document or as diary and body-metric CSV
  files. Every import shows a preview and needs confirmation before it is applied.
- **Safety.** Tokens have scopes and can be revoked. OAuth 2.1 uses PKCE and dynamic client registration. Destructive
  operations need confirmation. Writes accept idempotency keys, and every change is recorded in the audit log.

## Quick start (Docker Compose)

```sh
git clone https://github.com/ashwnn/mynutritionpal && cd mynutritionpal
cp .env.example .env        # set MYNUTRITIONPAL_PUBLIC_URL, MYNUTRITIONPAL_OWNER_PASSWORD, MYNUTRITIONPAL_TIMEZONE
docker network inspect apps >/dev/null 2>&1 || docker network create apps
mkdir -p data
sudo chown 10001 data
sudo chmod 700 data
docker compose up -d
```

The container is named `mynutritionpal`, joins the external `apps` network and stores its database in `./data` on the
host. The directory must be writable by container UID `10001`.

No host port is published, so the service is not directly reachable from localhost or the LAN. TLS is not included.
Point a reverse proxy or tunnel container on `apps` at `http://mynutritionpal:8080`. Set
`MYNUTRITIONPAL_PUBLIC_URL` to the public `https://` URL. The MCP endpoint is then available at `<public URL>/mcp`.

### Connect an assistant

- **Clients that support OAuth** (Claude, ChatGPT connectors, MCP Inspector): add `https://<your-domain>/mcp` as a remote
  MCP server. The client registers itself and opens a consent page. Choose the scopes to grant and enter the owner
  password. To allow delete actions, select the unchecked `delete` permission and keep the relevant write permission.
  If you already connected without `delete`, reconnect and approve it; existing tokens keep their original permissions.
- **Clients that use a static bearer token:** create a personal token and paste it into the client.

  ```sh
  docker compose exec mynutritionpal mynutritionpal token create --name "Claude Desktop" --scopes "read write"
  ```

  Configure the client to send `Authorization: Bearer nlp_…`.

To revoke access, run `mynutritionpal token revoke <id>` or call `DELETE /api/v1/admin/clients/{id}` for an OAuth client.

## Running without Docker

```sh
cargo build --release
MYNUTRITIONPAL_OWNER_PASSWORD='a long passphrase' ./target/release/mynutritionpal serve
./target/release/mynutritionpal token create --name cli --scopes admin
```

By default the server listens on `127.0.0.1:8080`. Put it behind a TLS reverse proxy before exposing it.

## Configuration

Every setting can be given as an environment variable or as a matching `--flag` (run `mynutritionpal --help`).

| Variable | Default | Purpose |
|---|---|---|
| `MYNUTRITIONPAL_DATABASE` | `data/mynutritionpal.db` | SQLite file |
| `MYNUTRITIONPAL_BIND` | `127.0.0.1:8080` | Advanced: socket address the process listens on when running outside Docker. The Docker image uses `0.0.0.0:8080` internally so other containers can reach it. |
| `MYNUTRITIONPAL_PUBLIC_URL` | `http://localhost:8080` | External URL, used for OAuth metadata and host checks |
| `MYNUTRITIONPAL_TIMEZONE` | `UTC` | IANA zone that decides what "today" means |
| `MYNUTRITIONPAL_DV_REFERENCE` | `us-fda-2016` | `us-fda-2016` or `ca-hc-2016` |
| `MYNUTRITIONPAL_PROVIDERS` | `off,usda,cnf` | Enabled food databases (empty disables all) |
| `MYNUTRITIONPAL_USDA_API_KEY` | – | Needed for USDA ([free key](https://fdc.nal.usda.gov/api-key-signup)) |
| `MYNUTRITIONPAL_CONTACT` | project URL | Contact included in the User-Agent sent to providers |
| `MYNUTRITIONPAL_OWNER_PASSWORD` | – | Approves OAuth clients. Without it, only personal tokens work |
| `MYNUTRITIONPAL_ALLOWED_HOSTS` | – | Extra comma-separated Host values accepted on `/mcp` |
| `MYNUTRITIONPAL_BACKUP_DIR` | `backups/` next to the database | Destination for API and CLI backups |
| `MYNUTRITIONPAL_LOG` | `info` | Log filter |

## Scopes

| Scope | Grants |
|---|---|
| `foods:read` / `foods:write` | Food library, recipes, saved meals, nutrient definitions |
| `diary:read` / `diary:write` | Diary entries and summaries |
| `goals:read` / `goals:write` | Goals |
| `body:read` / `body:write` | Body metrics |
| `delete` | Destructive operations (these also need confirmation) |
| `data:export` / `data:import` | Export and import |
| `admin` | Everything, including tokens, OAuth clients, backups and the audit log |

`read` and `write` are shorthand for all the `*:read` or `*:write` scopes.

## MCP

The `/mcp` endpoint uses Streamable HTTP. It negotiates protocol version `2025-11-25` and falls back to older versions
down to `2024-11-05`. It provides:

- **Tools** for the food library, external lookups, recipes, saved meals, the diary, goals, summaries, trends, body
  metrics and import/export. Most tools return structured output with schemas.
- **Agent Skills**, served as `skill://` resources:
  - `nutrition-tracking`: the main workflow for researching, logging and reviewing food.
  - `nutrition-calculation`: when the exact product isn't known, log calories and the nutrients you limit about 10 %
    above the best estimate, so a calorie goal reported as met really was met. Protein and fibre are not inflated.
  - `nutrition-presentation`: show meal cards, macro progress and trends using the client's native visuals when
    available, or use concise Markdown tables.
- **Other resources:** `mynutritionpal://nutrients`, `mynutritionpal://diary/today` and `mynutritionpal://goals/current`.
- **Progress tools:** `today_progress` shows today's goals and calorie intake. `intake_history` covers `24h`, `7d`,
  `30d`, `90d` or `all`.
- **Prompts:** `log-meal` and `review`.
- **Server instructions** that summarise the skill, for clients that do not load skills.

Destructive tools such as `delete_food`, `clear_diary_day` and `import_data` first return a preview and a short-lived
`confirmation_token`. They act only when called again with that token.

## REST API

The REST API is served under `/api/v1` and uses `Authorization: Bearer <token>`. It has the same features as the MCP
tools: `/foods`, `/recipes`, `/meals`, `/diary`, `/goals`, `/progress/today`, `/history/{24h|7d|30d|90d|all}`,
`/summary/{day|week|month}`, `/summary?from=&to=`,
`/trends/{metric}`, `/analytics/top-sources`, `/body-metrics`, `/export`, `/import` and `/admin/*`.

- Add an `Idempotency-Key` header to any write to make retries safe.
- Destructive calls return `409 confirmation_required` with a preview. Repeat the call with
  `X-Confirmation-Token: <token>` to carry it out.

See [docs/api.md](docs/api.md) for request examples.

## Operations

See [docs/operations.md](docs/operations.md) for backup, restore, upgrades and security notes.

## Development

```sh
cargo test           # unit and HTTP integration tests (REST, MCP, OAuth)
cargo clippy --all-targets
cargo fmt
```

## Licence and data sources

- Open Food Facts data is available under the [ODbL](https://opendatacommons.org/licenses/odbl/1-0/).
- USDA FoodData Central data is in the public domain (CC0).
- Canadian Nutrient File data is available under the
  [Open Government Licence – Canada](https://open.canada.ca/en/open-government-licence-canada).

MyNutritionPal saves the source and licence of every imported food.
