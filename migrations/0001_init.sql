-- MyNutritionPal initial schema. All timestamps are RFC 3339 UTC strings; dates are YYYY-MM-DD.

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Nutrient registry. Built-in rows are seeded by the application; custom rows may be added.
CREATE TABLE nutrients (
    key          TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    category     TEXT NOT NULL,
    unit         TEXT NOT NULL,
    daily_value  REAL,
    dv_reference TEXT,
    sort_order   INTEGER NOT NULL DEFAULT 1000,
    builtin      INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT NOT NULL
);

CREATE TABLE foods (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    brand            TEXT,
    description      TEXT,
    barcode          TEXT,
    kind             TEXT NOT NULL,           -- generic | branded | restaurant | homemade | recipe | other
    basis_amount     REAL NOT NULL,
    basis_unit       TEXT NOT NULL,           -- g | ml | serving
    density_g_per_ml REAL,
    confidence       TEXT NOT NULL,           -- verified | calculated | estimated
    assumptions      TEXT,
    notes            TEXT,
    version          INTEGER NOT NULL DEFAULT 1,
    archived_at      TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);
CREATE INDEX foods_name_idx ON foods (name COLLATE NOCASE);
CREATE INDEX foods_barcode_idx ON foods (barcode);

CREATE TABLE food_servings (
    id         TEXT PRIMARY KEY,
    food_id    TEXT NOT NULL REFERENCES foods (id) ON DELETE CASCADE,
    label      TEXT NOT NULL,
    mass_g     REAL,
    volume_ml  REAL,
    is_default INTEGER NOT NULL DEFAULT 0,
    position   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX food_servings_food_idx ON food_servings (food_id);

-- A missing row means "unknown"; a row with amount 0 means "known to be zero".
CREATE TABLE food_nutrients (
    food_id      TEXT NOT NULL REFERENCES foods (id) ON DELETE CASCADE,
    nutrient_key TEXT NOT NULL REFERENCES nutrients (key),
    amount       REAL,
    dv_percent   REAL,
    dv_reference TEXT,
    status       TEXT NOT NULL,              -- verified | calculated | estimated
    note         TEXT,
    PRIMARY KEY (food_id, nutrient_key),
    CHECK (amount IS NOT NULL OR dv_percent IS NOT NULL)
);

CREATE TABLE food_sources (
    id           TEXT PRIMARY KEY,
    food_id      TEXT NOT NULL REFERENCES foods (id) ON DELETE CASCADE,
    kind         TEXT NOT NULL,              -- label | manufacturer | restaurant | database | provider | recipe | calculation | estimate | user | other
    provider     TEXT,
    external_id  TEXT,
    citation     TEXT,
    url          TEXT,
    license      TEXT,
    retrieved_at TEXT,
    note         TEXT
);
CREATE INDEX food_sources_food_idx ON food_sources (food_id);
CREATE INDEX food_sources_external_idx ON food_sources (provider, external_id);

CREATE TABLE recipes (
    food_id         TEXT PRIMARY KEY REFERENCES foods (id) ON DELETE CASCADE,
    servings        REAL,
    cooked_weight_g REAL,
    instructions    TEXT
);

CREATE TABLE recipe_ingredients (
    id                 TEXT PRIMARY KEY,
    recipe_id          TEXT NOT NULL REFERENCES recipes (food_id) ON DELETE CASCADE,
    ingredient_food_id TEXT NOT NULL REFERENCES foods (id),
    quantity           REAL NOT NULL,
    unit               TEXT NOT NULL,
    serving_id         TEXT,
    fraction           REAL NOT NULL DEFAULT 1, -- share that ends up in the dish (e.g. frying oil absorbed)
    note               TEXT,
    position           INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX recipe_ingredients_recipe_idx ON recipe_ingredients (recipe_id);
CREATE INDEX recipe_ingredients_food_idx ON recipe_ingredients (ingredient_food_id);

CREATE TABLE saved_meals (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT,
    archived_at TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE saved_meal_items (
    id         TEXT PRIMARY KEY,
    meal_id    TEXT NOT NULL REFERENCES saved_meals (id) ON DELETE CASCADE,
    food_id    TEXT NOT NULL REFERENCES foods (id),
    quantity   REAL NOT NULL,
    unit       TEXT NOT NULL,
    serving_id TEXT,
    position   INTEGER NOT NULL DEFAULT 0
);

-- Diary entries keep a frozen snapshot of what was eaten.
CREATE TABLE diary_entries (
    id             TEXT PRIMARY KEY,
    entry_date     TEXT NOT NULL,
    meal           TEXT NOT NULL,
    consumed_at    TEXT,
    food_id        TEXT REFERENCES foods (id) ON DELETE SET NULL,
    food_version   INTEGER,
    food_name      TEXT NOT NULL,
    brand          TEXT,
    quantity       REAL NOT NULL,
    unit           TEXT NOT NULL,
    serving_label  TEXT,
    basis_factor   REAL NOT NULL,
    food_snapshot  TEXT NOT NULL,            -- JSON: per-basis nutrients and measures at logging time
    confidence     TEXT NOT NULL,
    notes          TEXT,
    created_by     TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);
CREATE INDEX diary_entries_date_idx ON diary_entries (entry_date);

CREATE TABLE diary_entry_nutrients (
    entry_id     TEXT NOT NULL REFERENCES diary_entries (id) ON DELETE CASCADE,
    nutrient_key TEXT NOT NULL,
    amount       REAL,
    dv_percent   REAL,
    status       TEXT NOT NULL,
    PRIMARY KEY (entry_id, nutrient_key)
);

-- Goals are append-only: a goal applies from effective_from until a later goal supersedes it.
CREATE TABLE goals (
    id               TEXT PRIMARY KEY,
    effective_from   TEXT NOT NULL,
    target_weight_kg REAL,
    note             TEXT,
    created_at       TEXT NOT NULL
);
CREATE INDEX goals_effective_idx ON goals (effective_from, created_at);

CREATE TABLE goal_targets (
    goal_id      TEXT NOT NULL REFERENCES goals (id) ON DELETE CASCADE,
    nutrient_key TEXT NOT NULL REFERENCES nutrients (key),
    target       REAL,
    min          REAL,
    max          REAL,
    PRIMARY KEY (goal_id, nutrient_key)
);

CREATE TABLE body_metrics (
    id           TEXT PRIMARY KEY,
    measured_on  TEXT NOT NULL,
    measured_at  TEXT,
    weight_kg    REAL,
    body_fat_pct REAL,
    waist_cm     REAL,
    note         TEXT,
    source       TEXT,
    created_at   TEXT NOT NULL
);
CREATE INDEX body_metrics_date_idx ON body_metrics (measured_on);

CREATE TABLE audit_log (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL,
    actor       TEXT NOT NULL,
    action      TEXT NOT NULL,
    entity      TEXT NOT NULL,
    entity_id   TEXT,
    details     TEXT
);
CREATE INDEX audit_log_entity_idx ON audit_log (entity, entity_id);

CREATE TABLE idempotency_keys (
    actor        TEXT NOT NULL,
    key          TEXT NOT NULL,
    operation    TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    response     TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    PRIMARY KEY (actor, key)
);

CREATE TABLE oauth_clients (
    client_id     TEXT PRIMARY KEY,
    client_name   TEXT NOT NULL,
    redirect_uris TEXT NOT NULL,             -- JSON array
    metadata_url  TEXT,
    created_at    TEXT NOT NULL,
    revoked_at    TEXT
);

-- Personal access tokens, OAuth access tokens and OAuth refresh tokens. Only hashes are stored.
CREATE TABLE api_tokens (
    id           TEXT PRIMARY KEY,
    kind         TEXT NOT NULL,              -- personal | oauth_access | oauth_refresh
    name         TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    prefix       TEXT NOT NULL,
    scopes       TEXT NOT NULL,              -- space-separated
    client_id    TEXT REFERENCES oauth_clients (client_id) ON DELETE CASCADE,
    grant_id     TEXT,
    resource     TEXT,
    created_at   TEXT NOT NULL,
    expires_at   TEXT,
    last_used_at TEXT,
    revoked_at   TEXT
);
CREATE INDEX api_tokens_grant_idx ON api_tokens (grant_id);

CREATE TABLE oauth_codes (
    code_hash      TEXT PRIMARY KEY,
    client_id      TEXT NOT NULL REFERENCES oauth_clients (client_id) ON DELETE CASCADE,
    redirect_uri   TEXT NOT NULL,
    code_challenge TEXT NOT NULL,
    scopes         TEXT NOT NULL,
    resource       TEXT,
    expires_at     TEXT NOT NULL,
    used_at        TEXT
);
