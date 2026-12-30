-- Compare only the current list page. Malformed keys must not fail a UUID cast.
WITH listed AS (
    SELECT key, CASE WHEN split_part(key,'/',3) ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                     THEN split_part(key,'/',3)::uuid END AS file_id
    FROM unnest($1::text[]) AS page(key)
)
SELECT l.key FROM listed l
WHERE NOT EXISTS (
    SELECT FROM hdm.project_files f JOIN hdm.file_parts p ON p.file_id=f.id
    WHERE f.id=l.file_id AND f.bucket=$2
      AND l.key='files/projects/'||f.id||'/'||p.part_no
)
