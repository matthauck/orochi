//! `[ssh_agent]`: a task's agent socket, spoken to as ssh would (session-bind, then login
//! signatures). Uses `ssh-keygen -F` for the known_hosts lookup, like the daemon.

use orochi_core::config::SshAgentConfig;
use orochi_core::{Config, KeyState, TaskId};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use signature::{Signer, Verifier};
use ssh_agent_lib::agent::Session;
use ssh_agent_lib::client::Client;
use ssh_agent_lib::proto::extension::SessionBind;
use ssh_agent_lib::proto::{Extension, PublicCredential, SignRequest};
use ssh_key::{Algorithm, LineEnding, PrivateKey};
use std::path::Path;
use std::sync::Arc;

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519).unwrap()
}

fn write_key(dir: &Path, key: &PrivateKey, passphrase: &str) -> String {
    let enc = key
        .encrypt(&mut ssh_key::rand_core::OsRng, passphrase)
        .unwrap();
    let path = dir.join("orochi_ed25519");
    std::fs::write(&path, enc.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path.display().to_string()
}

/// `string session_id, byte SSH_MSG_USERAUTH_REQUEST, ...`
fn login_data(session_id: &[u8]) -> Vec<u8> {
    let mut d = (session_id.len() as u32).to_be_bytes().to_vec();
    d.extend_from_slice(session_id);
    d.push(50);
    d.extend_from_slice(b"\0\0\0\x03git");
    d
}

/// What ssh sends after the key exchange with a server whose host key is `host`.
fn bind(host: &PrivateKey, session_id: &[u8], forwarding: bool) -> Extension {
    let sig = host.try_sign(session_id).unwrap();
    Extension::new_message(SessionBind {
        host_key: host.public_key().key_data().clone(),
        session_id: session_id.to_vec(),
        signature: sig,
        is_forwarding: forwarding,
    })
    .unwrap()
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    key_file: String,
    key: PrivateKey,
    github: PrivateKey,
}

async fn setup() -> Env {
    // Short enough for socket paths under the data dir (macOS's $TMPDIR is not).
    let tmp = tempfile::Builder::new()
        .prefix("orochi-t")
        .tempdir_in("/tmp")
        .unwrap();
    setup_in(tmp).await
}

fn data_dir(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    tmp.path().join("data")
}

async fn setup_in(tmp: tempfile::TempDir) -> Env {
    let key = new_key();
    let key_file = write_key(tmp.path(), &key, "hunter2");
    let github = new_key();
    let known = tmp.path().join("known_hosts");
    std::fs::write(
        &known,
        format!("github.com {}\n", github.public_key().to_openssh().unwrap()),
    )
    .unwrap();
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(data_dir(&tmp)),
        ssh_agent: Some(SshAgentConfig {
            key_file: key_file.clone(),
            hosts: vec!["github.com".into()],
            enabled: true,
            ..SshAgentConfig::default()
        }),
        ..Config::default()
    };
    let info = DaemonInfo {
        data_dir: data_dir(&tmp),
        socket_path: data_dir(&tmp).join("orochi.sock"),
        url: "http://127.0.0.1:0".into(),
        web_dir: None,
    };
    let state = AppState::with_session(
        config,
        Store::open_in_memory().await.unwrap(),
        Arc::new(FakeHarness::new()),
        "t".into(),
        info,
    );
    state.set_known_hosts_files(vec![known]);
    Env {
        _tmp: tmp,
        state,
        key_file,
        key,
        github,
    }
}

async fn connect(path: &Path) -> Client<tokio::net::UnixStream> {
    Client::new(tokio::net::UnixStream::connect(path).await.unwrap())
}

fn sign_req(key: &PrivateKey, data: Vec<u8>) -> SignRequest {
    SignRequest {
        credential: PublicCredential::Key(key.public_key().key_data().clone()),
        data,
        flags: 0,
    }
}

#[tokio::test]
async fn signs_only_bound_logins_to_allowed_hosts_once_unlocked() {
    let e = setup().await;
    let task = TaskId::new();
    let sock = e.state.ssh_agent_socket(&task).await.expect("socket");
    assert_eq!(
        e.state.ssh_agent_socket(&task).await.as_deref(),
        Some(sock.as_path()),
        "one socket per task"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(sock.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);

    let mut c = connect(&sock).await;
    // Listed while locked, so ssh offers it (and the task hears to unlock it).
    let ids = c.request_identities().await.unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].comment, "orochi");

    c.extension(bind(&e.github, b"sess-1", false))
        .await
        .unwrap();
    assert!(
        c.sign(sign_req(&e.key, login_data(b"sess-1")))
            .await
            .is_err(),
        "locked"
    );
    let st = e
        .state
        .unlock_key(&e.key_file, "hunter2".into())
        .await
        .unwrap();
    assert_eq!(st.state, KeyState::Unlocked);

    let data = login_data(b"sess-1");
    let sig = c
        .sign(sign_req(&e.key, data.clone()))
        .await
        .expect("signed");
    Verifier::verify(e.key.public_key().key_data(), &data, &sig).expect("valid signature");

    // Not a login (e.g. commit signing).
    assert!(c
        .sign(sign_req(&e.key, b"SSHSIG...".to_vec()))
        .await
        .is_err());
    // A login on a session ssh never bound.
    assert!(c
        .sign(sign_req(&e.key, login_data(b"sess-2")))
        .await
        .is_err());
    // Another key.
    assert!(c
        .sign(sign_req(&new_key(), login_data(b"sess-1")))
        .await
        .is_err());

    // A host that is not github.com in known_hosts.
    let mut c = connect(&sock).await;
    c.extension(bind(&new_key(), b"sess-3", false))
        .await
        .unwrap();
    assert!(c
        .sign(sign_req(&e.key, login_data(b"sess-3")))
        .await
        .is_err());

    // A bind whose signature does not match is refused outright.
    let mut c = connect(&sock).await;
    let forged = Extension::new_message(SessionBind {
        host_key: e.github.public_key().key_data().clone(),
        session_id: b"sess-4".to_vec(),
        signature: new_key().try_sign(b"sess-4").unwrap(),
        is_forwarding: false,
    })
    .unwrap();
    assert!(c.extension(forged).await.is_err());
    assert!(c
        .sign(sign_req(&e.key, login_data(b"sess-4")))
        .await
        .is_err());

    // Through a forwarded agent.
    let mut c = connect(&sock).await;
    c.extension(bind(&e.github, b"fwd", true)).await.unwrap();
    c.extension(bind(&e.github, b"sess-5", false))
        .await
        .unwrap();
    assert!(c
        .sign(sign_req(&e.key, login_data(b"sess-5")))
        .await
        .is_err());

    // Each task has its own socket; closing one leaves the others.
    let other = e.state.ssh_agent_socket(&TaskId::new()).await.unwrap();
    assert_ne!(other, sock);
}

#[tokio::test]
async fn reloading_other_settings_keeps_the_key_unlocked() {
    let e = setup().await;
    e.state.start_ssh_agent().await;
    e.state
        .unlock_key(&e.key_file, "hunter2".into())
        .await
        .unwrap();
    let mut cfg = (*e.state.config()).clone();
    cfg.ssh_agent.as_mut().unwrap().hosts = vec!["github.com".into(), "gitlab.com".into()];
    e.state.set_config(cfg.clone());
    e.state.start_ssh_agent().await;
    assert_eq!(
        e.state.keys.status(&e.key_file).unwrap().state,
        KeyState::Unlocked
    );
    // Turning the agent off lets the key go.
    cfg.ssh_agent = None;
    e.state.set_config(cfg);
    e.state.start_ssh_agent().await;
    assert!(e.state.keys.status(&e.key_file).is_none());
    orochi_git::set_ssh_auth_sock(None);
}

#[tokio::test]
async fn no_socket_without_ssh_agent_config() {
    let e = setup().await;
    let mut cfg = (*e.state.config()).clone();
    cfg.ssh_agent = None;
    e.state.set_config(cfg);
    assert!(e.state.ssh_agent_socket(&TaskId::new()).await.is_none());
}

/// A data dir too long for socket paths: no agent, and nothing made outside the data dir.
#[tokio::test]
async fn no_socket_when_the_data_dir_path_is_too_long() {
    let tmp = tempfile::Builder::new()
        .prefix(&format!("orochi-t-{}", "x".repeat(80)))
        .tempdir_in("/tmp")
        .unwrap();
    let e = setup_in(tmp).await;
    assert!(e.state.ssh_agent_socket(&TaskId::new()).await.is_none());
    assert!(!e.state.info.data_dir.join("ssh-agent").exists());
    // The old fallback was `/tmp/orochi-<uid>/ssh-agent-<hash>`.
    // SAFETY: geteuid has no preconditions.
    let shared = format!("/tmp/orochi-{}", unsafe { libc::geteuid() });
    let planted: Vec<_> = std::fs::read_dir(shared)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("ssh-agent"))
        .collect();
    assert!(planted.is_empty(), "made outside the data dir: {planted:?}");
}

/// A planted symlink in place of the socket directory is refused.
#[tokio::test]
async fn refuses_a_symlinked_socket_dir() {
    let e = setup().await;
    let elsewhere = e._tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(&e.state.info.data_dir).unwrap();
    std::os::unix::fs::symlink(&elsewhere, e.state.info.data_dir.join("ssh-agent")).unwrap();
    assert!(e.state.ssh_agent_socket(&TaskId::new()).await.is_none());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

/// Real OpenSSH end to end: a throwaway `sshd` on localhost, `ssh` logging in through a task's
/// socket. Needs `/usr/sbin/sshd` runnable as this user, so it is not run by default:
/// `cargo test -p orochi-daemon --test ssh_agent -- --ignored`.
#[tokio::test]
#[ignore]
async fn real_ssh_logs_in_through_the_task_socket() {
    use std::process::Command;
    let e = setup().await;
    let dir = e._tmp.path();
    let host = new_key();
    let host_file = dir.join("host_ed25519");
    std::fs::write(
        &host_file,
        host.to_openssh(LineEnding::LF).unwrap().as_bytes(),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&host_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let authorized = dir.join("authorized_keys");
    std::fs::write(&authorized, e.key.public_key().to_openssh().unwrap()).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let sshd_config = dir.join("sshd_config");
    std::fs::write(
        &sshd_config,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nPidFile {}\nUsePAM no\nStrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n",
            host_file.display(),
            authorized.display(),
            dir.join("sshd.pid").display()
        ),
    )
    .unwrap();
    /// Kills and reaps sshd however the test ends.
    struct Reap(std::process::Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let _sshd = Reap(
        Command::new("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(&sshd_config)
            .spawn()
            .expect("sshd"),
    );
    // known_hosts names it "[127.0.0.1]:port"; only that host is allowed.
    let host_name = format!("[127.0.0.1]:{port}");
    let known = dir.join("known_hosts");
    std::fs::write(
        &known,
        format!("{host_name} {}\n", host.public_key().to_openssh().unwrap()),
    )
    .unwrap();
    e.state.set_known_hosts_files(vec![known.clone()]);
    let mut cfg = (*e.state.config()).clone();
    cfg.ssh_agent.as_mut().unwrap().hosts = vec![host_name.clone()];
    e.state.set_config(cfg);

    let sock = e.state.ssh_agent_socket(&TaskId::new()).await.unwrap();
    let ssh = |sock: &Path| {
        let (sock, known) = (sock.to_path_buf(), known.clone());
        tokio::task::spawn_blocking(move || {
            Command::new("ssh")
                .env("SSH_AUTH_SOCK", &sock)
                .args([
                    "-F",
                    "/dev/null",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=5",
                ])
                .arg("-o")
                .arg(format!("UserKnownHostsFile={}", known.display()))
                .args(["-o", "IdentityFile=/dev/null", "-p", &port.to_string()])
                .args(["127.0.0.1", "echo", "logged-in"])
                .output()
                .unwrap()
        })
    };
    // sshd needs a moment to listen.
    let mut out = None;
    for _ in 0..50 {
        let o = ssh(&sock).await.unwrap();
        let err = String::from_utf8_lossy(&o.stderr).to_string();
        if !err.contains("Connection refused") {
            out = Some(o);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let locked = out.expect("sshd listened");
    assert!(!locked.status.success(), "locked key: no login");

    e.state
        .unlock_key(&e.key_file, "hunter2".into())
        .await
        .unwrap();
    let o = ssh(&sock).await.unwrap();
    assert!(
        o.status.success(),
        "ssh failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "logged-in");
}

/// A task with an untrusted checkout is served nothing, even over a connection made before it
/// turned so.
#[tokio::test]
async fn an_untrusted_task_gets_no_key_and_no_signature() {
    let e = setup().await;
    let repo = orochi_core::Repo {
        id: orochi_core::RepoId::new(),
        name: "r".into(),
        full_name: None,
        root_path: "/nonexistent".into(),
        bare_path: "/nonexistent/.bare".into(),
        remote_url: "git@github.com:a/b".into(),
        default_branch: "main".into(),
        forge_id: None,
        pool_size: 1,
        created_at: orochi_core::now(),
        clone: None,
    };
    e.state.store.insert_repo(&repo).await.unwrap();
    let new = orochi_store::NewTask::new(repo.id, "t", orochi_core::TaskKind::Work);
    let task = e.state.store.create_task(&new).await.unwrap();

    let sock = e.state.ssh_agent_socket(&task.id).await.expect("socket");
    e.state
        .unlock_key(&e.key_file, "hunter2".into())
        .await
        .unwrap();
    let mut c = connect(&sock).await;
    c.extension(bind(&e.github, b"sess", false)).await.unwrap();
    assert_eq!(c.request_identities().await.unwrap().len(), 1);
    c.sign(sign_req(&e.key, login_data(b"sess"))).await.unwrap();

    e.state.store.set_task_untrusted(&task.id).await.unwrap();
    assert!(c.request_identities().await.unwrap().is_empty());
    assert!(c.sign(sign_req(&e.key, login_data(b"sess"))).await.is_err());
}
