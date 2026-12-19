-- Global DB schema: secrets and machine-local runtime state only.
-- Declarative config lives in isomorphic files under the global data dir and `<workspace>/.litecode/`.

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS provider_credentials (
    provider_id TEXT PRIMARY KEY,
    api_key     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_trust (
    workspace_hash TEXT NOT NULL,
    app_id         TEXT NOT NULL,
    def_hash       TEXT NOT NULL,
    PRIMARY KEY (workspace_hash, app_id)
);

CREATE TABLE IF NOT EXISTS app_ports (
    workspace_hash TEXT NOT NULL,
    app_id         TEXT NOT NULL,
    port           INTEGER NOT NULL,
    PRIMARY KEY (workspace_hash, app_id)
);
