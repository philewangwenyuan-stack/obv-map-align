UPDATE hdm.tasks
SET status = 'RUNNING',
    dispatch_id = coalesce(dispatch_id, gen_random_uuid()),
    attempt = attempt + 1,
    stage = 'dispatch',
    lease = $2,
    lease_until = clock_timestamp() + interval '30 seconds',
    error_code = NULL
WHERE id = $1
RETURNING id, principal, lease, remote, spec::text AS spec, attempt, dispatch_id, failures
