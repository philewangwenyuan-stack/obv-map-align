CREATE TABLE hdm.projects (
    id uuid PRIMARY KEY,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 120),
    creator text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX projects_creator ON hdm.projects (creator);

CREATE TABLE hdm.members (
    project uuid REFERENCES hdm.projects ON DELETE CASCADE,
    principal text NOT NULL CHECK (length(principal) BETWEEN 1 AND 160),
    role text NOT NULL CHECK (role IN ('owner','editor','viewer')),
    PRIMARY KEY(project,principal)
);
CREATE UNIQUE INDEX project_owner ON hdm.members(project) WHERE role='owner';
CREATE INDEX membership ON hdm.members(principal,project);

-- Legacy single-object files keep their own ACL and storage layout.
CREATE TABLE hdm.project_files (
    id uuid PRIMARY KEY,
    project uuid NOT NULL REFERENCES hdm.projects,
    uploader text NOT NULL,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 255),
    bucket text NOT NULL,
    size_bytes bigint NOT NULL CHECK (size_bytes BETWEEN 1 AND 68719476736),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    state text NOT NULL DEFAULT 'uploading'
        CHECK (state IN ('uploading','verifying','ready','failed','deleting')),
    created_at timestamptz NOT NULL DEFAULT now(),
    retry_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX project_directory ON hdm.project_files(project,created_at DESC);
CREATE INDEX file_work ON hdm.project_files(retry_at)
    WHERE state IN ('verifying','deleting');

CREATE TABLE hdm.file_parts (
    file_id uuid REFERENCES hdm.project_files ON DELETE CASCADE,
    part_no integer NOT NULL CHECK (part_no BETWEEN 1 AND 8192),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    confirmed boolean NOT NULL DEFAULT false,
    PRIMARY KEY(file_id,part_no)
);

REVOKE ALL ON hdm.projects,hdm.members,hdm.project_files,hdm.file_parts FROM PUBLIC;
GRANT SELECT,INSERT,DELETE ON hdm.projects,hdm.members,hdm.project_files,hdm.file_parts TO hdm_files;
GRANT UPDATE(role) ON hdm.members TO hdm_files;
GRANT UPDATE(state,retry_at) ON hdm.project_files TO hdm_files;
GRANT UPDATE(confirmed) ON hdm.file_parts TO hdm_files;
-- Project row locks serialize capacity checks and membership changes.
GRANT UPDATE(name) ON hdm.projects TO hdm_files;
