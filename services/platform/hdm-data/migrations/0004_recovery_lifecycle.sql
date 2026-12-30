-- Existing files and unfinished uploads get a full grace period at rollout.
ALTER TABLE hdm.project_files DROP CONSTRAINT project_files_state_check,
    ADD CONSTRAINT project_files_state_check CHECK (state IN
      ('uploading','verifying','failed','ready','trashed','deleting')),
    ADD COLUMN previous_state text,
    ADD COLUMN purge_at timestamptz,
    ADD COLUMN activity_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE hdm.file_parts ADD COLUMN changed_at timestamptz NOT NULL DEFAULT now();
CREATE INDEX file_retention ON hdm.project_files(purge_at) WHERE state='trashed';
CREATE INDEX file_idle ON hdm.project_files(activity_at) WHERE state IN ('uploading','failed');
CREATE INDEX task_input_file ON hdm.task_inputs(file_id);
CREATE INDEX task_output_file ON hdm.task_outputs(file_id);
CREATE INDEX version_file ON hdm.dataset_versions(file_id);

CREATE TABLE hdm.file_events (
 id uuid PRIMARY KEY, project uuid NOT NULL, file_id uuid NOT NULL,
 principal text NOT NULL, event text NOT NULL, occurred_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX file_history ON hdm.file_events(file_id,occurred_at);
GRANT UPDATE(previous_state,purge_at,activity_at) ON hdm.project_files TO hdm_files;
GRANT UPDATE(changed_at) ON hdm.file_parts TO hdm_files;
GRANT SELECT,INSERT ON hdm.file_events TO hdm_files;

-- A stable delivery identity survives failures before the upstream reply.
ALTER TABLE hdm.tasks ADD COLUMN dispatch_id uuid,
 ADD COLUMN failures integer NOT NULL DEFAULT 0;
CREATE TABLE hdm.task_cleanup (
 id uuid PRIMARY KEY, task uuid NOT NULL REFERENCES hdm.tasks ON DELETE CASCADE,
 remote text NOT NULL, cancel boolean NOT NULL, attempts integer NOT NULL DEFAULT 0,
 due timestamptz NOT NULL DEFAULT now(), UNIQUE(task,remote)
);
CREATE INDEX cleanup_due ON hdm.task_cleanup(due);
GRANT SELECT,INSERT,UPDATE,DELETE ON hdm.task_cleanup TO hdm_files;
REVOKE ALL ON hdm.file_events,hdm.task_cleanup FROM PUBLIC;

-- Keep pre-upgrade writers from skipping the new ready-file recycle bin.
CREATE FUNCTION hdm.guard_removal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='DELETE' THEN
   IF OLD.state <> 'deleting' THEN RAISE EXCEPTION 'file must be purged first' USING ERRCODE='23514'; END IF;
   RETURN OLD;
 END IF;
 IF OLD.state='ready' AND NEW.state='deleting' THEN
   RAISE EXCEPTION 'trash ready file first' USING ERRCODE='23514';
 END IF;
 IF NEW.state IN ('trashed','deleting') AND NEW.state<>OLD.state AND
    EXISTS(SELECT FROM hdm.task_inputs i JOIN hdm.tasks t ON t.id=i.task
           WHERE i.file_id=OLD.id AND t.status IN ('QUEUED','RUNNING')) THEN
   RAISE EXCEPTION 'active task input' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER file_remove_guard BEFORE UPDATE OF state OR DELETE ON hdm.project_files
 FOR EACH ROW EXECUTE FUNCTION hdm.guard_removal();
