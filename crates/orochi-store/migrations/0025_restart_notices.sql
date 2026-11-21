-- Tag the restart messages orochi sent agents before user_message entries carried a `notice`
-- (by the daemon's fixed wording, unchanged since it was introduced), so clients show them as
-- one line too. Most specific first: a continue that also lists stopped work.
UPDATE transcript SET kind = json_set(kind, '$.notice', 'restart_stopped_work')
  WHERE json_valid(kind) AND json_extract(kind, '$.type') = 'user_message'
    AND json_extract(kind, '$.notice') IS NULL
    AND (json_extract(kind, '$.text') LIKE 'The orochi daemon restarted, which stopped these subagents%'
      OR (json_extract(kind, '$.text') LIKE 'The orochi daemon restarted while you were working%'
          AND instr(json_extract(kind, '$.text'), 'The restart also stopped these subagents') > 0));
UPDATE transcript SET kind = json_set(kind, '$.notice', 'restarted')
  WHERE json_valid(kind) AND json_extract(kind, '$.type') = 'user_message'
    AND json_extract(kind, '$.notice') IS NULL
    AND (json_extract(kind, '$.text') LIKE 'The orochi daemon restarted while you were working%'
      OR json_extract(kind, '$.text') LIKE 'orochi restarted as planned.%');
UPDATE transcript SET kind = json_set(kind, '$.notice', 'restart_pending')
  WHERE json_valid(kind) AND json_extract(kind, '$.type') = 'user_message'
    AND json_extract(kind, '$.notice') IS NULL
    AND json_extract(kind, '$.text') LIKE 'orochi is about to restart, which will kill%';
UPDATE transcript SET kind = json_set(kind, '$.notice', 'restart_cancelled')
  WHERE json_valid(kind) AND json_extract(kind, '$.type') = 'user_message'
    AND json_extract(kind, '$.notice') IS NULL
    AND json_extract(kind, '$.text') LIKE 'The pending orochi restart was cancelled.%';
-- A clean restart resuming a turn is routine: info, not a warning.
UPDATE transcript SET kind = json_set(kind, '$.level', 'info')
  WHERE json_valid(kind) AND json_extract(kind, '$.type') = 'system'
    AND json_extract(kind, '$.level') = 'warning'
    AND json_extract(kind, '$.text') = 'daemon restarted while a turn was in progress; resuming the turn';
