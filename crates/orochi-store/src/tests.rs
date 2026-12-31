use crate::*;
use orochi_core::*;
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
        clone: None,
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

    // rename: new URL and names; another repo's URL is refused
    s.rename_repo(&repo.id, "git@x:n/b.git", "b", "n/b")
        .await
        .unwrap();
    let got = s.get_repo(&repo.id).await.unwrap();
    assert_eq!(
        (got.name.as_str(), got.full_name.as_deref()),
        ("b", Some("n/b"))
    );
    assert_eq!(got.remote_url, "git@x:n/b.git");
    let mut other = dup.clone();
    other.root_path = "/elsewhere".into();
    other.bare_path = "/elsewhere/.bare".into();
    s.insert_repo(&other).await.unwrap();
    assert!(matches!(
        s.rename_repo(&other.id, "git@x:n/b.git", "b", "n/b").await,
        Err(StoreError::Conflict(_))
    ));
    s.delete_repo(&other.id).await.unwrap();

    // clone state: set, read back, finish, delete
    let failed = orochi_core::RepoClone {
        state: orochi_core::CloneState::Failed,
        phase: None,
        message: None,
        percent: None,
        error: Some("boom".into()),
        started_at: now(),
    };
    s.set_repo_clone(&repo.id, Some(&failed)).await.unwrap();
    let got = s.get_repo(&repo.id).await.unwrap().clone.unwrap();
    assert_eq!(got.state, orochi_core::CloneState::Failed);
    assert_eq!(got.error.as_deref(), Some("boom"));
    s.finish_repo_clone(&repo.id, "trunk").await.unwrap();
    let got = s.get_repo(&repo.id).await.unwrap();
    assert!(got.clone.is_none());
    assert_eq!(got.default_branch, "trunk");
    assert!(!s.repo_has_tasks(&repo.id).await.unwrap());
    s.delete_repo(&repo.id).await.unwrap();
    assert!(s.find_repo(&repo.id).await.unwrap().is_none());
    assert!(matches!(
        s.delete_repo(&repo.id).await,
        Err(StoreError::NotFound(_))
    ));
    s.insert_repo(&repo).await.unwrap();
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
    let s = Store::open(&dir.path().join("sub/orochi.db"))
        .await
        .unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(mode, "wal");
    contention(s.clone()).await;
    // Reopen: migrations are idempotent and data persists.
    drop(s);
    let s2 = Store::open(&dir.path().join("sub/orochi.db"))
        .await
        .unwrap();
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
                pr: Some(Some(42.into())),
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

    // Plan limits: none until reported, then the stored snapshot rides on the report.
    assert!(rep.limits.is_none());
    let l = orochi_core::PlanLimits {
        five_hour: Some(orochi_core::LimitWindow {
            utilization: 0.42,
            resets_at: orochi_core::now(),
            status: "allowed".into(),
            duration_mins: None,
        }),
        seven_day: None,
        windows: vec![],
        using_overage: false,
        updated_at: orochi_core::now(),
    };
    s.set_plan_limits(&l).await.unwrap();
    s.set_plan_limits(&l).await.unwrap(); // upsert, not a second row
    assert_eq!(s.usage_report(30).await.unwrap().limits, Some(l.clone()));

    // Another vendor's snapshot is kept apart from claude's.
    let mut cx = l.clone();
    cx.five_hour = None;
    cx.windows = vec![orochi_core::LimitWindow {
        utilization: 0.9,
        resets_at: orochi_core::now(),
        status: "allowed".into(),
        duration_mins: Some(43200),
    }];
    s.set_plan_limits_for(orochi_core::Vendor::OpenAi, &cx)
        .await
        .unwrap();
    s.set_plan_limits_for(orochi_core::Vendor::OpenAi, &cx)
        .await
        .unwrap();
    let rep = s.usage_report(30).await.unwrap();
    assert_eq!(rep.limits, Some(l.clone()));
    assert_eq!(rep.vendor_limits.get("open_ai"), Some(&cx));
    assert_eq!(
        s.plan_limits_for(orochi_core::Vendor::Anthropic)
            .await
            .unwrap(),
        Some(l)
    );
    assert_eq!(
        s.plan_limits_for(orochi_core::Vendor::OpenAi)
            .await
            .unwrap(),
        Some(cx)
    );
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
            prompt: (n == 2).then(|| "fix the bug".to_string()),
            stats: (n == 2).then_some(orochi_core::DiffStats {
                files: 2,
                additions: 10,
                deletions: 3,
            }),
            rewound: false,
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
    assert_eq!(ts[0].prompt, None);
    assert_eq!(ts[0].stats, None);
    assert_eq!(ts[1].prompt.as_deref(), Some("fix the bug"));
    assert_eq!(
        ts[1].stats,
        Some(orochi_core::DiffStats {
            files: 2,
            additions: 10,
            deletions: 3
        })
    );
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
                withdrawn: false,
                steered: false,
                attachments: vec![],
                pasted: vec![],
                notice: None,
                from_task: None,
                deliver_at: None,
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
    // Left open by a killed daemon: closed with the text it had, and only once.
    e2.kind = partial("hello wor", false);
    assert_eq!(s.close_partial_entries().await.unwrap(), [e2.clone()]);
    assert!(s.close_partial_entries().await.unwrap().is_empty());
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
                parent_tool_use_id: None,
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

    // Inbox ordering + kinds + snooze: idle task (turn finished) and errored task.
    let mut nt2 = NewTask::new(repo.id.clone(), "finished", TaskKind::Work);
    nt2.slot_id = Some(slots[1].id.clone());
    let fin = s.create_task(&nt2).await.unwrap();
    let fs = s.create_session(&fin.id, "claude").await.unwrap();
    // Idle is not an inbox item (it stays on the task list).
    s.update_session_state(&fs.id, AgentState::Idle)
        .await
        .unwrap();
    s.update_session_state(&sess.id, AgentState::Errored)
        .await
        .unwrap();
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, InboxKind::Error);
    // WaitingInput is.
    s.update_session_state(&fs.id, AgentState::WaitingInput)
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
    // A task without a session is my move on the task list but not an inbox item.
    mk_task(&s, &repo, "queued").await;
    assert_eq!(s.inbox().await.unwrap().len(), 1);
    let me = s
        .list_task_views(&TaskFilter {
            turn: Some(Turn::Me),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(me.len(), 3);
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
        author: orochi_core::CommentAuthor::User,
        created_at: created,
        sent_at: None,
        sent_in_turn: None,
        outdated: false,
        lines_changed_since_sent: false,
        current_start_line: Some(line),
        current_end_line: Some(line + 1),
        report_item: None,
        reactions: vec![],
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

fn mk_pr(owner: &str, repo: &str, n: u64, author: &str, role: PrRole) -> PullRequest {
    PullRequest {
        forge: "github".into(),
        owner: owner.into(),
        repo: repo.into(),
        number: n,
        title: format!("pr {n}"),
        author: author.into(),
        my_role: role,
        state: PrState::Open,
        draft: false,
        review_state: ReviewDecision::None,
        ci_state: CiState::None,
        review_requested: false,
        requested_teams: vec![],
        html_url: format!("https://x/{owner}/{repo}/pull/{n}"),
        head_sha: "abc".into(),
        head_ref: "feat".into(),
        base_ref: "main".into(),
        last_activity: now(),
        attention_since: None,
        last_seen: None,
        snoozed_until: None,
        snooze_until_activity: false,
        watch_until: None,
        watch_reason: None,
    }
}

#[tokio::test]
async fn pr_mirror_upsert_keeps_user_columns() {
    let (s, _) = setup().await;
    let mut p = mk_pr("Acme", "Widgets", 1, "alice", PrRole::Reviewer);
    p.review_requested = true;
    p.attention_since = Some(now());
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p.clone(),
            detail: json!({"title": "v1"}),
        },
        false,
    )
    .await
    .unwrap();
    // Case-insensitive lookup.
    let key = PrKey::new("github", "acme", "widgets", 1);
    let got = s.get_pr_row(&key).await.unwrap();
    assert_eq!(got.pr.title, "pr 1");
    assert_eq!(got.detail["title"], "v1");

    let seen = now();
    s.set_pr_seen(&key, Some(seen)).await.unwrap();
    s.set_pr_snooze(&key, None, true).await.unwrap();

    // A poll update keeps last_seen and snooze...
    let mut p2 = p.clone();
    p2.title = "renamed".into();
    p2.last_seen = None;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p2.clone(),
            detail: json!({"title": "v2"}),
        },
        false,
    )
    .await
    .unwrap();
    let got = s.get_pr(&key).await.unwrap();
    assert_eq!(got.title, "renamed");
    assert_eq!(got.last_seen, Some(seen));
    assert!(got.snooze_until_activity);
    // ...and wake clears the until-activity snooze.
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p2,
            detail: json!(null),
        },
        true,
    )
    .await
    .unwrap();
    let got = s.get_pr(&key).await.unwrap();
    assert!(!got.snooze_until_activity);
    assert!(got.snoozed_until.is_none());
    assert_eq!(s.list_pr_details("github").await.unwrap().len(), 1);
    assert_eq!(s.count_open_prs("github").await.unwrap(), 1);
    assert!(matches!(
        s.set_pr_seen(&PrKey::new("github", "x", "y", 9), None)
            .await,
        Err(StoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn people_tags_roundtrip() {
    let (s, _) = setup().await;
    assert!(s.list_people().await.unwrap().is_empty());
    let p = s
        .set_person_tags(
            "@Alice",
            &[PersonTag::Watch, PersonTag::Watch, PersonTag::Priority],
        )
        .await
        .unwrap();
    assert_eq!(p.login, "alice");
    assert_eq!(p.tags, vec![PersonTag::Watch, PersonTag::Priority]);
    s.set_person_tags("bob", &[PersonTag::Mute]).await.unwrap();
    let all = s.list_people().await.unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].login, "alice");
    s.set_person_tags("alice", &[]).await.unwrap();
    assert_eq!(s.list_people().await.unwrap().len(), 1);
    assert_eq!(s.people_tags().await.unwrap()["bob"], vec![PersonTag::Mute]);
}

#[tokio::test]
async fn forge_state_and_event_log() {
    let (s, _) = setup().await;
    assert!(s.get_forge_state("github").await.unwrap().is_none());
    let st = ForgeState {
        forge: "github".into(),
        me: Some("me".into()),
        notifications_since: Some(now()),
    };
    s.set_forge_state(&st).await.unwrap();
    assert_eq!(s.get_forge_state("github").await.unwrap(), Some(st));
    let key = PrKey::new("github", "o", "r", 3);
    s.append_forge_event(
        &key,
        "review_requested",
        &json!({"type": "review_requested"}),
    )
    .await
    .unwrap();
    s.append_forge_event(&key, "pr_merged", &json!({"type": "pr_merged"}))
        .await
        .unwrap();
    let ev = s.list_forge_events(&key, 10).await.unwrap();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0].kind, "pr_merged");
    assert_eq!(
        s.list_forge_events(&PrKey::new("github", "o", "r", 4), 10)
            .await
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn recent_forge_events_across_prs() {
    let (s, _) = setup().await;
    let a = PrKey::new("github", "o", "r", 3);
    let b = PrKey::new("ghe", "o2", "r2", 9);
    s.append_forge_event(&a, "ReviewRequested", &json!({"type": "review_requested"}))
        .await
        .unwrap();
    s.append_forge_event(&b, "PrMerged", &json!({"type": "pr_merged"}))
        .await
        .unwrap();
    s.append_forge_event(&a, "PrClosed", &json!({"type": "pr_closed"}))
        .await
        .unwrap();
    let all = s.list_recent_forge_events(None, 10).await.unwrap();
    let kinds: Vec<_> = all.iter().map(|e| e.row.kind.as_str()).collect();
    assert_eq!(kinds, ["PrClosed", "PrMerged", "ReviewRequested"]);
    assert_eq!(all[0].title, None, "PR not mirrored");
    assert_eq!(all[1].row.pr, b);
    let gh = s
        .list_recent_forge_events(Some("github"), 10)
        .await
        .unwrap();
    assert_eq!(gh.len(), 2);
    assert_eq!(s.list_recent_forge_events(None, 1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn inbox_pr_groups_order_and_snooze() {
    let (s, repo) = setup().await;
    let t = now();
    let ago = |m: i64| t - chrono::Duration::minutes(m);
    // Review requests: carol (no tag, oldest), dave (priority, newer).
    for (n, author, mins) in [(1, "carol", 60), (2, "dave", 5)] {
        let mut p = mk_pr("o", "r", n, author, PrRole::Reviewer);
        p.review_requested = true;
        p.attention_since = Some(ago(mins));
        s.upsert_pr_from_poll(
            &PrRow {
                pr: p,
                detail: json!(null),
            },
            false,
        )
        .await
        .unwrap();
    }
    s.set_person_tags("dave", &[PersonTag::Priority])
        .await
        .unwrap();
    // My PR with attention.
    let mut mine = mk_pr("o", "r", 3, "me", PrRole::Author);
    mine.attention_since = Some(ago(30));
    mine.review_state = ReviewDecision::ChangesRequested;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: mine,
            detail: json!(null),
        },
        false,
    )
    .await
    .unwrap();
    // Watched author PR with activity; muted author PR does not show.
    s.set_person_tags("erin", &[PersonTag::Watch])
        .await
        .unwrap();
    s.set_person_tags("frank", &[PersonTag::Watch, PersonTag::Mute])
        .await
        .unwrap();
    for (n, a) in [(4, "erin"), (5, "frank"), (6, "gina")] {
        s.upsert_pr_from_poll(
            &PrRow {
                pr: mk_pr("o", "r", n, a, PrRole::Watching),
                detail: json!(null),
            },
            false,
        )
        .await
        .unwrap();
    }
    // Closed PRs never show.
    let mut closed = mk_pr("o", "r", 7, "carol", PrRole::Reviewer);
    closed.review_requested = true;
    closed.state = PrState::Merged;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: closed,
            detail: json!(null),
        },
        false,
    )
    .await
    .unwrap();
    // A task item too.
    let mut nt = NewTask::new(repo.id.clone(), "agent asks", TaskKind::Work);
    let slots = mk_slots(&s, &repo, 1).await;
    nt.slot_id = Some(slots[0].id.clone());
    let task = s.create_task(&nt).await.unwrap();
    let sess = s.create_session(&task.id, "claude").await.unwrap();
    s.update_session_state(&sess.id, AgentState::WaitingInput)
        .await
        .unwrap();

    let inbox = s.inbox().await.unwrap();
    let got: Vec<(InboxGroup, Option<u64>)> = inbox
        .iter()
        .map(|i| (i.group, i.pr.as_ref().map(|k| k.number)))
        .collect();
    assert_eq!(
        got,
        vec![
            (InboxGroup::AgentNeedsMe, None),
            (InboxGroup::MyPrs, Some(3)), // changes requested on my PR
            (InboxGroup::ReviewRequests, Some(2)), // priority author first despite being newer
            (InboxGroup::ReviewRequests, Some(1)),
        ]
    );
    // My own PR that needs me (#3) is an inbox item; watched PRs (#4) are not, but still
    // belong to their group on the PRs list.
    assert_eq!(inbox[2].author_tags, vec![PersonTag::Priority]);
    assert_eq!(inbox[1].kind, InboxKind::PrActivity);
    assert_eq!(inbox[1].reason.as_deref(), Some("changes_requested"));
    let k = |n| PrKey::new("github", "o", "r", n);
    assert_eq!(
        s.get_pr(&k(3)).await.unwrap().group(&[]),
        Some(InboxGroup::MyPrs)
    );
    // Snooze removes a review request.
    s.set_pr_snooze(&k(2), Some(now() + chrono::Duration::hours(1)), false)
        .await
        .unwrap();
    assert_eq!(s.inbox().await.unwrap().len(), 3);
    s.set_pr_snooze(&k(2), None, false).await.unwrap();
    assert_eq!(s.inbox().await.unwrap().len(), 4);
    // Task snooze until activity, then wake.
    s.update_task(
        &task.id,
        &TaskPatch {
            snooze_until_activity: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.inbox().await.unwrap().len(), 3);
    assert!(
        s.get_task_view(&task.id)
            .await
            .unwrap()
            .snooze_until_activity
    );
    assert!(s.wake_task_snooze(&task.id).await.unwrap());
    assert!(!s.wake_task_snooze(&task.id).await.unwrap());
    assert_eq!(s.inbox().await.unwrap().len(), 4);
}

#[tokio::test]
async fn archive_filter_and_patch() {
    let (s, repo) = setup().await;
    let live = mk_task(&s, &repo, "live").await;
    let done = mk_task(&s, &repo, "done").await;
    let arch = mk_task(&s, &repo, "arch").await;
    assert!(arch.archived_at.is_none());
    let t = now();
    for id in [&done.id, &arch.id] {
        s.update_task(
            id,
            &TaskPatch {
                done_at: Some(Some(t)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    let a = s
        .update_task(
            &arch.id,
            &TaskPatch {
                archived_at: Some(Some(t)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(a.archived_at.is_some());
    let ids = |f: TaskFilter| {
        let s = s.clone();
        async move {
            let mut v: Vec<_> = s
                .list_task_views(&f)
                .await
                .unwrap()
                .into_iter()
                .map(|v| v.task.title)
                .collect();
            v.sort();
            v
        }
    };
    assert_eq!(ids(TaskFilter::default()).await, ["live"]);
    // archived tasks stay hidden even with include_done
    let inc = TaskFilter {
        include_done: true,
        ..Default::default()
    };
    assert_eq!(ids(inc).await, ["done", "live"]);
    let only = TaskFilter {
        archived: ArchivedFilter::Only,
        ..Default::default()
    };
    assert_eq!(ids(only).await, ["arch"]);
    let all = TaskFilter {
        archived: ArchivedFilter::All,
        ..Default::default()
    };
    assert_eq!(ids(all).await, ["arch", "done", "live"]);
    // unarchive
    let u = s
        .update_task(
            &arch.id,
            &TaskPatch {
                archived_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(u.archived_at.is_none());
    let _ = live;
}

#[tokio::test]
async fn delete_task_rows_removes_owned_data_and_keeps_history() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "doomed").await;
    let other = mk_task(&s, &repo, "other").await;
    for task in [&t, &other] {
        let sess = s.create_session(&task.id, "claude").await.unwrap();
        s.append_transcript(
            &task.id,
            Some(&sess.id),
            TranscriptKind::UserMessage {
                text: "hi".into(),
                queued: false,
                withdrawn: false,
                steered: false,
                attachments: vec![],
                pasted: vec![],
                notice: None,
                from_task: None,
                deliver_at: None,
            },
        )
        .await
        .unwrap();
    }
    s.append_audit("task_created", Some(t.id.as_str()), &json!({}))
        .await
        .unwrap();
    let c = s.count_task_rows(&t.id).await.unwrap();
    assert_eq!((c.sessions, c.transcript_entries), (1, 1));
    // counting does not delete
    assert!(s.find_task(&t.id).await.unwrap().is_some());
    let d = s.delete_task_rows(&t.id).await.unwrap();
    assert_eq!(d, c);
    assert!(s.find_task(&t.id).await.unwrap().is_none());
    assert!(s.list_sessions_for_task(&t.id).await.unwrap().is_empty());
    assert!(s.list_transcript(&t.id, 0, None).await.unwrap().is_empty());
    // the other task is untouched, the audit log kept
    assert_eq!(s.list_sessions_for_task(&other.id).await.unwrap().len(), 1);
    assert!(!s.list_audit(None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn task_claude_settings_roundtrip_and_effective() {
    let (s, repo) = setup().await;
    // Without a config attached there is no effective block.
    let t = mk_task(&s, &repo, "plain").await;
    assert_eq!(
        (&t.permission_mode, &t.model, &t.effort),
        (&None, &None, &None)
    );
    assert!(s.get_task_view(&t.id).await.unwrap().effective.is_none());

    let mut new = NewTask::new(repo.id.clone(), "set", TaskKind::Review);
    new.permission_mode = Some("auto".into());
    new.model = Some("haiku".into());
    let t = s.create_task(&new).await.unwrap();
    assert_eq!(t.permission_mode.as_deref(), Some("auto"));
    assert_eq!(t.model.as_deref(), Some("haiku"));
    assert_eq!(t.effort, None);

    s.set_settings_config(orochi_core::Config::from_toml("effort = \"high\"").unwrap());
    let e = s.get_task_view(&t.id).await.unwrap().effective.unwrap();
    assert_eq!(e.permission_mode.source, orochi_core::SettingSource::Task);
    assert_eq!(e.effort.value.as_deref(), Some("high"));
    assert_eq!(e.effort.source, orochi_core::SettingSource::Global);

    let t = s
        .update_task(
            &t.id,
            &TaskPatch {
                effort: Some(Some("low".into())),
                model: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(t.effort.as_deref(), Some("low"));
    assert_eq!(t.model, None);
    assert_eq!(t.permission_mode.as_deref(), Some("auto"));
}

#[tokio::test]
async fn comment_author_defaults_to_user_and_roundtrips_agent() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "one").await;
    // A row written without `author` (as before migration 0013) reads back as the user.
    sqlx::query(
        "INSERT INTO comments (id,task_id,snapshot,turn,path,start_line,end_line,side,quote,body,created_at)
         VALUES ('legacy',?,'live',NULL,'a.rs',1,1,'new','[\"x\"]','b','2026-01-01T00:00:00Z')",
    )
    .bind(t.id.as_str())
    .execute(&s.pool)
    .await
    .unwrap();
    let legacy = s
        .get_comment(&t.id, &CommentId("legacy".into()))
        .await
        .unwrap();
    assert_eq!(legacy.author, CommentAuthor::User);
    let mut c = mk_comment(&t, 5, now());
    c.author = CommentAuthor::Agent;
    s.insert_comment(&c).await.unwrap();
    assert_eq!(
        s.get_comment(&t.id, &c.id).await.unwrap().author,
        CommentAuthor::Agent
    );
}

async fn put_review_pr(s: &Store, n: u64) -> PrKey {
    let mut p = mk_pr("o", "a", n, "alice", PrRole::Reviewer);
    p.review_requested = true;
    p.attention_since = Some(now());
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p,
            detail: json!(null),
        },
        false,
    )
    .await
    .unwrap();
    PrKey::new("github", "o", "a", n)
}

async fn mk_pr_task(s: &Store, repo: &Repo, slot: &Slot, n: u64, state: AgentState) -> Task {
    let mut nt = NewTask::new(repo.id.clone(), format!("task {n}"), TaskKind::Review);
    nt.slot_id = Some(slot.id.clone());
    nt.pr_number = Some(n);
    let t = s.create_task(&nt).await.unwrap();
    let sess = s.create_session(&t.id, "claude").await.unwrap();
    s.update_session_state(&sess.id, state).await.unwrap();
    t
}

#[tokio::test]
async fn inbox_lists_my_prs_that_need_me() {
    let (s, _) = setup().await;
    let put = |p: PullRequest, detail: serde_json::Value| {
        let s = s.clone();
        async move {
            s.upsert_pr_from_poll(&PrRow { pr: p, detail }, false)
                .await
                .unwrap();
        }
    };
    // Just waiting on review: not an inbox item. A draft with failing CI is one, flagged `draft`.
    put(mk_pr("o", "a", 1, "me", PrRole::Author), json!(null)).await;
    let mut draft = mk_pr("o", "a", 2, "me", PrRole::Author);
    draft.draft = true;
    draft.ci_state = CiState::Failure;
    put(draft, json!(null)).await;
    let mut ci = mk_pr("o", "a", 3, "me", PrRole::Author);
    ci.ci_state = CiState::Failure;
    ci.review_state = ReviewDecision::Approved;
    put(ci, json!(null)).await;
    let mut ok = mk_pr("o", "a", 4, "me", PrRole::Author);
    ok.review_state = ReviewDecision::Approved;
    put(ok, json!(null)).await;
    let mut cr = mk_pr("o", "a", 5, "me", PrRole::Author);
    cr.review_state = ReviewDecision::ChangesRequested;
    put(cr, json!(null)).await;
    put(
        mk_pr("o", "a", 6, "me", PrRole::Author),
        json!({"mergeable": false, "mergeable_state": "dirty"}),
    )
    .await;
    let inbox = s.inbox().await.unwrap();
    let mut got: Vec<(u64, String)> = inbox
        .iter()
        .filter(|i| i.group == InboxGroup::MyPrs)
        .map(|i| (i.pr.as_ref().unwrap().number, i.reason.clone().unwrap()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            (2, "ci_failed".into()),
            (3, "ci_failed".into()),
            (4, "approved".into()),
            (5, "changes_requested".into()),
            (6, "conflicts".into()),
        ]
    );
    assert!(inbox
        .iter()
        .filter(|i| i.group == InboxGroup::MyPrs)
        .all(|i| i.kind == InboxKind::PrActivity));
    let drafts: Vec<u64> = inbox
        .iter()
        .filter(|i| i.draft)
        .map(|i| i.pr.as_ref().unwrap().number)
        .collect();
    assert_eq!(drafts, vec![2], "only the draft is flagged");
    // The title is the PR title alone; repo#number lives in `pr`.
    assert!(inbox.iter().all(|i| !i.title.contains('#')));
}

#[tokio::test]
async fn inbox_dedupes_review_requests_against_tasks() {
    let (s, repo) = setup().await;
    let slots = mk_slots(&s, &repo, 3).await;
    let key = put_review_pr(&s, 7).await;

    // No task: unchanged.
    assert_eq!(s.task_for_pr(&key).await.unwrap(), None);
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].task_id, None);
    assert_eq!(inbox[0].pr, Some(key.clone()));

    // Linked task whose agent is running: one PR row that opens the task.
    let t = mk_pr_task(&s, &repo, &slots[0], 7, AgentState::Running).await;
    assert_eq!(s.task_for_pr(&key).await.unwrap(), Some(t.id.clone()));
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].kind, InboxKind::ReviewRequest);
    assert_eq!(inbox[0].task_id, Some(t.id.clone()));
    assert_eq!(inbox[0].pr, Some(key.clone()));

    // A task linked to another PR number does not link this one.
    let other = put_review_pr(&s, 8).await;
    assert_eq!(s.task_for_pr(&other).await.unwrap(), None);
    assert_eq!(s.inbox().await.unwrap().len(), 2);

    // Task now waits for me: the task's row only, carrying the PR and the reason.
    let sess = s.create_session(&t.id, "claude").await.unwrap();
    s.update_session_state(&sess.id, AgentState::WaitingInput)
        .await
        .unwrap();
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 2, "{inbox:?}");
    let row = inbox.iter().find(|i| i.pr == Some(key.clone())).unwrap();
    assert_eq!(row.kind, InboxKind::TurnFinished);
    assert_eq!(row.group, InboxGroup::AgentNeedsMe);
    assert_eq!(row.task_id, Some(t.id.clone()));
    assert_eq!(row.reason.as_deref(), Some("review_requested"));

    // Snoozed PR: its annotation goes, the task item stays.
    s.set_pr_snooze(&key, Some(now() + chrono::Duration::hours(1)), false)
        .await
        .unwrap();
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 2);
    assert!(inbox.iter().all(|i| i.pr != Some(key.clone())));

    // Snoozed task, PR not: the PR row shows and opens the task.
    s.set_pr_snooze(&key, None, false).await.unwrap();
    s.update_task(
        &t.id,
        &TaskPatch {
            snoozed_until: Some(Some(now() + chrono::Duration::hours(1))),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 2);
    let row = inbox.iter().find(|i| i.pr == Some(key.clone())).unwrap();
    assert_eq!(row.kind, InboxKind::ReviewRequest);
    assert_eq!(row.task_id, Some(t.id.clone()));

    // Done tasks are ignored.
    s.update_task(
        &t.id,
        &TaskPatch {
            done_at: Some(Some(now())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(s.task_for_pr(&key).await.unwrap(), None);
    let inbox = s.inbox().await.unwrap();
    let row = inbox.iter().find(|i| i.pr == Some(key.clone())).unwrap();
    assert_eq!(row.task_id, None);
}

#[tokio::test]
async fn in_review_reads_approved_once_the_linked_pr_is_approved() {
    let (s, repo) = setup().await;
    let mut nt = NewTask::new(repo.id.clone(), "mine", TaskKind::Work);
    nt.pr_number = Some(9);
    let t = s.create_task(&nt).await.unwrap();
    s.set_agent_status(&t.id, Some((AgentStatus::Done, None)))
        .await
        .unwrap();
    s.set_shipped(&t.id, Some(Shipped::Pushed)).await.unwrap();
    let name = repo.full_name.clone().unwrap();
    let (owner, rname) = name.split_once('/').unwrap();
    let mut p = mk_pr(owner, rname, 9, "me", PrRole::Author);
    let put = |p: PullRequest| {
        let s = s.clone();
        async move {
            s.upsert_pr_from_poll(
                &PrRow {
                    pr: p,
                    detail: json!(null),
                },
                false,
            )
            .await
            .unwrap();
        }
    };
    put(p.clone()).await;
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::InReview
    );
    p.review_state = ReviewDecision::Approved;
    put(p).await;
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.status, TaskStatus::Approved);
    assert_eq!(serde_json::to_value(&v).unwrap()["status"], "approved");
    let mut p3 = mk_pr(owner, rname, 9, "me", PrRole::Author);
    p3.review_state = ReviewDecision::ChangesRequested;
    put(p3).await;
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::ChangesRequested
    );
    // Merge conflicts (from the stored detail) win over everything.
    let mut p4 = mk_pr(owner, rname, 9, "me", PrRole::Author);
    p4.ci_state = CiState::Failure;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p4,
            detail: json!({"mergeable": false, "mergeable_state": "dirty"}),
        },
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::Conflicts
    );
    // Failing CI wins over the review.
    let mut p2 = mk_pr(owner, rname, 9, "me", PrRole::Author);
    p2.review_state = ReviewDecision::Approved;
    p2.ci_state = CiState::Failure;
    put(p2).await;
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::CiFailed
    );
    // A merged PR wins over everything, whatever the agent's status or stored state.
    let mut p5 = mk_pr(owner, rname, 9, "me", PrRole::Author);
    p5.state = orochi_core::PrState::Merged;
    p5.ci_state = CiState::Failure;
    put(p5).await;
    s.set_agent_status(&t.id, Some((orochi_core::AgentStatus::Waiting, None)))
        .await
        .unwrap();
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.status, TaskStatus::Merged);
    assert_eq!(serde_json::to_value(&v).unwrap()["status"], "merged");
    // ...except the agent needing me: a question after the merge still shows.
    s.set_agent_status(&t.id, Some((orochi_core::AgentStatus::NeedsInput, None)))
        .await
        .unwrap();
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::NeedsInput
    );
}

#[tokio::test]
async fn your_verdict_holds_until_i_review_the_head_then_waits_on_the_author() {
    let (s, repo) = setup().await;
    let mut nt = NewTask::new(repo.id.clone(), "review", TaskKind::Review);
    nt.pr_number = Some(9);
    let t = s.create_task(&nt).await.unwrap();
    let sess = s.create_session(&t.id, "claude").await.unwrap();
    s.update_session_state(&sess.id, AgentState::Idle)
        .await
        .unwrap();
    s.set_agent_status(&t.id, Some((AgentStatus::Done, None)))
        .await
        .unwrap();
    // The review's last turn ended on Jan 2.
    s.record_turn(&TurnRecord {
        n: 1,
        task_id: t.id.clone(),
        session_id: None,
        snapshot_ref: None,
        summary: None,
        files_touched: vec![],
        usage: Usage::default(),
        created_at: "2026-01-02T00:00:00Z".parse().unwrap(),
        prompt: None,
        stats: None,
        rewound: false,
    })
    .await
    .unwrap();
    s.set_forge_state(&ForgeState {
        forge: "github".into(),
        me: Some("Me".into()),
        notifications_since: None,
    })
    .await
    .unwrap();
    let name = repo.full_name.clone().unwrap();
    let (owner, rname) = name.split_once('/').unwrap();
    let p = mk_pr(owner, rname, 9, "alice", PrRole::Reviewer);
    let put = |detail: serde_json::Value| {
        let (s, p) = (s.clone(), p.clone());
        async move {
            s.upsert_pr_from_poll(&PrRow { pr: p, detail }, false)
                .await
                .unwrap();
        }
    };
    let review = |author: &str, state: &str, sha: &str| json!({"id": 1, "author": author, "state": state, "body": "", "submitted_at": "2026-01-03T00:00:00Z", "commit_id": sha});
    // My change request on an older head, someone else's approval of this one and a dismissal
    // of mine: still my verdict to give.
    put(json!({"head_sha": "h2", "reviews": [
        review("me", "changes_requested", "h1"),
        review("bob", "approved", "h2"),
        review("me", "dismissed", "h2"),
    ]}))
    .await;
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.status, TaskStatus::YourVerdict);
    assert_eq!(serde_json::to_value(&v).unwrap()["status"], "your_verdict");
    let inbox = s.inbox().await.unwrap();
    let item = inbox
        .iter()
        .find(|i| i.task_id.as_ref() == Some(&t.id))
        .expect("in the inbox");
    assert_eq!(item.reason.as_deref(), Some("your_verdict"));
    // A draft (pending) review of mine is not a verdict yet.
    put(json!({"head_sha": "h2", "reviews": [review("me", "pending", "h2")]})).await;
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::YourVerdict
    );
    // A plain "comment" review of the head (what an agent posting the review for me submits)
    // is a verdict: the author's move, out of my inbox.
    put(json!({"head_sha": "h2", "reviews": [review("ME", "commented", "h2")]})).await;
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.status, TaskStatus::WaitingOnAuthor);
    assert_eq!(v.turn, orochi_core::Turn::Others);
    assert!(s
        .inbox()
        .await
        .unwrap()
        .iter()
        .all(|i| i.task_id.as_ref() != Some(&t.id) || i.pr.is_some()));
    // Another turn on the same head (a chat with the agent) does not hand it back to me.
    s.record_turn(&TurnRecord {
        n: 2,
        task_id: t.id.clone(),
        session_id: None,
        snapshot_ref: None,
        summary: None,
        files_touched: vec![],
        usage: Usage::default(),
        created_at: "2026-01-05T00:00:00Z".parse().unwrap(),
        prompt: None,
        stats: None,
        rewound: false,
    })
    .await
    .unwrap();
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::WaitingOnAuthor
    );
    // New commits: my verdict again.
    put(json!({"head_sha": "h3", "reviews": [review("me", "commented", "h2")]})).await;
    assert_eq!(
        s.get_task_view(&t.id).await.unwrap().status,
        TaskStatus::YourVerdict
    );
}

#[tokio::test]
async fn shipped_roundtrips_and_clears_with_status() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    let status = |s: Store, id: TaskId| async move { s.get_task_view(&id).await.unwrap().status };
    assert_eq!(status(s.clone(), t.id.clone()).await, TaskStatus::New);

    s.set_agent_status(&t.id, Some((AgentStatus::Done, None)))
        .await
        .unwrap();
    assert!(s.set_shipped(&t.id, Some(Shipped::Unpushed)).await.unwrap());
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!(v.agent_status, Some(AgentStatus::Done));
    assert_eq!(v.status, TaskStatus::Unpushed);
    assert_eq!(serde_json::to_value(&v).unwrap()["status"], "unpushed");

    // Re-applying the same status clears it (the caller sets it again afterwards).
    assert!(s
        .set_agent_status(&t.id, Some((AgentStatus::Done, None)))
        .await
        .unwrap());
    assert_eq!(status(s.clone(), t.id.clone()).await, TaskStatus::Ready);

    s.set_shipped(&t.id, Some(Shipped::NoPr)).await.unwrap();
    assert_eq!(status(s.clone(), t.id.clone()).await, TaskStatus::NoPr);
    // A PR linked later: in review without another git check.
    s.update_task(
        &t.id,
        &TaskPatch {
            pr: Some(Some(7.into())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(status(s.clone(), t.id.clone()).await, TaskStatus::InReview);
    assert_eq!(s.get_task_view(&t.id).await.unwrap().turn, Turn::Others);
    // A new turn clears the status and what was shipped.
    s.set_agent_status(&t.id, None).await.unwrap();
    let v = s.get_task_view(&t.id).await.unwrap();
    assert_eq!((v.agent_status, v.status), (None, TaskStatus::New));

    // Marking the task done clears it too.
    s.set_agent_status(&t.id, Some((AgentStatus::Done, None)))
        .await
        .unwrap();
    s.set_shipped(&t.id, Some(Shipped::NoPr)).await.unwrap();
    s.update_task(
        &t.id,
        &TaskPatch {
            done_at: Some(Some(now())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(status(s.clone(), t.id.clone()).await, TaskStatus::Done);
}

async fn put_team_pr(s: &Store, n: u64, author: &str, teams: &[&str], personal: bool) -> PrKey {
    let mut p = mk_pr("o", "a", n, author, PrRole::Watching);
    p.requested_teams = teams.iter().map(|t| t.to_string()).collect();
    p.review_requested = personal;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p,
            detail: json!(null),
        },
        false,
    )
    .await
    .unwrap();
    PrKey::new("github", "o", "a", n)
}

fn inbox_shape(items: &[InboxItem]) -> Vec<(InboxGroup, u64, bool, Vec<String>)> {
    items
        .iter()
        .map(|i| {
            (
                i.group,
                i.pr.as_ref().unwrap().number,
                i.from_teammate,
                i.teams.clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn inbox_team_review_requests() {
    use InboxGroup::*;
    let (s, repo) = setup().await;
    let slots = mk_slots(&s, &repo, 1).await;
    let personal = put_team_pr(&s, 1, "pat", &["core"], true).await; // both: personal wins
    put_team_pr(&s, 2, "stranger", &["core", "alpha"], false).await;
    let tm = put_team_pr(&s, 3, "Tina", &["core"], false).await; // teammate
    put_team_pr(&s, 4, "stranger", &["other"], false).await; // not my team
    put_team_pr(&s, 5, "stranger", &[], false).await; // no request: not an item

    // Membership unknown: every requested team is mine, nobody is a teammate.
    let inbox = s.inbox().await.unwrap();
    assert_eq!(
        inbox_shape(&inbox),
        vec![
            (ReviewRequests, 1, false, vec![]),
            (
                TeamReviewRequests,
                2,
                false,
                vec!["alpha".into(), "core".into()]
            ),
            (TeamReviewRequests, 3, false, vec!["core".into()]),
            (TeamReviewRequests, 4, false, vec!["other".into()]),
        ]
    );
    assert_eq!(inbox[1].reason.as_deref(), Some("team_review_requested"));

    // Tina shares `core` with me but this PR only requests `alpha`: not from a teammate.
    put_team_pr(&s, 6, "tina", &["alpha"], false).await;
    // Ana is in `alpha`, the requested team: from a teammate.
    put_team_pr(&s, 7, "ana", &["alpha"], false).await;

    // Known membership: teammates first, non-member teams drop out.
    let info = TeamInfo {
        teams: vec![
            TeamRef {
                org: "O".into(),
                slug: "core".into(),
            },
            TeamRef {
                org: "o".into(),
                slug: "alpha".into(),
            },
        ],
        members: vec![
            orochi_core::TeamMembers {
                org: "O".into(),
                slug: "core".into(),
                logins: vec!["tina".into()],
            },
            orochi_core::TeamMembers {
                org: "o".into(),
                slug: "alpha".into(),
                // Tina is in alpha too, but PR 2 (alpha + core) is by someone else.
                logins: vec!["ana".into()],
            },
        ],
    };
    assert!(s.set_forge_team_info("github", &info).await.unwrap());
    assert!(!s.set_forge_team_info("github", &info).await.unwrap());
    let inbox = s.inbox().await.unwrap();
    let shape = inbox_shape(&inbox);
    let flag = |n: u64| shape.iter().find(|x| x.1 == n).map(|x| x.2);
    assert_eq!(flag(6), Some(false), "{shape:?}");
    assert_eq!(flag(7), Some(true), "{shape:?}");
    assert_eq!(flag(3), Some(true));
    assert_eq!(flag(2), Some(false));
    let inbox: Vec<_> = inbox
        .into_iter()
        .filter(|i| !matches!(i.pr.as_ref().map(|p| p.number), Some(6 | 7)))
        .collect();
    assert_eq!(
        inbox_shape(&inbox),
        vec![
            (ReviewRequests, 1, false, vec![]),
            (TeamReviewRequests, 3, true, vec!["core".into()]),
            (
                TeamReviewRequests,
                2,
                false,
                vec!["alpha".into(), "core".into()]
            ),
        ]
    );

    // Drop the two extra PRs again (no team requested).
    put_team_pr(&s, 6, "tina", &[], false).await;
    put_team_pr(&s, 7, "ana", &[], false).await;

    // Snooze hides a team item like any PR.
    s.set_pr_snooze(&tm, Some(now() + chrono::Duration::hours(1)), false)
        .await
        .unwrap();
    assert_eq!(s.inbox().await.unwrap().len(), 2);
    s.set_pr_snooze(&tm, None, false).await.unwrap();

    // A linked task that has its own inbox item absorbs the team item and carries the reason.
    let t = mk_pr_task(&s, &repo, &slots[0], 3, AgentState::WaitingInput).await;
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 3);
    let ti = inbox
        .iter()
        .find(|i| i.task_id.as_ref() == Some(&t.id))
        .unwrap();
    assert_eq!(ti.pr, Some(tm));
    assert_eq!(ti.reason.as_deref(), Some("team_review_requested"));
    assert!(inbox
        .iter()
        .all(|i| i.pr.as_ref().map(|k| k.number) != Some(3) || i.task_id.is_some()));
    let _ = personal;
}

#[tokio::test]
async fn inbox_flags_draft_review_requests() {
    let (s, _repo) = setup().await;
    let key = put_review_pr(&s, 9).await;
    assert_eq!(s.inbox().await.unwrap().len(), 1);
    let mut p = s.get_pr(&key).await.unwrap();
    p.draft = true;
    s.upsert_pr_from_poll(
        &PrRow {
            pr: p,
            detail: json!(null),
        },
        false,
    )
    .await
    .unwrap();
    // Still listed, flagged: clients hide drafts unless the filter asks for `is:draft`.
    let inbox = s.inbox().await.unwrap();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].draft);
    let v = serde_json::to_value(&inbox[0]).unwrap();
    assert_eq!(v["draft"], true);
}

#[tokio::test]
async fn subwork_state_is_saved_loaded_and_deleted_with_the_task() {
    use orochi_core::{SubWorkEvent, SubWorkKind, SubWorkStatus};
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "sw").await;
    s.with_subwork(&t.id, |tr| {
        tr.apply(
            SubWorkEvent::Started {
                id: "tu1".into(),
                kind: SubWorkKind::Background,
                label: "tests".into(),
                detail: Some("cargo test".into()),
                backgrounded: true,
            },
            now(),
        )
    });
    s.save_subwork(&t.id).await.unwrap();
    s.save_subwork(&t.id).await.unwrap(); // upsert
                                          // A fresh handle on the same database (a restart) sees it.
    let s2 = Store::from_pool(s.pool.clone()).await.unwrap();
    assert!(s2.subwork_activity(&t.id).background.is_empty());
    assert_eq!(s2.load_subwork().await.unwrap(), vec![t.id.clone()]);
    let a = s2.subwork_activity(&t.id);
    assert_eq!(a.background.len(), 1);
    assert_eq!(a.background[0].status, SubWorkStatus::Running);
    assert!(s2.with_subwork(&t.id, |tr| tr.seen_any()));
    s.delete_task_rows(&t.id).await.unwrap();
    assert!(Store::from_pool(s.pool.clone())
        .await
        .unwrap()
        .load_subwork()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_pr_in_another_repo_is_linked_by_that_repo() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    let own = repo.full_name.clone().unwrap();
    let link = |pr| TaskPatch {
        pr: Some(pr),
        ..Default::default()
    };
    let up = TaskPr::new(Some(&own), "up/Stream", 7);
    let v = s.update_task(&t.id, &link(Some(up.clone()))).await.unwrap();
    assert_eq!((v.pr(), v.own_pr()), (Some(up.clone()), None));
    let (owner, name) = own.split_once('/').unwrap();
    let own_key = PrKey::new("github", owner, name, 7);
    let up_key = PrKey::new("github", "up", "stream", 7);
    assert_eq!(s.task_for_pr(&up_key).await.unwrap(), Some(t.id.clone()));
    assert_eq!(s.task_for_pr(&own_key).await.unwrap(), None);
    s.record_task_branch(&t.id, "a", Some(&up), &now())
        .await
        .unwrap();
    s.record_task_branch(&t.id, "a", None, &now())
        .await
        .unwrap();
    assert_eq!(s.task_branches(&t.id).await.unwrap()[0].pr(), Some(up));
    assert!(s.pr_touched_by_task(&up_key).await.unwrap());
    assert!(!s.pr_touched_by_task(&own_key).await.unwrap());

    // An unrelated update keeps the repo; a link to a PR of the task's own repo clears it.
    let v = s.update_task(&t.id, &TaskPatch::default()).await.unwrap();
    assert_eq!(v.pr_repo.as_deref(), Some("up/Stream"));
    let mine = TaskPr::new(Some(&own), &own.to_uppercase(), 7);
    let v = s.update_task(&t.id, &link(Some(mine))).await.unwrap();
    assert_eq!((v.pr_repo.as_deref(), v.own_pr()), (None, Some(7)));
    assert_eq!(s.task_for_pr(&own_key).await.unwrap(), Some(t.id.clone()));
    let v = s.update_task(&t.id, &link(None)).await.unwrap();
    assert_eq!(v.pr(), None);
}

#[tokio::test]
async fn task_branches_upsert_keep_the_pr_and_sort_newest_first() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    let t0 = now();
    let t1 = t0 + chrono::Duration::seconds(5);
    let t2 = t0 + chrono::Duration::seconds(9);
    s.record_task_branch(&t.id, "a", Some(&4.into()), &t0)
        .await
        .unwrap();
    s.record_task_branch(&t.id, "b", None, &t1).await.unwrap();
    // Seen again without a PR: the PR stays, last_seen moves.
    s.record_task_branch(&t.id, "a", None, &t2).await.unwrap();
    let v = s.task_branches(&t.id).await.unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!((v[0].branch.as_str(), v[0].pr_number), ("a", Some(4)));
    assert_eq!((v[0].first_seen, v[0].last_seen), (t0, t2));
    assert_eq!((v[1].branch.as_str(), v[1].pr_number), ("b", None));
    let full = repo.full_name.clone().unwrap();
    let (owner, name) = full.split_once('/').unwrap();
    let touched = |n| PrKey::new("github", owner, name, n);
    assert!(s.pr_touched_by_task(&touched(4)).await.unwrap());
    assert!(!s.pr_touched_by_task(&touched(5)).await.unwrap());
    s.delete_task_rows(&t.id).await.unwrap();
    assert!(s.task_branches(&t.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn shell_runs_are_transcript_entries_filled_from_their_rows() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "t").await;
    s.append_transcript(
        &t.id,
        None,
        TranscriptKind::System {
            level: orochi_core::transcript::SystemLevel::Info,
            text: "x".into(),
        },
    )
    .await
    .unwrap();
    let mut run = ShellRun {
        run_id: ShellRunId::new(),
        command: "echo hi".into(),
        cwd: "/w".into(),
        status: ShellStatus::Running,
        started_at: now(),
        finished_at: None,
        exit_code: None,
        signal: None,
        output: String::new(),
        output_bytes: 0,
        omitted_bytes: 0,
    };
    let e = s.insert_shell_run(&t.id, &run).await.unwrap();
    assert_eq!(e.seq, 2);
    assert!(e.session_id.is_none());
    // Output and status live in the row; reads see the latest.
    run.output = "hi\n".into();
    run.output_bytes = 3;
    s.update_shell_run(&run).await.unwrap();
    let got = s
        .get_shell_run_entry(&t.id, &run.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.kind, TranscriptKind::ShellRun(run.clone()));
    run.status = ShellStatus::Exited;
    run.exit_code = Some(3);
    run.finished_at = Some(now());
    s.update_shell_run(&run).await.unwrap();
    let list = s.list_transcript(&t.id, 0, None).await.unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].kind, TranscriptKind::ShellRun(run.clone()));
    assert_eq!(
        s.get_transcript_entry(&t.id, 2)
            .await
            .unwrap()
            .unwrap()
            .kind,
        TranscriptKind::ShellRun(run.clone())
    );
    // Unknown run / another task's run.
    assert!(s
        .get_shell_run_entry(&t.id, &ShellRunId::new())
        .await
        .unwrap()
        .is_none());
    let t2 = mk_task(&s, &repo, "t2").await;
    assert!(s
        .get_shell_run_entry(&t2.id, &run.run_id)
        .await
        .unwrap()
        .is_none());
    // A run left `running` by a dead daemon is marked killed.
    let mut r2 = run.clone();
    r2.run_id = ShellRunId::new();
    r2.status = ShellStatus::Running;
    r2.finished_at = None;
    r2.exit_code = None;
    s.insert_shell_run(&t2.id, &r2).await.unwrap();
    let stale = s.finish_stale_shell_runs().await.unwrap();
    assert_eq!(stale.len(), 1);
    match &stale[0].kind {
        TranscriptKind::ShellRun(r) => {
            assert_eq!(r.run_id, r2.run_id);
            assert_eq!(r.status, ShellStatus::Killed);
            assert!(r.finished_at.is_some());
        }
        k => panic!("{k:?}"),
    }
    assert!(s.finish_stale_shell_runs().await.unwrap().is_empty());
    // Deleting the task deletes its runs.
    s.delete_task_rows(&t2.id).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM shell_runs")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn migration_0025_tags_legacy_restart_messages() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "one").await;
    let user = |text: &str| json!({"type": "user_message", "text": text, "queued": false});
    let rows = [
        user("orochi is about to restart, which will kill this session's subagents"),
        user("orochi restarted as planned. Continue where you left off"),
        user("The orochi daemon restarted while you were working, which interrupted your turn."),
        user("The orochi daemon restarted while you were working, which interrupted your turn.\n\nThe restart also stopped these subagents / background jobs"),
        user("The orochi daemon restarted, which stopped these subagents / background jobs"),
        user("The pending orochi restart was cancelled. You may start"),
        user("please restart: orochi is about to restart, which will kill"),
        json!({"type": "system", "level": "warning", "text": "daemon restarted while a turn was in progress; resuming the turn"}),
        json!({"type": "system", "level": "error", "text": "daemon stopped unexpectedly while a turn was in progress; the turn was interrupted"}),
    ];
    for (i, k) in rows.iter().enumerate() {
        sqlx::query("INSERT INTO transcript (task_id, seq, session_id, ts, kind) VALUES (?, ?, NULL, '2026-01-01T00:00:00Z', ?)")
            .bind(t.id.as_str())
            .bind(i as i64 + 1)
            .bind(k.to_string())
            .execute(&s.pool)
            .await
            .unwrap();
    }
    // Already applied on open (to no rows): run it again over the legacy rows.
    sqlx::raw_sql(include_str!("../migrations/0025_restart_notices.sql"))
        .execute(&s.pool)
        .await
        .unwrap();
    let got: Vec<_> = s
        .list_transcript(&t.id, 0, None)
        .await
        .unwrap()
        .into_iter()
        .map(|e| match e.kind {
            TranscriptKind::UserMessage { notice, .. } => format!("{notice:?}"),
            TranscriptKind::System { level, .. } => format!("{level:?}"),
            k => panic!("{k:?}"),
        })
        .collect();
    assert_eq!(
        got,
        [
            "Some(RestartPending)",
            "Some(Restarted)",
            "Some(Restarted)",
            "Some(RestartStoppedWork)",
            "Some(RestartStoppedWork)",
            "Some(RestartCancelled)",
            "None",
            "Info",
            "Error",
        ]
    );
}

#[tokio::test]
async fn migration_0031_drops_remembered_allow_rules() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "one").await;
    // Put the table back as an older daemon left it, with a remembered command in it.
    // The migrations already dropped it on open.
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name='allow_rules'")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
    sqlx::raw_sql(
        "CREATE TABLE allow_rules (id INTEGER PRIMARY KEY AUTOINCREMENT, task_id TEXT NOT NULL,
         tool TEXT NOT NULL, pattern TEXT, created_at TEXT NOT NULL)",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO allow_rules (task_id,tool,pattern,created_at) VALUES (?, 'Bash', 'ls', '2026-01-01T00:00:00Z')")
        .bind(t.id.as_str())
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!("../migrations/0031_drop_allow_rules.sql"))
        .execute(&s.pool)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name='allow_rules'")
        .fetch_one(&s.pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "every remembered rule is gone with the table");
}

#[tokio::test]
async fn migration_0037_turns_held_report_items_into_assumed() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "one").await;
    // Rows as an older daemon wrote them: two `held` items (one a linked row) and a fixed one.
    for (id, kind, status, source) in [
        ("I1", "decision", "held", None),
        ("I2", "review", "held", Some("S1")),
        ("I3", "review", "fixed", None),
    ] {
        sqlx::query(
            "INSERT INTO report_items (id, task_id, kind, status, title, source_task_id,
             source_item_id, source_title, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(t.id.as_str())
        .bind(kind)
        .bind(status)
        .bind(format!("item {id}"))
        .bind(source.map(|_| "TS"))
        .bind(source)
        .bind(source.map(|_| "sub"))
        .bind(format!("2026-01-01T00:00:0{}Z", &id[1..]))
        .bind("2026-01-01T00:00:00Z")
        .execute(&s.pool)
        .await
        .unwrap();
    }
    // `held` no longer parses.
    assert!(s.list_report(&t.id).await.is_err());
    // Already applied on open (to no rows): run it again over the legacy rows.
    sqlx::raw_sql(include_str!(
        "../migrations/0037_report_held_to_assumed.sql"
    ))
    .execute(&s.pool)
    .await
    .unwrap();
    let got: Vec<_> = s
        .list_report(&t.id)
        .await
        .unwrap()
        .into_iter()
        .map(|i| (i.id.0, i.status))
        .collect();
    assert_eq!(
        got,
        [
            ("I1".to_string(), ReportStatus::Assumed),
            ("I2".to_string(), ReportStatus::Assumed),
            ("I3".to_string(), ReportStatus::Fixed),
        ]
    );
}

#[tokio::test]
async fn report_items_keep_proposed_and_assumed() {
    let (s, repo) = setup().await;
    let t = mk_task(&s, &repo, "one").await;
    for (n, status) in [ReportStatus::Proposed, ReportStatus::Assumed]
        .into_iter()
        .enumerate()
    {
        let at = now() + chrono::Duration::seconds(n as i64);
        s.insert_report_item(&ReportItem {
            id: ReportItemId::new(),
            task_id: t.id.clone(),
            kind: ReportKind::Decision,
            status,
            title: status.as_str().into(),
            detail: None,
            severity: None,
            refs: vec![],
            superseded_by: None,
            source: None,
            response: None,
            created_at: at,
            updated_at: at,
        })
        .await
        .unwrap();
    }
    let got: Vec<_> = s
        .list_report(&t.id)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.status)
        .collect();
    assert_eq!(got, [ReportStatus::Proposed, ReportStatus::Assumed]);
}

#[tokio::test]
async fn parent_hints_survive_a_reopen_and_go_with_the_task() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orochi.db");
    let s = Store::open(&path).await.unwrap();
    let repo = mk_repo(&s, "a", "git@x:o/a.git").await;
    let parent = mk_task(&s, &repo, "parent").await;
    let other = mk_task(&s, &repo, "other").await;
    s.add_parent_hint(&parent.id, "first").await.unwrap();
    s.add_parent_hint(&parent.id, "second").await.unwrap();
    s.add_parent_hint(&other.id, "elsewhere").await.unwrap();
    drop(s);

    let s = Store::open(&path).await.unwrap();
    assert_eq!(s.count_parent_hints(&parent.id).await.unwrap(), 2);
    assert_eq!(
        s.take_parent_hints(&parent.id).await.unwrap(),
        vec!["first".to_string(), "second".to_string()]
    );
    assert!(s.take_parent_hints(&parent.id).await.unwrap().is_empty());
    assert_eq!(s.count_parent_hints(&other.id).await.unwrap(), 1);
    s.delete_task_rows(&other.id).await.unwrap();
    assert_eq!(s.count_parent_hints(&other.id).await.unwrap(), 0);
}

#[tokio::test]
async fn session_owners_outlive_their_task_and_repo() {
    let (s, repo) = setup().await;
    let source = mk_task(&s, &repo, "source").await;
    let fork = mk_task(&s, &repo, "fork").await;
    let a = s.create_session(&source.id, "claude").await.unwrap();
    s.set_harness_session_id(&a.id, "h-a").await.unwrap();
    let b = s.create_session(&fork.id, "claude").await.unwrap();
    let from = orochi_core::ChainPoint {
        harness_session_id: "h-a".into(),
        message_uuid: "m".into(),
    };
    s.set_session_fork(&b.id, &from).await.unwrap();
    s.set_harness_session_id(&b.id, "h-b").await.unwrap();
    let owners = || async {
        let mut v: Vec<_> = s
            .harness_session_owners()
            .await
            .unwrap()
            .into_iter()
            .map(|o| (o.harness_session_id, o.task, o.gone_at.is_some()))
            .collect();
        v.sort_by_key(|o| (o.0.clone(), o.1 == fork.id));
        v
    };
    let want = |source_gone, fork_gone| {
        vec![
            ("h-a".to_string(), source.id.clone(), source_gone),
            ("h-a".to_string(), fork.id.clone(), fork_gone),
            ("h-b".to_string(), fork.id.clone(), fork_gone),
        ]
    };
    assert_eq!(owners().await, want(false, false));
    s.delete_task_rows(&source.id).await.unwrap();
    assert_eq!(owners().await, want(true, false));
    s.delete_repo(&repo.id).await.unwrap();
    assert_eq!(owners().await, want(true, true));
}
