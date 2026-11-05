use crate::*;
use orch_core::*;
use serde_json::json;
use std::collections::HashSet;

async fn setup() -> (Store, Repo) {
    let s = Store::open_in_memory().await.unwrap();
    let repo = mk_repo(&s, "a", "git@x:o/a.git").await;
    (s, repo)
}

async fn mk_repo(s: &Store, name: &str, url: &str) -> Repo {
    let repo = Repo {
        id: RepoId::new(),
        name: name.into(),
        full_name: Some(format!("o/{name}")),
        root_path: format!("/r/{name}").into(),
        bare_path: format!("/r/{name}/.bare").into(),
        remote_url: url.into(),
        default_branch: "main".into(),
        forge_id: None,
        pool_size: 3,
        created_at: now(),
    };
    s.insert_repo(&repo).await.unwrap();
    repo
}

async fn mk_slots(s: &Store, repo: &Repo, n: usize) -> Vec<Slot> {
    let mut v = vec![];
    for i in 0..n {
        let slot = Slot {
            id: SlotId::new(),
            repo_id: repo.id.clone(),
            name: format!("{i:02}"),
            path: format!("/r/wt/{i:02}").into(),
            state: SlotState::Free,
            leased_task: None,
            last_reset: None,
        };
        s.insert_slot(&slot).await.unwrap();
        v.push(slot);
    }
    v
}

async fn mk_task(s: &Store, repo: &Repo, title: &str) -> Task {
    s.create_task(&NewTask::new(repo.id.clone(), title, TaskKind::Work))
        .await
        .unwrap()
}

#[tokio::test]
async fn repos_crud_and_conflict() {
    let (s, repo) = setup().await;
    assert_eq!(s.get_repo(&repo.id).await.unwrap(), repo);
    assert_eq!(s.list_repos().await.unwrap().len(), 1);
    assert!(s
        .find_repo_by_remote("git@x:o/a.git")
        .await
        .unwrap()
        .is_some());
    let dup = Repo {
        id: RepoId::new(),
        ..repo.clone()
    };
    assert!(matches!(
        s.insert_repo(&dup).await,
        Err(StoreError::Conflict(_))
    ));
    s.set_repo_pool_size(&repo.id, 5).await.unwrap();
    assert_eq!(s.get_repo(&repo.id).await.unwrap().pool_size, 5);
    assert!(matches!(
        s.get_repo(&RepoId::new()).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn slot_lease_release_and_dirty() {
    let (s, repo) = setup().await;
    mk_slots(&s, &repo, 2).await;
    let (t1, t2, t3) = (
        mk_task(&s, &repo, "1").await,
        mk_task(&s, &repo, "2").await,
        mk_task(&s, &repo, "3").await,
    );
    let a = s.lease_free_slot(&repo.id, &t1.id).await.unwrap().unwrap();
    assert_eq!(a.name, "00");
    assert_eq!(a.state, SlotState::Leased);
    assert_eq!(a.leased_task, Some(t1.id.clone()));
    let b = s.lease_free_slot(&repo.id, &t2.id).await.unwrap().unwrap();
    assert_eq!(b.name, "01");
    assert!(s.lease_free_slot(&repo.id, &t3.id).await.unwrap().is_none());
    assert_eq!(s.slot_for_task(&t1.id).await.unwrap().unwrap().id, a.id);

    // Release dirty, then it is only leasable via the dirty path.
    let r = s.release_slot(&a.id, false).await.unwrap();
    assert_eq!(r.state, SlotState::Dirty);
    assert!(r.leased_task.is_none());
    assert!(s.lease_free_slot(&repo.id, &t3.id).await.unwrap().is_none());
    let d = s
        .lease_oldest_dirty_slot(&repo.id, &t3.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(d.id, a.id);

    // Release clean.
    let f = s.release_slot(&b.id, true).await.unwrap();
    assert_eq!(f.state, SlotState::Free);
    assert!(f.last_reset.is_some());
    s.mark_slot_dirty(&b.id).await.unwrap();
    assert_eq!(s.get_slot(&b.id).await.unwrap().state, SlotState::Dirty);
    assert_eq!(s.list_slots(&repo.id).await.unwrap().len(), 2);
}

async fn contention(s: Store) {
    let repo = mk_repo(&s, "c", "git@x:o/c.git").await;
    mk_slots(&s, &repo, 3).await;
    let mut tasks = vec![];
    for i in 0..10 {
        tasks.push(mk_task(&s, &repo, &format!("t{i}")).await);
    }
    let mut hs = vec![];
    for t in tasks {
        let s = s.clone();
        let rid = repo.id.clone();
        hs.push(tokio::spawn(async move {
            s.lease_free_slot(&rid, &t.id).await.unwrap()
        }));
    }
    let mut got = vec![];
    for h in hs {
        if let Some(slot) = h.await.unwrap() {
            got.push(slot.id);
        }
    }
    assert_eq!(got.len(), 3, "exactly pool_size leases succeed");
    assert_eq!(got.iter().collect::<HashSet<_>>().len(), 3, "all distinct");
}

#[tokio::test]
async fn slot_lease_contention_in_memory() {
    contention(Store::open_in_memory().await.unwrap()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slot_lease_contention_file_db_wal() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(&dir.path().join("sub/orch.db")).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    contention(s.clone()).await;
    // Reopen: migrations are idempotent and data persists.
    drop(s);
    let s2 = Store::open(&dir.path().join("sub/orch.db")).await.unwrap();
    assert_eq!(s2.list_repos().await.unwrap().len(), 1);
}

#[tokio::test]
async fn task_create_patch_list() {
    let (s, repo) = setup().await;
    let slots = mk_slots(&s, &repo, 1).await;
    let t = mk_task(&s, &repo, "fix").await;
    assert_eq!(t.kind, TaskKind::Work);
    assert!(t.slot_id.is_none() && t.done_at.is_none());

    let t2 = s
        .update_task(
            &t.id,
            &TaskPatch {
                slot_id: Some(Some(slots[0].id.clone())),
                branch: Some(Some("me/fix".into())),
                base_commit: Some(Some("abc123".into())),
                seen_turn: Some(Some(2)),
                pr_number: Some(Some(42)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t2.slot_id, Some(slots[0].id.clone()));
    assert_eq!(t2.branch.as_deref(), Some("me/fix"));
    assert_eq!(t2.base_commit.as_deref(), Some("abc123"));
    assert_eq!((t2.seen_turn, t2.pr_number), (Some(2), Some(42)));
    assert!(t2.updated_at >= t.updated_at);

    // Unset one field, leave others.
    let t3 = s
        .update_task(
            &t.id,
            &TaskPatch {
                branch: Some(None),
                title: Some("renamed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(t3.branch.is_none());
    assert_eq!(t3.base_commit.as_deref(), Some("abc123"));
    assert_eq!(t3.title, "renamed");

    let other = mk_task(&s, &repo, "other").await;
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.repo_name.as_deref(), Some("a"));
    assert_eq!(v.slot_name.as_deref(), Some("00"));

    // done hides from default list.
    s.update_task(
        &other.id,
        &TaskPatch {
            done_at: Some(Some(now())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let def = s.list_task_views(&TaskFilter::default()).await.unwrap();
    assert_eq!(def.len(), 1);
    let all = s
        .list_task_views(&TaskFilter {
            include_done: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all.iter().find(|v| v.task.id == other.id).unwrap().turn,
        Turn::Nobody
    );
    assert!(matches!(
        s.get_task(&TaskId::new()).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        s.update_task(&TaskId::new(), &TaskPatch::default()).await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn sessions_state_usage_and_active() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    let t_done = mk_task(&s, &repo, "d").await;
    let sess = s.create_session(&t.id, "claude").await.unwrap();
    assert_eq!(sess.state, AgentState::Idle);
    let sess_done = s.create_session(&t_done.id, "claude").await.unwrap();
    s.set_harness_session_id(&sess.id, "h-123").await.unwrap();
    let r = s
        .update_session_state(&sess.id, AgentState::Running)
        .await
        .unwrap();
    assert_eq!(r.state, AgentState::Running);
    assert_eq!(r.harness_session_id.as_deref(), Some("h-123"));

    let u = Usage {
        input_tokens: 10,
        output_tokens: 5,
        cache_read_tokens: 3,
        cache_creation_tokens: 1,
        cost_usd: 0.25,
    };
    s.add_session_usage(&sess.id, &u).await.unwrap();
    let after = s.add_session_usage(&sess.id, &u).await.unwrap();
    assert_eq!(after.usage.input_tokens, 20);
    assert_eq!(after.usage.cache_read_tokens, 6);
    assert!((after.usage.cost_usd - 0.5).abs() < 1e-9);
    s.add_session_usage(&sess_done.id, &u).await.unwrap();

    // Active = not stopped & task not done.
    assert_eq!(s.list_active_sessions().await.unwrap().len(), 2);
    s.update_task(
        &t_done.id,
        &TaskPatch {
            done_at: Some(Some(now())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let act = s.list_active_sessions().await.unwrap();
    assert_eq!(act.len(), 1);
    assert_eq!(act[0].id, sess.id);
    let stopped = s
        .update_session_state(&sess.id, AgentState::Stopped)
        .await
        .unwrap();
    assert!(stopped.ended_at.is_some());
    assert!(s.list_active_sessions().await.unwrap().is_empty());
    assert_eq!(
        s.latest_session_for_task(&t.id).await.unwrap().unwrap().id,
        sess.id
    );

    // Daily totals: 2 sessions, 3 uses.
    let rep = s.usage_report(30).await.unwrap();
    assert_eq!(rep.days.len(), 1);
    assert_eq!(rep.days[0].sessions, 2);
    assert_eq!(rep.days[0].input_tokens, 30);
    assert_eq!(rep.total.output_tokens, 15);
    assert!((rep.total.cost_usd - 0.75).abs() < 1e-9);
    assert_eq!(rep.days[0].date.len(), 10);
}

#[tokio::test]
async fn turns_record_and_list() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    assert_eq!(s.next_turn_number(&t.id).await.unwrap(), 1);
    for n in 1..=2u32 {
        s.record_turn(&TurnRecord {
            n,
            task_id: t.id.clone(),
            session_id: None,
            snapshot_ref: Some(format!("sha{n}")),
            summary: Some(format!("turn {n}")),
            files_touched: vec!["src/a.rs".into(), format!("b{n}.rs")],
            usage: Usage {
                input_tokens: n as u64,
                ..Default::default()
            },
            created_at: now(),
        })
        .await
        .unwrap();
    }
    assert_eq!(s.next_turn_number(&t.id).await.unwrap(), 3);
    let ts = s.list_turns(&t.id).await.unwrap();
    assert_eq!(ts.len(), 2);
    assert_eq!(ts[1].files_touched, vec!["src/a.rs", "b2.rs"]);
    assert_eq!(ts[1].snapshot_ref.as_deref(), Some("sha2"));
    assert_eq!(s.latest_turn(&t.id).await.unwrap().unwrap().n, 2);
    assert!(s.get_turn(&t.id, 9).await.unwrap().is_none());
    assert_eq!(s.get_task_view(&t.id).await.unwrap().turn_count, 2);
}

#[tokio::test]
async fn transcript_append_upsert_list() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    let t2 = mk_task(&s, &repo, "t2").await;
    let e1 = s
        .append_transcript(
            &t.id,
            None,
            TranscriptKind::UserMessage {
                text: "hi".into(),
                queued: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(e1.seq, 1);
    let partial = |text: &str, p: bool| TranscriptKind::AssistantText {
        message_id: "m1".into(),
        text: text.into(),
        partial: p,
    };
    let mut e2 = s
        .append_transcript(&t.id, None, partial("he", true))
        .await
        .unwrap();
    assert_eq!(e2.seq, 2);
    // seq is per task
    assert_eq!(
        s.append_transcript(&t2.id, None, partial("x", false))
            .await
            .unwrap()
            .seq,
        1
    );
    // Streaming growth: same seq replaced.
    let found = s.find_assistant_entry(&t.id, "m1").await.unwrap().unwrap();
    assert_eq!(found.seq, 2);
    e2.kind = partial("hello wor", true);
    s.upsert_transcript(&e2).await.unwrap();
    e2.kind = partial("hello world", false);
    s.upsert_transcript(&e2).await.unwrap();
    let all = s.list_transcript(&t.id, 0, None).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1], e2);
    // Upsert at a fresh seq also works, and append continues after it.
    let mut e9 = e2.clone();
    e9.seq = 9;
    s.upsert_transcript(&e9).await.unwrap();
    assert_eq!(s.last_transcript_seq(&t.id).await.unwrap(), 9);
    let e10 = s
        .append_transcript(
            &t.id,
            None,
            TranscriptKind::ToolUse {
                tool_use_id: "tu".into(),
                name: "Bash".into(),
                input: json!({"command":"ls"}),
            },
        )
        .await
        .unwrap();
    assert_eq!(e10.seq, 10);
    // after / limit
    let tail = s.list_transcript(&t.id, 2, None).await.unwrap();
    assert_eq!(tail.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![9, 10]);
    let lim = s.list_transcript(&t.id, 0, Some(1)).await.unwrap();
    assert_eq!(lim.len(), 1);
    assert_eq!(
        s.get_transcript_entry(&t.id, 10).await.unwrap().unwrap(),
        e10
    );
}

#[tokio::test]
async fn permissions_flow_and_inbox() {
    let (s, repo) = setup().await;
    let slots = mk_slots(&s, &repo, 2).await;
    let mut nt = NewTask::new(repo.id.clone(), "needs perm", TaskKind::Work);
    nt.slot_id = Some(slots[0].id.clone());
    let t = s.create_task(&nt).await.unwrap();
    let sess = s.create_session(&t.id, "claude").await.unwrap();
    s.update_session_state(&sess.id, AgentState::Running)
        .await
        .unwrap();
    // Running with a slot: agent's turn, empty inbox.
    assert_eq!(s.get_task_view(&t.id).await.unwrap().turn, Turn::Agent);
    assert!(s.inbox().await.unwrap().is_empty());

    let p = s
        .create_permission(
            &t.id,
            &sess.id,
            "Bash",
            Some("toolu_1"),
            &json!({"command":"rm x"}),
        )
        .await
        .unwrap();
    assert_eq!(s.list_pending_permissions().await.unwrap(), vec![p.clone()]);
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!((v.turn, v.pending_permissions), (Turn::Me, 1));
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, InboxKind::Permission);
    assert_eq!(inbox[0].permission_id, Some(p.id.clone()));
    assert_eq!(inbox[0].since, p.requested_at);

    let rec = s
        .resolve_permission(&p.id, Decision::Deny, Some("nope"))
        .await
        .unwrap();
    assert_eq!(rec.decision, Some(Decision::Deny));
    assert_eq!(rec.message.as_deref(), Some("nope"));
    assert_eq!(rec.permission.input, json!({"command":"rm x"}));
    assert!(rec.resolved_at.is_some());
    assert!(s.list_pending_permissions().await.unwrap().is_empty());
    assert!(matches!(
        s.resolve_permission(&p.id, Decision::Allow, None).await,
        Err(StoreError::Conflict(_))
    ));
    assert!(matches!(
        s.resolve_permission(&PermissionId::new(), Decision::Allow, None)
            .await,
        Err(StoreError::NotFound(_))
    ));

    // deny_pending_for_session
    s.create_permission(&t.id, &sess.id, "Edit", None, &json!({}))
        .await
        .unwrap();
    let denied = s
        .deny_pending_for_session(&sess.id, "disconnected")
        .await
        .unwrap();
    assert_eq!(denied.len(), 1);

    // Allowlist
    s.add_allow_rule(&t.id, "Bash", Some("ls")).await.unwrap();
    s.add_allow_rule(&t.id, "Bash", Some("ls")).await.unwrap();
    s.add_allow_rule(&t.id, "Read", None).await.unwrap();
    s.add_allow_rule(&t.id, "Read", None).await.unwrap();
    assert_eq!(s.list_allow_rules(&t.id).await.unwrap().len(), 2);
    assert!(s.is_allowed(&t.id, "Bash", Some("ls")).await.unwrap());
    assert!(!s.is_allowed(&t.id, "Bash", Some("rm")).await.unwrap());
    assert!(s.is_allowed(&t.id, "Read", Some("anything")).await.unwrap());

    // Inbox ordering + kinds + snooze: idle task (turn finished) and errored task.
    let mut nt2 = NewTask::new(repo.id.clone(), "finished", TaskKind::Work);
    nt2.slot_id = Some(slots[1].id.clone());
    let fin = s.create_task(&nt2).await.unwrap();
    let fs = s.create_session(&fin.id, "claude").await.unwrap();
    s.update_session_state(&fs.id, AgentState::Idle)
        .await
        .unwrap();
    s.update_session_state(&sess.id, AgentState::Errored)
        .await
        .unwrap();
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 2);
    assert!(inbox[0].since <= inbox[1].since);
    let kinds: HashSet<_> = inbox.iter().map(|i| i.kind).collect();
    assert_eq!(
        kinds,
        HashSet::from([InboxKind::Error, InboxKind::TurnFinished])
    );
    s.update_task(
        &fin.id,
        &TaskPatch {
            snoozed_until: Some(Some(now() + chrono::Duration::hours(1))),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.inbox().await.unwrap().len(), 1);
    // Queued (no slot) task is "others", not in inbox.
    mk_task(&s, &repo, "queued").await;
    assert_eq!(s.inbox().await.unwrap().len(), 1);
    let me = s
        .list_task_views(&TaskFilter {
            turn: Some(Turn::Me),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(me.len(), 2);
}

#[tokio::test]
async fn audit_log_append_only_listing() {
    let (s, _) = setup().await;
    let a = s
        .append_audit(
            "permission_resolved",
            Some("perm1"),
            &json!({"decision":"allow"}),
        )
        .await
        .unwrap();
    let b = s
        .append_audit("rule_fired", None, &json!(null))
        .await
        .unwrap();
    assert!(b > a);
    let all = s.list_audit(None, 10).await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].kind, "rule_fired");
    assert_eq!(all[1].detail, json!({"decision":"allow"}));
    assert_eq!(all[1].subject.as_deref(), Some("perm1"));
    assert_eq!(s.list_audit(Some("rule_fired"), 10).await.unwrap().len(), 1);
    assert_eq!(s.list_audit(None, 1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn foreign_keys_enforced() {
    let (s, _) = setup().await;
    let bad = s
        .create_task(&NewTask::new(RepoId::new(), "x", TaskKind::Work))
        .await;
    assert!(bad.is_err());
}

fn mk_comment(task: &Task, line: u32, created: Timestamp) -> Comment {
    Comment {
        id: CommentId::new(),
        task_id: task.id.clone(),
        anchor: CommentAnchor {
            snapshot: "live".into(),
            turn: None,
            path: "src/a.rs".into(),
            start_line: line,
            end_line: line + 1,
            side: CommentSide::New,
        },
        quote: vec!["fn a() {".into(), "}".into()],
        body: "fix".into(),
        status: CommentStatus::Pending,
        reply_to: None,
        created_at: created,
        sent_at: None,
        sent_in_turn: None,
        outdated: false,
        lines_changed_since_sent: false,
        current_start_line: Some(line),
        current_end_line: Some(line + 1),
    }
}

#[tokio::test]
async fn comments_crud() {
    let (s, repo) = setup().await;
    let t1 = mk_task(&s, &repo, "one").await;
    let t2 = mk_task(&s, &repo, "two").await;
    let t0 = now();
    let a = mk_comment(&t1, 5, t0);
    let mut b = mk_comment(&t1, 9, t0 + chrono::Duration::seconds(1));
    b.reply_to = Some(a.id.clone());
    let other = mk_comment(&t2, 1, t0);
    for c in [&b, &a, &other] {
        s.insert_comment(c).await.unwrap();
    }
    assert_eq!(s.get_comment(&t1.id, &a.id).await.unwrap(), a);
    // wrong task -> not found
    assert!(matches!(
        s.get_comment(&t2.id, &a.id).await,
        Err(StoreError::NotFound(_))
    ));
    let all = s.list_comments(&t1.id, None).await.unwrap();
    assert_eq!(
        all.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        vec![a.id.clone(), b.id.clone()]
    );
    assert_eq!(all[1].reply_to.as_ref(), Some(&a.id));

    let mut a2 = a.clone();
    a2.status = CommentStatus::Sent;
    a2.sent_at = Some(now());
    a2.sent_in_turn = Some(2);
    a2.outdated = true;
    a2.lines_changed_since_sent = true;
    a2.current_start_line = None;
    a2.current_end_line = None;
    a2.body = "changed".into();
    s.save_comment(&a2).await.unwrap();
    assert_eq!(s.get_comment(&t1.id, &a.id).await.unwrap(), a2);
    let pending = s
        .list_comments(&t1.id, Some(CommentStatus::Pending))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, b.id);
    assert_eq!(
        s.list_comments(&t1.id, Some(CommentStatus::Sent))
            .await
            .unwrap()
            .len(),
        1
    );

    s.delete_comment(&t1.id, &b.id).await.unwrap();
    assert!(matches!(
        s.delete_comment(&t1.id, &b.id).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(s.list_comments(&t1.id, None).await.unwrap().len(), 1);
    assert_eq!(s.list_comments(&t2.id, None).await.unwrap().len(), 1);
}
