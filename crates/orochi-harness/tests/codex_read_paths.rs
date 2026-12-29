//! Codex's auto-approved read-only commands read only inside the places the session works in.

use orochi_harness::codex::cmdpolicy::{CommandPolicy, Verdict};
use orochi_harness::codex::readpaths::ReadScope;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// A clone with two worktrees, a home with the tool directories and some logins, the task's
/// attachments and a directory that belongs to none of them.
struct World {
    _tmp: tempfile::TempDir,
    top: PathBuf,
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let top = std::fs::canonicalize(tmp.path()).unwrap();
        let w = World { _tmp: tmp, top };
        for f in [
            "outside/secret.txt",
            "attach/notes.txt",
            "home/.ssh/id_ed25519",
            "home/.cargo/credentials.toml",
            "home/.cargo/registry/src/index/serde-1.0/src/lib.rs",
            "home/.cargo/git/checkouts/dep/abc/src/lib.rs",
            "home/.rustup/settings.toml",
            "home/.rustup/toolchains/stable/bin/rustc",
            "home/.rustup/toolchains/stable/lib/rustlib/src/rust/library/core.rs",
            "home/go/pkg/mod/x@v1/a.go",
            "home/.codex/auth.json",
            "home/.codex/config.toml",
            "home/.codex/skills/demo/SKILL.md",
            "home/.agents/token",
            "home/.agents/skills/other/SKILL.md",
            "clone/.bare/config",
            "clone/.bare/HEAD",
            "clone/wt/main/README.md",
            "clone/wt/01/Cargo.toml",
            "clone/wt/01/a",
            "clone/wt/01/b",
            "clone/wt/01/src/main.rs",
            "clone/wt/01/crates/foo/lib.rs",
        ] {
            w.write(f, "x");
        }
        w.write("clone/.git", "gitdir: ./.bare");
        w.write("clone/.bare/worktrees/01/commondir", "../..");
        let admin = w.path("clone/.bare/worktrees/01");
        w.write("clone/wt/01/.git", &format!("gitdir: {admin}"));
        // A link out of the checkout to a directory, one to a file, and one that stays in.
        w.link("outside", "clone/wt/01/out_link");
        w.link("home/.ssh/id_ed25519", "clone/wt/01/key_link");
        w.link("clone/wt/01/src", "clone/wt/01/in_link");
        // The clone under another name, as `/tmp` is on macOS.
        w.link("clone", "alias");
        w
    }

    fn write(&self, rel: &str, text: &str) {
        let p = self.top.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn link(&self, to: &str, at: &str) {
        symlink(self.top.join(to), self.top.join(at)).unwrap();
    }

    fn path(&self, rel: &str) -> String {
        self.top.join(rel).display().to_string()
    }

    fn cwd(&self) -> PathBuf {
        self.top.join("clone/wt/01")
    }

    fn policy_with(&self, trusted: bool, env: &[(&str, &str)]) -> CommandPolicy {
        let home = self.path("home");
        let dirs = [self.cwd(), self.top.join("clone"), self.top.join("attach")];
        CommandPolicy {
            user_dir: self.top.join("claude"),
            trusted,
            scope: ReadScope::new(&dirs, |k| {
                let set = env.iter().find(|(n, _)| *n == k);
                set.map(|(_, v)| v.to_string())
                    .or_else(|| (k == "HOME").then(|| home.clone()))
            }),
        }
    }

    fn policy(&self) -> CommandPolicy {
        self.policy_with(true, &[])
    }

    /// `{out}` and friends in a case stand for the fixture's directories.
    fn fill(&self, s: &str) -> String {
        [
            ("{wt}", "clone/wt/01"),
            ("{main}", "clone/wt/main"),
            ("{clone}", "clone"),
            ("{alias}", "alias"),
            ("{attach}", "attach"),
            ("{out}", "outside"),
            ("{home}", "home"),
        ]
        .iter()
        .fold(s.to_string(), |s, (k, v)| s.replace(k, &self.path(v)))
    }

    #[track_caller]
    fn check(&self, policy: &CommandPolicy, cwd: &Path, free: bool, cases: &[&str]) {
        let mut wrong = Vec::new();
        for case in cases {
            let script = self.fill(case);
            let command = format!("/bin/zsh -lc '{}'", script.replace('\'', "'\\''"));
            let v = policy.evaluate(&command, cwd);
            let want = if free {
                Verdict::Allow("read-only".into())
            } else {
                Verdict::Prompt
            };
            if v != want {
                wrong.push(format!("{case} -> {v:?}"));
            }
        }
        assert!(wrong.is_empty(), "free = {free}:\n{}", wrong.join("\n"));
    }

    #[track_caller]
    fn free(&self, cases: &[&str]) {
        self.check(&self.policy(), &self.cwd(), true, cases);
    }

    #[track_caller]
    fn asks(&self, cases: &[&str]) {
        self.check(&self.policy(), &self.cwd(), false, cases);
    }
}

#[test]
fn everyday_commands_stay_automatic() {
    World::new().free(&[
        "git status",
        "git log --oneline -5 | head -20",
        "git diff",
        "git diff HEAD~1 -- src",
        "git show HEAD:src/main.rs",
        "git log main..HEAD --format=%h/%s",
        "git log origin/main...HEAD",
        "git log --grep /etc/passwd",
        "git log -S /api/tasks",
        "git log -L '/fn main/,+5:src/main.rs'",
        "git blame -L 1,5 src/main.rs",
        "git log --since='2 weeks' --color=auto",
        "rg foo",
        "rg foo src crates",
        "rg -n /api/tasks src",
        "rg -e /etc/passwd src",
        "rg -A 3 -B2 -g '*.rs' --glob '!target/**' foo",
        "rg --files",
        "rg foo src | head -5",
        "grep -rn /etc/ src",
        "grep -rn --include='*.rs' --exclude-dir=target foo .",
        "grep -n -e /usr src/main.rs",
        "grep -eERROR a",
        "ls",
        "ls src",
        "ls -la src crates",
        "ls -lT src",
        "sed -n '1,80p' Cargo.toml",
        "cat a b | head",
        "for f in a b; do sed -n '1,5p' \"$f\"; done",
        "for f in a b; do echo \"--- $f ---\"; cat \"$f\"; done",
        "for f in src/*.rs crates/*/lib.rs; do wc -l \"$f\"; done",
        "head -n 5 src/main.rs; tail -n5 a",
        "wc -l src/*.rs",
        "cat src/**/*.rs",
        "find . -name '*.rs' -not -path './target/*'",
        "find src crates -type f -newer Cargo.toml -maxdepth 2",
        "tree -L 2 -I 'target|node_modules'",
        "awk -F: '{print $1}' x=1 a",
        "test -f Cargo.toml && echo yes",
        "[ -n \"$x\" ] && echo \"$x\"",
        "[ \"$x\" = /etc/passwd ]; echo $?",
        "echo \"$HOME\" *.toml",
        "printf '%s\\n' \"$x\"",
        "pwd; which cargo; date +%s; env",
        "cat \"$PWD/Cargo.toml\"",
        "ls . 2>/dev/null",
    ]);
}

#[test]
fn every_allowed_root_can_be_read_by_name() {
    World::new().free(&[
        "cat {wt}/src/main.rs",
        "cat {main}/README.md",
        "cat ../main/README.md",
        "ls {clone} ../..",
        "cat {clone}/.bare/config",
        "cat {alias}/wt/01/src/main.rs",
        "cat {attach}/notes.txt",
        "cat ~/.cargo/registry/src/index/serde-1.0/src/lib.rs",
        "rg foo ~/.cargo/registry/src/*/serde-*/src",
        "rg foo ~/.cargo/git/checkouts",
        "cat $HOME/.rustup/toolchains/stable/lib/rustlib/src/rust/library/core.rs",
        "cat {home}/go/pkg/mod/x@v1/a.go",
        "cat ~/.codex/skills/demo/SKILL.md",
        "sed -n '1,9p' \"$HOME/.agents/skills/other/SKILL.md\"",
        "cat /dev/null - a",
        "wc -l /dev/stdin",
        "cat in_link/main.rs",
        "ls in_link",
    ]);
}

#[test]
fn paths_outside_the_roots_ask() {
    World::new().asks(&[
        "cat /etc/hosts",
        "cat {out}/secret.txt",
        "cat ../../../outside/secret.txt",
        "ls ../../..",
        "ls /",
        "ls ~",
        "cat ~/.ssh/id_ed25519",
        "cat \"$HOME/.ssh/id_ed25519\"",
        "cat $HOME/.ssh/id_ed25519",
        "cat ~nobody/x",
        "cat =ls",
        "rg foo /",
        "rg foo ~",
        "rg foo src {out}",
        "grep -rn foo {home}",
        "head -5 a {out}/secret.txt",
        "wc -l {out}/*",
        "stat {out}/secret.txt",
        "file {out}/secret.txt",
        "tree {out}",
        "find {out} -name x",
        "find . {out}",
        "sed -n 1p {out}/secret.txt",
        "sed -n -e 1p {out}/secret.txt",
        "awk '{print}' {out}/secret.txt",
        "test -f {out}/secret.txt",
        "[ -f /etc/hosts ]",
        "[ a -nt /etc/hosts ]",
        "which /etc/hosts",
        "git diff {out}/secret.txt a",
        "git diff ../../../outside/secret.txt /dev/null",
    ]);
}

#[test]
fn what_is_beside_the_tool_directories_asks() {
    World::new().asks(&[
        "cat ~/.cargo/credentials.toml",
        "cat ~/.cargo/registry/src/../../credentials.toml",
        "cat ~/.rustup/settings.toml",
        "cat ~/.rustup/toolchains/stable/bin/rustc",
        "cat ~/.codex/auth.json",
        "cat ~/.codex/config.toml",
        "cat ~/.codex/skills/../auth.json",
        "cat ~/.codex/skills/demo/../../auth.json",
        "ls ~/.codex",
        "ls ~/.codex/skills/..",
        "rg key ~/.codex",
        "cat ~/.agents/token",
        "cat ~/.agents/skills/../token",
        "cat ~/.codex/skills/*/../../auth.json",
    ]);
}

#[test]
fn a_link_is_judged_by_where_it_leads() {
    let w = World::new();
    w.asks(&[
        "cat key_link",
        "cat out_link/secret.txt",
        "ls out_link",
        "head out_link/*",
        "cat */secret.txt",
        "cat *_link",
        "wc -l *",
        "cat in_link/../../../../outside/secret.txt",
        "rg foo out_link",
        "for f in a key_link; do cat \"$f\"; done",
    ]);
    // A link inside a skill that leads out, a skill folder that is one, and a `skills` that is.
    w.link("outside", "home/.codex/skills/demo/more");
    w.link("outside", "home/.codex/skills/linked");
    w.asks(&[
        "cat ~/.codex/skills/demo/more/secret.txt",
        "cat ~/.codex/skills/linked/secret.txt",
    ]);
    std::fs::remove_dir_all(w.path("home/.agents/skills")).unwrap();
    w.link("outside", "home/.agents/skills");
    w.asks(&[
        "cat ~/.agents/skills/secret.txt",
        "cat {out}/secret.txt",
        "ls ~/.agents/skills/",
    ]);
}

#[test]
fn what_cannot_be_told_asks() {
    World::new().asks(&[
        "cat $x",
        "cat \"$f\"",
        "cat \"$x\"/a",
        "ls $dir | wc -l",
        "test -f \"$f\"",
        "echo $x",
        "git diff \"$x\" a",
        "find . -newer \"$x\"",
        "for f in \"$x\"; do cat \"$f\"; done",
        "for f in a {out}/secret.txt; do cat \"$f\"; done",
        "for f in 'a /etc/hosts'; do cat $f; done",
        "for f in ~/.ssh/*; do echo \"$f\"; done",
        "for p in '/etc/*'; do echo $p; done",
        "echo ~/.ssh/*",
        "printf '%s\\n' ../../../outside/*",
        "cat < a",
        "cat < /dev/null",
    ]);
}

#[test]
fn options_that_name_files_or_follow_links() {
    World::new().asks(&[
        "grep -f /etc/hosts a",
        "grep -f/etc/hosts a",
        "grep --file=/etc/hosts a",
        "grep --file=key_link a",
        "grep --fil /etc/hosts a",
        "grep --exclude-from=/etc/hosts x a",
        "grep --context x /etc/hosts",
        "grep --unknown /etc/hosts a",
        "grep -R foo .",
        "grep -rnS foo .",
        "grep --dereference-recursive foo .",
        "rg -L foo",
        "rg --follow foo",
        "rg -f /etc/hosts",
        "rg --ignore-file /etc/hosts foo",
        "rg --ignore-file=key_link foo",
        "find -L . -name x",
        "find -LE . -name x",
        "find . -follow",
        "find -f /etc -name x",
        "find . -samefile ~/.ssh/id_ed25519",
        "find . -newer /etc/hosts",
        "find . -files0-from a",
        "tree -l",
        "tree -al src",
        "tree --gitfile=/etc/hosts",
        "tree --infofile=key_link",
        "ls -RL .",
        "ls -lR --dereference",
        "file -f a",
        "file -fa",
        "file -m /etc/magic a",
        "file -m/etc/magic a",
        "file -bm /etc/magic a",
        "file --magic-file=a:/etc/magic a",
        "wc --files0-from=a",
        "wc --files0-f a",
        "wc -l -*",
        "date -f /etc/hosts",
        "date -f/etc/hosts",
        "date --file=key_link",
        "date -r ~/.ssh/id_ed25519",
        "git blame --contents /etc/hosts src/main.rs",
        "git blame --contents=key_link src/main.rs",
        "git blame -S /etc/hosts src/main.rs",
        "git blame -S/etc/hosts src/main.rs",
        "git blame -wS/etc/hosts src/main.rs",
        "git diff -O/etc/hosts",
        "git ls-files -X /etc/hosts",
        "git ls-files -zX/etc/hosts",
        "git -C {main} status",
        "git --git-dir={clone}/.bare log",
        "awk 'BEGIN{ARGV[1]=\"/etc/hosts\";ARGC=2}{print}'",
        "awk '{print}' {out}/secret.txt x=1",
    ]);
}

#[test]
fn a_file_named_like_an_option_stops_a_glob() {
    let w = World::new();
    w.free(&["cd src && wc -l *"]);
    w.write("clone/wt/01/src/--files0-from=a", "x");
    w.asks(&["cd src && wc -l *"]);
}

#[test]
fn cd_is_followed() {
    let w = World::new();
    w.free(&[
        "cd src && ls",
        "cd crates/foo && cat ../../Cargo.toml && ls",
        "cd {main} && git log -1",
        "cd src; cat main.rs; ls",
        "cd src && cd ../.. && ls",
        "cd in_link && cat main.rs",
        "cd ~/.codex/skills/demo && cat SKILL.md",
        "test -d src && cd src; ls",
    ]);
    w.asks(&[
        "cd /etc && ls",
        "cd /etc; cat hosts",
        "cd /etc && pwd",
        "cd ~ && cat .ssh/id_ed25519",
        "cd out_link && ls",
        // The shell takes `..` off the name; the kernel follows the link first.
        "cd out_link/.. && ls",
        "cd ../../.. && cat outside/secret.txt",
        "cd src && cat ../../../../outside/secret.txt",
        "cd",
        "cd -",
        "cd \"$x\" && ls",
        "cd nowhere; cat a",
        "cd src || cat a",
        "cd src | cat",
        "if [ -d src ]; then cd src; fi",
        "for d in src crates; do cd $d; ls; done",
        "cd -P src",
    ]);
    // `CDPATH` may send a bare name elsewhere.
    let cdpath = w.policy_with(true, &[("CDPATH", "/somewhere")]);
    w.check(&cdpath, &w.cwd(), false, &["cd src && ls"]);
    w.check(
        &cdpath,
        &w.cwd(),
        true,
        &["cd ./src && ls", "cd {wt}/src && ls"],
    );
}

#[test]
fn the_directory_the_command_runs_in_counts() {
    let w = World::new();
    let p = w.policy();
    let out = w.top.join("outside");
    w.check(
        &p,
        &out,
        false,
        &["ls", "rg foo", "git status", "find -name x"],
    );
    w.check(
        &p,
        &out,
        false,
        &["cat secret.txt", "grep -r foo", "tree -L 1"],
    );
    w.check(&p, &out, true, &["pwd", "cat {wt}/Cargo.toml", "echo hi"]);
    // Reached through a link, it is where the link leads.
    let alias = w.top.join("alias/wt/01");
    w.check(
        &p,
        &alias,
        true,
        &["ls", "cat Cargo.toml ../main/README.md"],
    );
    w.check(&p, &w.top.join("clone/wt/01/out_link"), false, &["ls"]);
    // The clone root, where a session starts.
    w.check(
        &p,
        &w.top.join("clone"),
        true,
        &["git status", "ls wt/main"],
    );
}

#[test]
fn git_reads_only_a_git_dir_inside() {
    let w = World::new();
    w.write("outside/admin/HEAD", "x");
    let gitdir = format!("gitdir: {}", w.path("outside/admin"));
    w.write("clone/wt/01/sub/.git", &gitdir);
    w.asks(&["cd sub && git log", "cd sub; git status"]);
    w.check(&w.policy(), &w.cwd().join("sub"), false, &["git log"]);
}

#[test]
fn cd_into_a_repository_carried_in_the_checkout_does_not_free_git() {
    let w = World::new();
    w.write("clone/wt/01/nested/.git/HEAD", "x");
    w.free(&["cd nested && ls"]);
    w.asks(&["cd nested && git status", "cd nested; git log"]);
}

#[test]
fn an_untrusted_task_is_held_to_the_same_roots() {
    let w = World::new();
    let p = w.policy_with(false, &[]);
    w.check(&p, &w.cwd(), true, &["cat a", "git status"]);
    w.check(&p, &w.cwd(), false, &["cat key_link", "cat /etc/hosts"]);
}

#[test]
fn a_moved_tool_directory_is_followed_but_never_opens_the_home_directory() {
    let w = World::new();
    w.write("tools/registry/src/x.rs", "x");
    let moved = w.path("tools");
    let p = w.policy_with(true, &[("CARGO_HOME", &moved), ("CODEX_HOME", &moved)]);
    w.write("tools/skills/s/SKILL.md", "x");
    w.write("tools/auth.json", "x");
    w.check(
        &p,
        &w.cwd(),
        true,
        &[
            "cat {home}/../tools/registry/src/x.rs",
            "cat {home}/../tools/skills/s/SKILL.md",
        ],
    );
    w.check(
        &p,
        &w.cwd(),
        false,
        &[
            "cat {home}/../tools/auth.json",
            "cat ~/.cargo/registry/src/index/serde-1.0/src/lib.rs",
            "cat ~/.codex/skills/demo/SKILL.md",
        ],
    );
    let home = w.path("home");
    for wide in ["/", home.as_str()] {
        let p = w.policy_with(true, &[("GOMODCACHE", wide)]);
        w.check(&p, &w.cwd(), false, &["cat ~/.ssh/id_ed25519"]);
    }
}

#[test]
fn the_users_rules_still_decide() {
    let w = World::new();
    w.write(
        "claude/settings.json",
        r#"{"permissions":{"allow":["Bash(cat:*)","Bash(cd:*)","Bash(pushd:*)"],
            "deny":["Bash(head:*)"],"ask":["Bash(tail:*)"]}}"#,
    );
    let p = w.policy();
    let eval = |s: &str| p.evaluate(&w.fill(s), &w.cwd());
    let cat = Verdict::Allow("Bash(cat:*)".into());
    assert_eq!(eval("cat /etc/hosts"), cat);
    assert_eq!(eval("cat key_link | wc"), cat);
    assert_eq!(eval("head a"), Verdict::Deny("Bash(head:*)".into()));
    assert_eq!(eval("tail a"), Verdict::Prompt);
    // An allowed `cd` still moves what the next command reads.
    let cd = Verdict::Allow("Bash(cd:*)".into());
    assert_eq!(eval("cd /etc && pwd"), cd);
    assert_eq!(eval("cd /etc && ls"), Verdict::Prompt);
    assert_eq!(eval("cd \"$x\"; ls"), Verdict::Prompt);
    assert_eq!(eval("pushd /etc; ls"), Verdict::Prompt);
}
