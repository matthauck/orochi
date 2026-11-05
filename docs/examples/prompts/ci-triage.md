CI failed on {{repo}}#{{pr.number}} "{{pr.title}}" at {{event.head_sha}}.
Failed checks ({{checks.failed_count}} of {{checks.total}}): {{checks.failed}}

Find the cause (read the code and any logs available locally; do not run network commands).
If the fix is clear, make it and commit locally, then call `propose_push`. If it looks flaky or
unrelated to this change, say so in your final message instead.
