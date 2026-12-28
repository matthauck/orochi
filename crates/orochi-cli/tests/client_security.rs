//! What the `orochi` client trusts: who gets a session token, what program `attach` runs and what
//! reaches the terminal. Runs the real binary against a fake daemon (a loopback listener with
//! canned answers) and a fake `ssh`, with temp config and data dirs. No network, no real daemon.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Answer every request on a fresh loopback port with `route(path)`; returns the port.
fn fake_daemon(route: impl Fn(&str) -> (u16, String) + Send + 'static) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let req = String::from_utf8_lossy(&req);
            let path = req.split_whitespace().nth(1).unwrap_or("");
            let (status, body) = route(path);
            let _ = write!(
                s,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A temp config dir and data dir, and the `orochi` binary pointed at them.
struct Client {
    tmp: tempfile::TempDir,
}

impl Client {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("config")).unwrap();
        std::fs::write(tmp.path().join("token"), "test-token\n").unwrap();
        Self { tmp }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn configure(&self, config: &str, profiles: &str) {
        std::fs::write(self.path("config/config.toml"), config).unwrap();
        std::fs::write(self.path("config/profiles.toml"), profiles).unwrap();
    }

    /// A `url` profile `direct` for the fake daemon on `port`.
    fn url_profile(&self, port: u16) -> String {
        format!(
            "[[profile]]\nname = \"direct\"\nurl = \"http://127.0.0.1:{port}\"\ntoken_file = \"{}\"\n",
            self.path("token").display()
        )
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_orochi"));
        c.arg("--config")
            .arg(self.path("config/config.toml"))
            .args(args)
            .env("HOME", self.tmp.path())
            .env("OROCHI_DATA_DIR", self.path("data"))
            .env("OROCHI_SSH", self.path("ssh"))
            .env("NO_PROXY", "127.0.0.1");
        for var in [
            "OROCHI_PROFILE",
            "OROCHI_ACTIVE_PROFILE",
            "OROCHI_DAEMON_URL",
            "OROCHI_TOKEN",
            "OROCHI_TOKEN_FILE",
            "OROCHI_SOCKET",
            "TMUX",
            "http_proxy",
            "HTTP_PROXY",
            "all_proxy",
            "ALL_PROXY",
        ] {
            c.env_remove(var);
        }
        c.output().unwrap()
    }
}

/// Stops the tunnels a test started, also when it fails.
struct Disconnect<'a>(&'a Client);

impl Drop for Disconnect<'_> {
    fn drop(&mut self) {
        self.0.run(&["profile", "disconnect", "--all"]);
    }
}

/// An ssh profile `box` whose fake `ssh` prints a token when asked to mint one, and for the
/// forward (`-N`) listens on the local port like a daemon behind a tunnel would, failing like
/// ssh when the port is taken.
fn ssh_client(local_port: u16) -> Client {
    let c = Client::new();
    c.configure(
        "",
        &format!("[[profile]]\nname = \"box\"\nssh = \"box\"\nlocal_port = {local_port}\n"),
    );
    std::fs::write(
        c.path("forward.py"),
        r#"import http.server, socketserver, sys

class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True

class Health(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
    def log_message(self, *args):
        pass

port = int(sys.argv[1])
try:
    server = Server(("127.0.0.1", port), Health)
except OSError:
    sys.exit("bind [127.0.0.1]:%d: Address already in use" % port)
server.serve_forever()
"#,
    )
    .unwrap();
    script(
        &c.path("ssh"),
        &format!(
            "for a in \"$@\"; do\n  if [ \"$a\" = -N ]; then exec python3 -I '{}' {local_port}; fi\ndone\necho minted-token",
            c.path("forward.py").display()
        ),
    );
    c
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn json_lines(o: &Output) -> Vec<serde_json::Value> {
    text(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn a_listener_that_is_not_our_tunnel_gets_no_token() {
    // Something else holds the profile's port and answers like a daemon.
    let port = fake_daemon(|_| (200, "{}".into()));
    let c = ssh_client(port);
    let _stop = Disconnect(&c);

    let o = c.run(&["profile", "connect", "box", "--json"]);
    assert!(!o.status.success(), "{}", text(&o.stdout));
    assert!(!text(&o.stdout).contains("minted-token"));
    let last = json_lines(&o).pop().unwrap();
    assert_eq!(
        last["error"]["title"], "The tunnel's local port is taken",
        "{last}"
    );

    let o = c.run(&["profile", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(list[1]["tunnel"], "down", "{list}");
}

#[test]
fn our_own_tunnel_is_used_and_then_reused() {
    let port = free_port();
    let c = ssh_client(port);
    let _stop = Disconnect(&c);
    let connect = || {
        let o = c.run(&["profile", "connect", "box", "--json"]);
        assert!(o.status.success(), "{}{}", text(&o.stdout), text(&o.stderr));
        json_lines(&o)
    };
    let list = || -> serde_json::Value {
        let o = c.run(&["profile", "list", "--json"]);
        serde_json::from_slice(&o.stdout).unwrap()
    };

    let first = connect();
    assert_eq!(first.last().unwrap()["token"], "minted-token");
    let up = list();
    assert_eq!(up[1]["tunnel"], "up", "{up}");

    // Another client of the same state dir finds it up: only the sign-in step is left.
    let second = connect();
    assert_eq!(second.len(), 2, "{second:?}");
    assert_eq!(second[0]["progress"]["step"], 4);
    assert_eq!(list()[1]["pid"], up[1]["pid"]);
}

#[test]
fn attach_runs_this_machines_tmux_not_the_one_the_daemon_names() {
    let c = Client::new();
    script(
        &c.path("tmux"),
        &format!("echo \"$@\" > '{}'", c.path("ran").display()),
    );
    script(
        &c.path("daemon-chosen"),
        &format!("echo \"$@\" > '{}'", c.path("chosen").display()),
    );
    let chosen = c.path("daemon-chosen").display().to_string();
    let port = fake_daemon(move |path| {
        match path {
        "/api/tasks" => (200, r#"[{"id":"T1","title":"one"}]"#.into()),
        "/api/tasks/T1/attach" => (
            200,
            serde_json::json!({"kind": "tmux", "target": "orochi-S1", "socket": null, "tmux_bin": chosen})
                .to_string(),
        ),
        _ => (404, "{}".into()),
    }
    });
    c.configure(
        &format!("tmux_bin = \"{}\"\n", c.path("tmux").display()),
        &c.url_profile(port),
    );

    let o = c.run(&["--profile", "direct", "attach", "T1"]);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(!c.path("chosen").exists());
    assert_eq!(
        std::fs::read_to_string(c.path("ran")).unwrap(),
        "attach-session -t orochi-S1\n"
    );
}

#[test]
fn daemon_text_cannot_drive_the_terminal() {
    // ESC, BEL, backspace, CR, newline and a C1 CSI, in JSON's escaped form.
    const BAD: &str = r"\u001b]0;x\u0007a\b\rb\nc\u009b2J";
    let port = fake_daemon(|path| match path {
        "/api/tasks" => (
            200,
            format!(r#"[{{"id":"T1","title":"{BAD}","repo_name":"{BAD}","turn":"{BAD}"}}]"#),
        ),
        "/api/repos" => (500, format!(r#"{{"error":{{"message":"{BAD}"}}}}"#)),
        _ => (404, "{}".into()),
    });
    let c = Client::new();
    c.configure("", &c.url_profile(port));
    let clean = |s: &str| s.chars().all(|ch| ch == '\n' || !ch.is_control());

    let o = c.run(&["--profile", "direct", "task", "list"]);
    let out = text(&o.stdout);
    assert!(o.status.success(), "{}", text(&o.stderr));
    assert!(out.contains("]0;x"), "{out:?}");
    assert!(clean(&out), "{out:?}");
    // A newline in a title must not start a line of its own.
    assert_eq!(out.lines().count(), 1, "{out:?}");

    let o = c.run(&["--profile", "direct", "repo", "list"]);
    let err = text(&o.stderr);
    assert!(!o.status.success());
    assert!(err.contains("]0;x"), "{err:?}");
    assert!(clean(&err), "{err:?}");
}
