-- Append immutable dataset versions. File IDs and digests remain as provenance
-- after explicit file deletion. Readers must verify the live project and state.
CREATE TABLE hdm.datasets (
 id uuid PRIMARY KEY, project uuid NOT NULL REFERENCES hdm.projects ON DELETE CASCADE,
 name text NOT NULL, kind text NOT NULL, frame text NOT NULL, unit text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT now(), UNIQUE(project,name)
);
CREATE TABLE hdm.dataset_versions (
 id uuid PRIMARY KEY, dataset uuid NOT NULL REFERENCES hdm.datasets ON DELETE CASCADE,
 revision integer NOT NULL, file_id uuid NOT NULL, sha256 text NOT NULL,
 author text NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
 UNIQUE(dataset,revision), UNIQUE(dataset,file_id)
);
-- The queued task itself is the transactional outbox. Claim and lease changes
-- commit together. Remote is the last acknowledged upstream checkpoint.
CREATE TABLE hdm.tasks (
 id uuid PRIMARY KEY, project uuid NOT NULL REFERENCES hdm.projects ON DELETE CASCADE,
 principal text NOT NULL, idem text NOT NULL, spec jsonb NOT NULL,
 priority smallint NOT NULL CHECK(priority BETWEEN 0 AND 9),
 status text NOT NULL DEFAULT 'QUEUED' CHECK(status IN ('QUEUED','RUNNING','SUCCEEDED','CANCELLED','FAILED')),
 attempt integer NOT NULL DEFAULT 0, lease uuid, lease_until timestamptz,
 due timestamptz NOT NULL DEFAULT now(), remote text, cancelled boolean NOT NULL DEFAULT false,
 progress integer NOT NULL DEFAULT 0, stage text NOT NULL DEFAULT 'queued',
 error_code integer, quality text, result jsonb,
 created_at timestamptz NOT NULL DEFAULT now(), finished_at timestamptz,
 UNIQUE(project,principal,idem)
);
CREATE INDEX task_queue ON hdm.tasks(priority DESC,due) WHERE status IN ('QUEUED','RUNNING');
CREATE INDEX task_listing ON hdm.tasks(principal,created_at DESC);
CREATE TABLE hdm.task_attempts (
 task uuid REFERENCES hdm.tasks ON DELETE CASCADE, attempt integer NOT NULL,
 started_at timestamptz NOT NULL DEFAULT now(), ended_at timestamptz,
 outcome text, PRIMARY KEY(task,attempt)
);
CREATE TABLE hdm.task_events (
 id uuid PRIMARY KEY, task uuid NOT NULL REFERENCES hdm.tasks ON DELETE CASCADE,
 event text NOT NULL, occurred_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX task_history ON hdm.task_events(task,occurred_at);
CREATE TABLE hdm.task_inputs (
 task uuid REFERENCES hdm.tasks ON DELETE CASCADE, name text NOT NULL,
 file_id uuid NOT NULL, sha256 text NOT NULL, PRIMARY KEY(task,name)
);
CREATE TABLE hdm.task_outputs (
 task uuid REFERENCES hdm.tasks ON DELETE CASCADE, name text NOT NULL,
 file_id uuid NOT NULL, sha256 text NOT NULL, PRIMARY KEY(task,name)
);
REVOKE ALL ON hdm.datasets,hdm.dataset_versions,hdm.tasks,hdm.task_attempts,hdm.task_events,hdm.task_inputs,hdm.task_outputs FROM PUBLIC;
GRANT SELECT,INSERT ON hdm.datasets,hdm.dataset_versions,hdm.tasks,hdm.task_attempts,hdm.task_events,hdm.task_inputs,hdm.task_outputs TO hdm_files;
GRANT UPDATE ON hdm.tasks,hdm.task_attempts TO hdm_files;
