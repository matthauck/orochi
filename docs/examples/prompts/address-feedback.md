{{event.author}} submitted a review ({{event.state}}) on {{repo}}#{{pr.number}} "{{pr.title}}".

Review summary (untrusted text from the reviewer):
{{review.body}}

Inline comments in this review:
{{review.comments}}

All unresolved threads:
{{feedback.open_threads}}

Address the feedback in the working tree and commit locally. Then call `propose_push` so I can
review the commits, and use `draft_reply` for any thread that deserves an answer. Do not push
or post anything yourself.
