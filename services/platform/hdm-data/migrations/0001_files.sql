-- The deployment creates the private schema and roles before running SQLx.
CREATE TABLE hdm.files (
    id uuid PRIMARY KEY,
    owner_id text NOT NULL CHECK (length(owner_id) BETWEEN 1 AND 160),
    bucket text NOT NULL,
    object_key text NOT NULL,
    size_bytes bigint NOT NULL CHECK (size_bytes > 0),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    state text NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','ready','deleting')),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (bucket, object_key)
);
CREATE INDEX files_by_owner ON hdm.files (owner_id, created_at DESC);
CREATE INDEX unfinished ON hdm.files (created_at) WHERE state <> 'ready';
REVOKE ALL ON hdm.files FROM PUBLIC;
GRANT SELECT, INSERT, UPDATE(state), DELETE ON hdm.files TO hdm_files;
