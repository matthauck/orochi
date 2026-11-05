Pre-review {{repo}}#{{pr.number}}: "{{pr.title}}" by @{{pr.author}} ({{pr.url}}).

The PR head ({{pr.head_sha}}) is checked out; the base is origin/{{pr.base_ref}}. Read the change with
`git diff origin/{{pr.base_ref}}...HEAD` and the surrounding code. Look for bugs, risky changes,
missing tests and unclear naming. Be specific: cite file and line.

When done, call the `draft_review` tool once with an overall summary and inline comments (use
`event: "comment"` unless something is clearly blocking). Do not modify files.
