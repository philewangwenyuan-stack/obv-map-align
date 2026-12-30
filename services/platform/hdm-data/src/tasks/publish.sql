-- Fence publication after every file has been checked. Zero rows rolls back
-- the output references together with the state and outbox transition.
UPDATE hdm.tasks
SET status = $2,
    stage = lower($2),
    dispatch_id = CASE WHEN $6 THEN NULL ELSE dispatch_id END,
    failures = failures + CASE WHEN $2 = 'QUEUED' THEN 1 ELSE 0 END,
    lease = NULL,
    lease_until = NULL,
    progress = CASE WHEN $2 = 'SUCCEEDED' THEN 100 ELSE progress END,
    due = now() + interval '4 seconds',
    finished_at = CASE WHEN $2 = 'QUEUED' THEN NULL ELSE now() END,
    result = $3::jsonb,
    quality = $4,
    error_code = $5,
    remote = CASE WHEN $6 THEN NULL ELSE remote END
WHERE id = $1 AND lease = $7 AND lease_until > clock_timestamp()
