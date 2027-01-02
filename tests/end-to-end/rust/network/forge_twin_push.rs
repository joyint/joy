// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The https twin, pushed over for real. The budget suite's counting server
//! answers only `git-upload-pack`; this one adds the `git-receive-pack` half:
//! it advertises `report-status`, reads the command list and packfile, indexes
//! the pack into the bare repository with libgit2's writer, moves the refs and
//! answers `ok` or `ng` per ref. No network or forge needed.
//!
//! Own process, since it arranges process state (HOME, `SSH_AUTH_SOCK` so the
//! ssh probe finds nothing as on a Windows desktop, the registered plugin,
//! joy's state file, the throttle's gap table).

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use joy_core::host::HostKind;
use joy_core::plugins::remote::{
    self, Access, Account, Asking, Credential, Refusal, Release, RemotePlugin, RemotePlugins,
    Repositories,
};
use joy_core::plugins::Error;
use joy_core::vcs::contact;
use joy_core::vcs::forge::{self, Auth};
use joy_core::vcs::resolver::{self, HostMemory, TransportState};

/// Everything below is process state; one case at a time.
fn lock() -> MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Ok,
    Rejected(&'static str),
}

struct Server {
    port: u16,
    requests: Arc<AtomicUsize>,
    pushes: Arc<AtomicUsize>,
    /// A status the forge answers every authenticated request with,
    /// instead of serving it. 0 is "serve it".
    refuse: Arc<AtomicUsize>,
    /// The passwords this forge answers 401 to, whatever else arrives with
    /// them: a stale token still presented by a leg that has not heard of the
    /// renewal, and (where a renewal does not cure it) the renewed one. Empty
    /// means every presented password authenticates.
    revoke: Arc<Mutex<std::collections::HashSet<String>>>,
}

impl Server {
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }

    /// Answer 401 to exactly this token from now on: the 401-renew-retry needs
    /// a forge that refuses the SPECIFIC stale token and nothing else. A second
    /// revoked token keeps the first revoked, so a case can prove a renewal
    /// that does NOT cure the 401. Named "token" because CodeQL reads a
    /// parameter called password as a hard-coded credential.
    fn revoke_token(&self, token: &str) {
        self.revoke
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(token.to_string());
    }
}

/// A pkt-line: four hex digits of total length, then the payload.
fn pkt(line: &str) -> Vec<u8> {
    format!("{:04x}{line}", line.len() + 4).into_bytes()
}

/// The advertisement of one service. On the push side the capability list
/// carries `report-status`, which makes the per-ref answers reach
/// `push_update_reference` (remote.c:3034-3038).
fn advertisement(service: &str, refs: &[(String, git2::Oid)]) -> Vec<u8> {
    let caps = if service == "git-receive-pack" {
        "report-status delete-refs agent=joy-test"
    } else {
        "agent=joy-test"
    };
    let mut body = pkt(&format!("# service={service}\n"));
    body.extend_from_slice(b"0000");
    if refs.is_empty() {
        body.extend_from_slice(&pkt(&format!(
            "{} capabilities^{{}}\0{caps}\n",
            git2::Oid::ZERO_SHA1
        )));
    }
    for (i, (name, oid)) in refs.iter().enumerate() {
        let line = if i == 0 {
            format!("{oid} {name}\0{caps}\n")
        } else {
            format!("{oid} {name}\n")
        };
        body.extend_from_slice(&pkt(&line));
    }
    body.extend_from_slice(b"0000");
    body
}

fn respond(stream: &mut TcpStream, status: u16, reason: &str, headers: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Read a request body that may arrive with a length or in chunks.
/// libgit2 streams `git-receive-pack` chunked (http.c:89-95), which the
/// fetch-side server never had to read.
fn read_body(reader: &mut impl BufRead, length: Option<usize>, chunked: bool) -> Option<Vec<u8>> {
    if let Some(length) = length {
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).ok()?;
        return Some(body);
    }
    if !chunked {
        return Some(Vec::new());
    }
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        if reader.read_line(&mut size).ok()? == 0 {
            return None;
        }
        let size = usize::from_str_radix(size.trim(), 16).ok()?;
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk).ok()?;
        // the CRLF after every chunk, the empty one included
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).ok()?;
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(&chunk);
    }
}

/// The command list and the packfile of one `git-receive-pack` request.
/// The commands are pkt-lines up to the flush; everything after it is
/// the pack.
fn commands_of(body: &[u8]) -> (Vec<(git2::Oid, git2::Oid, String)>, &[u8]) {
    let mut commands = Vec::new();
    let mut at = 0usize;
    while at + 4 <= body.len() {
        let header = std::str::from_utf8(&body[at..at + 4]).unwrap_or("0000");
        let size = usize::from_str_radix(header, 16).unwrap_or(0);
        if size == 0 {
            at += 4;
            break;
        }
        let line = String::from_utf8_lossy(&body[at + 4..at + size]).into_owned();
        let line = line.split('\0').next().unwrap_or("").trim().to_string();
        let mut parts = line.split(' ');
        if let (Some(old), Some(new), Some(name)) = (parts.next(), parts.next(), parts.next()) {
            if let (Ok(old), Ok(new)) = (git2::Oid::from_str(old), git2::Oid::from_str(new)) {
                commands.push((old, new, name.to_string()));
            }
        }
        at += size;
    }
    (commands, &body[at.min(body.len())..])
}

/// Take the pack into the bare repository and move the refs, which is
/// what makes the push a real one: the forge really holds the objects
/// afterwards.
fn receive(forge: &Path, commands: &[(git2::Oid, git2::Oid, String)], pack: &[u8]) -> bool {
    let Ok(repo) = git2::Repository::open_bare(forge) else {
        return false;
    };
    if pack.starts_with(b"PACK") {
        let Ok(odb) = repo.odb() else { return false };
        let Ok(mut writer) = odb.packwriter() else {
            return false;
        };
        if writer.write_all(pack).is_err() || writer.commit().is_err() {
            return false;
        }
    }
    for (_, new, name) in commands {
        if repo.reference(name, *new, true, "receive-pack").is_err() {
            return false;
        }
    }
    true
}

/// Whether the RAW `Authorization:` line's basic auth password is the revoked
/// one: decoded as libgit2 sent it, never from the lower-cased copy used for
/// header NAME matching, because base64 is case sensitive.
fn presents_the_revoked_password(
    raw_header: &str,
    revoked: &Mutex<std::collections::HashSet<String>>,
) -> bool {
    use base64ct::{Base64, Encoding};
    // "Authorization:", "Basic", "<base64>" - the encoded credential is
    // the THIRD word, not the second.
    let Some(encoded) = raw_header.split_whitespace().nth(2) else {
        return false;
    };
    let Some(decoded) = Base64::decode_vec(encoded)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
    else {
        return false;
    };
    let Some((_, password)) = decoded.split_once(':') else {
        return false;
    };
    revoked
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(password)
}

/// A git smart-HTTP server that demands Basic authentication, serves
/// the `git-receive-pack` advertisement, takes a push and answers every
/// ref with `answer`.
fn serve(forge: PathBuf, answer: Answer) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(AtomicUsize::new(0));
    let pushes = Arc::new(AtomicUsize::new(0));
    let refuse = Arc::new(AtomicUsize::new(0));
    let revoke: Arc<Mutex<std::collections::HashSet<String>>> =
        Arc::new(Mutex::new(Default::default()));
    let (count, pushed, refusing, revoked) = (
        requests.clone(),
        pushes.clone(),
        refuse.clone(),
        revoke.clone(),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let forge = forge.clone();
            let count = count.clone();
            let pushed = pushed.clone();
            let refusing = refusing.clone();
            let revoked = revoked.clone();
            std::thread::spawn(move || loop {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = request_line.split_whitespace();
                let _verb = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut authenticated = false;
                let mut length: Option<usize> = None;
                let mut chunked = false;
                let mut expects_continue = false;
                loop {
                    let mut raw = String::new();
                    if reader.read_line(&mut raw).unwrap_or(0) == 0 {
                        return;
                    }
                    // Basic auth's base64 is case sensitive: the raw line
                    // survives for it, and the lower-cased copy is only for
                    // matching header NAMES.
                    let raw = raw.trim_end().to_string();
                    let header = raw.to_ascii_lowercase();
                    if header.is_empty() {
                        break;
                    }
                    if let Some(value) = header.strip_prefix("authorization:") {
                        authenticated = value.trim().starts_with("basic ")
                            && !presents_the_revoked_password(&raw, &revoked);
                    }
                    if let Some(value) = header.strip_prefix("content-length:") {
                        length = value.trim().parse().ok();
                    }
                    if let Some(value) = header.strip_prefix("transfer-encoding:") {
                        chunked = value.trim().contains("chunked");
                    }
                    if let Some(value) = header.strip_prefix("expect:") {
                        expects_continue = value.trim().contains("100-continue");
                    }
                    if header.starts_with("content-type:") && header.contains("receive-pack") {}
                }
                count.fetch_add(1, Ordering::SeqCst);
                if !authenticated {
                    respond(
                        &mut stream,
                        401,
                        "Unauthorized",
                        "WWW-Authenticate: Basic realm=\"joy\"\r\n",
                        b"",
                    );
                    continue;
                }
                if expects_continue {
                    let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                }
                match refusing.load(Ordering::SeqCst) {
                    0 => {}
                    403 => {
                        respond(&mut stream, 403, "Forbidden", "", b"");
                        continue;
                    }
                    _ => {
                        respond(&mut stream, 404, "Not Found", "", b"");
                        continue;
                    }
                }
                if path.contains("/info/refs") {
                    // The service the client asked for: a fetch and a push read
                    // the same file under two names, and a client handed the
                    // other one's service line stops.
                    let service = if path.contains("service=git-receive-pack") {
                        "git-receive-pack"
                    } else {
                        "git-upload-pack"
                    };
                    let refs = refs_of(&forge);
                    respond(
                        &mut stream,
                        200,
                        "OK",
                        &format!(
                            "Content-Type: application/x-{service}-advertisement\r\nCache-Control: no-cache\r\n"
                        ),
                        &advertisement(service, &refs),
                    );
                    continue;
                }
                if path.ends_with("/git-receive-pack") {
                    let Some(body) = read_body(&mut reader, length, chunked) else {
                        return;
                    };
                    pushed.fetch_add(1, Ordering::SeqCst);
                    let (commands, pack) = commands_of(&body);
                    let mut report = Vec::new();
                    let taken = match answer {
                        Answer::Ok => receive(&forge, &commands, pack),
                        Answer::Rejected(_) => false,
                    };
                    report.extend_from_slice(&pkt("unpack ok\n"));
                    for (_, _, name) in &commands {
                        report.extend_from_slice(&pkt(&match answer {
                            Answer::Ok if taken => format!("ok {name}\n"),
                            Answer::Ok => format!("ng {name} the forge could not store it\n"),
                            Answer::Rejected(reason) => format!("ng {name} {reason}\n"),
                        }));
                    }
                    report.extend_from_slice(b"0000");
                    respond(
                        &mut stream,
                        200,
                        "OK",
                        "Content-Type: application/x-git-receive-pack-result\r\nCache-Control: no-cache\r\n",
                        &report,
                    );
                    continue;
                }
                respond(&mut stream, 404, "Not Found", "", b"");
            });
        }
    });
    Server {
        port,
        requests,
        pushes,
        refuse,
        revoke,
    }
}

fn refs_of(forge: &Path) -> Vec<(String, git2::Oid)> {
    let Ok(repo) = git2::Repository::open_bare(forge) else {
        return Vec::new();
    };
    let Ok(refs) = repo.references() else {
        return Vec::new();
    };
    refs.filter_map(|r| {
        let r = r.ok()?;
        let name = r.name().ok()?.to_string();
        Some((name, r.target()?))
    })
    .collect()
}

/// What the plugin says when it is asked for a credential.
#[derive(Clone)]
enum Says {
    Token {
        secret: String,
        proven: bool,
    },
    Refuses {
        reason: String,
        next_step: Option<String>,
    },
}

impl Says {
    fn token(secret: &str) -> Says {
        Says::Token {
            secret: secret.to_string(),
            proven: true,
        }
    }

    fn refuses(reason: &str) -> Says {
        Says::Refuses {
            reason: reason.to_string(),
            next_step: None,
        }
    }
}

/// One question for a credential.
#[derive(Clone, Debug)]
struct Asked {
    access: Access,
    renew: bool,
    asking: Asking,
}

/// A plugin that handles every remote, names one address for all of them and
/// keeps what it was asked.
struct Plugin {
    page: String,
    says: Mutex<Says>,
    renewed: Mutex<Option<Says>>,
    /// How many of the next questions it answers with `busy`.
    busy: AtomicUsize,
    asked: Mutex<Vec<Asked>>,
    pages: AtomicUsize,
}

impl Plugin {
    fn say(&self, says: Says) {
        *self.says.lock().expect("says") = says;
    }

    fn say_when_renewing(&self, says: Says) {
        *self.renewed.lock().expect("renewed") = Some(says);
    }

    fn asked(&self) -> Vec<Asked> {
        self.asked.lock().expect("asked").clone()
    }
}

impl RemotePlugin for Plugin {
    fn id(&self) -> &str {
        "github"
    }
    fn display(&self) -> &str {
        "GitHub"
    }
    fn handles(&self, _: &str, _: &Asking) -> bool {
        true
    }
    fn servers(&self, _: &Asking) -> Vec<remote::Server> {
        Vec::new()
    }
    fn accounts(&self, _: &str, _: &Asking) -> Result<Vec<Account>, Error> {
        Ok(Vec::new())
    }
    fn credential(
        &self,
        _: &str,
        access: Access,
        renew: bool,
        asking: &Asking,
    ) -> Result<Credential, Refusal> {
        self.asked.lock().expect("asked").push(Asked {
            access,
            renew,
            asking: asking.clone(),
        });
        let busy = self
            .busy
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        let renewed = self.renewed.lock().expect("renewed").clone();
        let says = match renewed {
            _ if busy => Says::refuses("busy"),
            Some(renewed) if renew => renewed,
            _ => self.says.lock().expect("says").clone(),
        };
        match says {
            Says::Token { secret, proven } => Ok(Credential {
                username: "x-access-token".to_string(),
                secret,
                proven,
                ttl_s: 300,
            }),
            Says::Refuses { reason, next_step } => Err(Refusal {
                message: reason.clone(),
                reason,
                next_step,
                ttl_s: 0,
            }),
        }
    }
    fn web_url(&self, _: &str, _: &Asking) -> Option<String> {
        self.pages.fetch_add(1, Ordering::SeqCst);
        Some(self.page.clone())
    }
    fn account(&self, _: &str, _: &Asking) -> Result<Account, Error> {
        Err(Error::NeedsSignIn("not signed in".to_string()))
    }
    fn own_keys(&self, _: &str, _: &[String], _: &Asking) -> Vec<String> {
        Vec::new()
    }
    fn recognise_address(&self, _: &str, _: &Asking) -> Option<String> {
        None
    }
    fn publish_release(&self, _: &str, _: &Release, _: &Asking) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn repositories(&self) -> Option<&dyn Repositories> {
        None
    }
}

struct Registered(Option<Arc<Plugin>>);

impl RemotePlugins for Registered {
    fn list(&self, _: &Asking) -> Vec<Arc<dyn RemotePlugin>> {
        self.0
            .iter()
            .map(|plugin| plugin.clone() as Arc<dyn RemotePlugin>)
            .collect()
    }
}

/// A home with no agent and no key file and joy's own state file inside it.
struct Machine {
    _home: tempfile::TempDir,
    root: PathBuf,
}

/// The machine and the plugin that handles every remote: it holds `token` and
/// names `twin` as the repository's address.
fn machine(twin: &str, token: &str) -> (Machine, Arc<Plugin>) {
    let plugin = Arc::new(Plugin {
        page: twin.trim_end_matches(".git").to_string(),
        says: Mutex::new(Says::token(token)),
        renewed: Mutex::new(None),
        busy: AtomicUsize::new(0),
        asked: Mutex::new(Vec::new()),
        pages: AtomicUsize::new(0),
    });
    (machine_with(Some(plugin.clone())), plugin)
}

/// The same machine with no plugin: no token, and therefore no twin. Together
/// with the empty home this is a desktop that is signed in to nothing at all.
fn machine_without_a_plugin() -> Machine {
    machine_with(None)
}

fn machine_with(plugin: Option<Arc<Plugin>>) -> Machine {
    let home = tempfile::tempdir().expect("tempdir");
    std::env::set_var("HOME", home.path());
    std::env::set_var("USERPROFILE", home.path());
    std::env::set_var("XDG_STATE_HOME", home.path().join("state"));
    std::env::remove_var("SSH_AUTH_SOCK");
    resolver::set_state_file(Some(home.path().join("forge-state.json")));
    resolver::invalidate_all_facts();
    contact::set_gaps("127.0.0.1=0,joy-test.invalid=0,default=0");
    remote::register(Arc::new(Registered(plugin)));
    Machine {
        root: home.path().to_path_buf(),
        _home: home,
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        remote::register(Arc::new(Registered(None)));
        resolver::set_state_file(None);
        resolver::invalidate_all_facts();
        contact::set_gaps("");
        // Everything a case taught this process, taken back: libtest guarantees
        // no order, so a case that ran after one which left 127.0.0.1 taught as
        // a GitHub host with a fixed oracle would read another case's forge.
        contact::clear_host_families();
        contact::clear_oracle();
        // What a credential achieved on this host is process state and a state
        // file row, like the throttle's gaps and the transport memory: a case
        // that taught it puts it back, or the next case inherits a token that
        // worked.
        contact::forget_token_worked("127.0.0.1");
    }
}

/// Put one readable, unencrypted ssh key into this machine's home, so the plan
/// keeps an ssh leg behind the twin. The blob is the smallest thing `examine`
/// reads as an unencrypted openssh-key-v1 file (the magic, cipher `none`);
/// nothing hands it to libssh2, since the plan's SHAPE is decided before any
/// socket.
fn with_a_readable_key(home: &Path) {
    let dir = home.join(".ssh");
    std::fs::create_dir_all(&dir).expect("ssh dir");
    std::fs::write(
        dir.join("id_ed25519"),
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmU=\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .expect("write the key");
}

/// A bare forge with one commit on `refs/heads/main`.
fn forge_repository(dir: &Path) -> git2::Oid {
    let repo = git2::Repository::init_bare(dir).expect("init bare");
    let tree = {
        let mut index = repo.index().expect("index");
        let oid = index.write_tree().expect("write tree");
        repo.find_tree(oid).expect("tree")
    };
    let sig = git2::Signature::now("Seed", "seed@example.com").expect("signature");
    repo.commit(Some("refs/heads/main"), &sig, &sig, "seed", &tree, &[])
        .expect("commit")
}

/// A checkout of that forge whose CONFIGURED remote is ssh, with one
/// commit of its own on top: one ahead, nothing behind.
fn checkout_ahead(dir: &Path, forge_dir: &Path, remote: &str, base: git2::Oid) -> git2::Oid {
    let repo = git2::Repository::init(dir).expect("init");
    repo.remote("origin", remote).expect("remote");
    // The base commit, fetched the short way: this test is about the push, and
    // a local clone of the bare repository is the same history without a
    // contact.
    {
        let odb = repo.odb().expect("odb");
        let mut pack = odb.packwriter().expect("packwriter");
        let source = git2::Repository::open_bare(forge_dir).expect("bare");
        let mut builder = source.packbuilder().expect("packbuilder");
        builder.insert_commit(base).expect("insert");
        let mut buf = git2::Buf::new();
        builder.write_buf(&mut buf).expect("write pack");
        pack.write_all(&buf).expect("write");
        pack.commit().expect("commit pack");
    }
    repo.reference("refs/heads/main", base, true, "base")
        .expect("branch");
    repo.reference("refs/remotes/origin/main", base, true, "base")
        .expect("tracking");
    repo.set_head("refs/heads/main").expect("head");
    let sig = git2::Signature::now("Scotty", "scotty@example.com").expect("signature");
    let parent = repo.find_commit(base).expect("base commit");
    let tree = parent.tree().expect("tree");
    repo.commit(
        Some("refs/heads/main"),
        &sig,
        &sig,
        "one of my own",
        &tree,
        &[&parent],
    )
    .expect("commit")
}

fn git_config_bytes(checkout: &Path) -> Vec<u8> {
    std::fs::read(checkout.join(".git").join("config")).expect("the checkout's own config")
}

/// A machine with no agent and no readable key pushes an ssh remote over the
/// https twin: the twin address never touches `.git/config`, and ahead/behind
/// reads 0 afterwards because the engine wrote the tracking ref itself.
#[test]
fn a_push_over_the_twin_updates_the_tracking_ref_and_leaves_git_config_alone() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    let tip = checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    let before = git_config_bytes(&checkout);
    assert_eq!(
        forge::ahead_behind(&checkout).expect("ahead behind"),
        (1, 0),
        "one commit of our own, nothing from the forge"
    );

    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("the twin carried the push");

    assert_eq!(
        forge::ahead_behind(&checkout).expect("ahead behind"),
        (0, 0),
        "the twin carries zero refspecs, so the engine writes the tracking ref itself"
    );
    assert_eq!(
        git_config_bytes(&checkout),
        before,
        "the twin is computed for a contact; the configured remote is never rewritten"
    );
    assert_eq!(
        server.pushes.load(Ordering::SeqCst),
        1,
        "one receive-pack, and it went to the twin"
    );
    let bare = git2::Repository::open_bare(&forge_dir).expect("bare");
    assert_eq!(
        bare.refname_to_id("refs/heads/main").expect("main"),
        tip,
        "the objects arrived, not only the report"
    );
    let sentence = resolver::used("127.0.0.1").expect("the transport memory names it");
    assert!(
        sentence.contains("over https with the access token"),
        "{sentence}"
    );
    let memory = resolver::recall("127.0.0.1").expect("a row");
    assert_eq!(
        memory.state,
        TransportState::NoSshCredential,
        "the ssh side is remembered as what it was, not as a failure of the forge"
    );
    drop(machine);
}

/// joy collects every `Some(reason)`, fails the operation, and puts the
/// server's sentence into the detail line. Without `push_update_reference` this
/// push would return `Ok(())`, since `git_push_finish` fails only when the pack
/// could not be unpacked.
#[test]
fn a_ref_the_forge_rejected_fails_the_push_with_the_forge_s_own_sentence() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Rejected("non-fast-forward"));
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);

    let refused = forge::push(&checkout, &Auth::local(HostKind::Background))
        .expect_err("a rejected ref is not a successful push");
    assert_eq!(
        contact::failure_of(&refused),
        contact::Failure::Error,
        "the forge answered, so this is not offline and not a refusal of the login"
    );
    assert!(
        refused
            .to_string()
            .contains("refused to update refs/heads/main"),
        "the sentence a person reads is joy's own: {refused}"
    );
    let detail = contact::detail_of(&refused).expect("a detail line");
    assert!(
        detail.contains("non-fast-forward"),
        "the forge's own sentence goes to the detail line and nowhere else: {detail}"
    );
    assert_eq!(
        forge::ahead_behind(&checkout).expect("ahead behind"),
        (1, 0),
        "a rejected ref writes no tracking ref"
    );
    drop(machine);
}

/// A host the transport memory remembers as `ssh-failed` starts at the twin,
/// and the configured ssh remote stays in `.git/config`. The failure is
/// injected as the row an ssh authentication failure writes (`class == Ssh`,
/// `code == Auth`).
#[test]
fn a_remembered_ssh_failure_sends_the_next_push_to_the_twin() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");
    // A machine that DOES hold an ssh credential would stay on ssh
    // without this row; the row is the whole difference.
    resolver::remember("127.0.0.1", HostMemory::new(TransportState::SshFailed));

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    let before = git_config_bytes(&checkout);

    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("the twin carried the push");

    assert_eq!(server.pushes.load(Ordering::SeqCst), 1);
    assert_eq!(git_config_bytes(&checkout), before);
    assert_eq!(
        forge::ahead_behind(&checkout).expect("ahead behind"),
        (0, 0)
    );
    drop(machine);
}

/// A host whose memory says `ssh-worked` never goes to the twin, whatever
/// tokens exist. The plugin holds a token and names the twin, and the twin
/// is never dialled: the counting server answers nothing at all.
#[test]
fn a_host_that_ssh_worked_for_is_never_taken_to_the_twin() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, plugin) = machine(&server.url("forge.git"), "a-token");
    resolver::remember(
        "joy-test.invalid",
        HostMemory::new(TransportState::SshWorked),
    );

    let checkout = tmp.path().join("checkout");
    let repo = git2::Repository::init(&checkout).expect("init");
    repo.remote("origin", "ssh://git@joy-test.invalid/acme/widgets.git")
        .expect("remote");
    drop(repo);

    // The contact itself cannot succeed: `.invalid` resolves nowhere (RFC 2606)
    // and a lean build carries no ssh transport either. What is tested is where
    // it was ATTEMPTED.
    let _ = forge::ls_remote_refs(
        &checkout,
        &Auth::local(HostKind::Background),
        &["refs/heads/main"],
    );
    assert_eq!(
        server.requests.load(Ordering::SeqCst),
        0,
        "the twin was never dialled, and a token existed the whole time"
    );
    assert!(
        plugin.asked().is_empty(),
        "and no plugin was asked for a credential the contact would not use"
    );
    drop(machine);
}

/// One contact's refusal is never read as the next one's. `clone` fails outside
/// any plan, so it does not take the cell the resolver reads: a refused wrong
/// key on a clone would make the NEXT operation on that thread read its own
/// timeout or DNS fault as an ssh auth failure and write a 24 hour `ssh-failed`
/// row.
#[test]
fn a_refusal_from_an_earlier_operation_writes_no_row_for_this_one() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let machine = machine_without_a_plugin();

    let checkout = tmp.path().join("checkout");
    let repo = git2::Repository::init(&checkout).expect("init");
    repo.remote("origin", "ssh://git@joy-test.invalid/acme/widgets.git")
        .expect("remote");
    drop(repo);

    // What a clone over an ssh URL with the wrong key leaves behind on
    // this thread.
    joy_core::vcs::resolver::note_contact_error(
        contact::Transport::Ssh,
        &git2::Error::new(
            git2::ErrorCode::Auth,
            git2::ErrorClass::Ssh,
            "the forge refused this key",
        ),
    );

    // This operation's own failure is a name that resolves nowhere, which is
    // not a refusal of anybody's credential.
    let failed = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("joy-test.invalid resolves nowhere");
    assert_ne!(
        contact::failure_of(&failed),
        contact::Failure::NeedsSignIn,
        "the case only means something while this failure is not an authentication one: {failed}"
    );
    assert!(
        resolver::recall("joy-test.invalid").is_none(),
        "a refusal that belonged to an earlier operation wrote this host's row"
    );
    drop(machine);
}

struct FixedOracle(contact::OracleAnswer);

impl contact::RateLimitOracle for FixedOracle {
    fn ask(&self, _host: &str, _status: u16) -> Option<contact::OracleAnswer> {
        Some(self.0.clone())
    }
}

/// A 403 on a private organisation repository gives `needs_org_approval`, and a
/// 404 over https is never reported as offline, each through a contact that
/// went over the twin. Both need a token that has worked on this host before
/// (the push at the top), which tells a 404 for "no such repository" from "your
/// organisation has not approved Joy".
#[test]
fn the_named_states_read_through_a_contact_over_the_twin() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    forge::push(&checkout, &Auth::local(HostKind::Background))
        .expect("the token works on this host");

    // A 404 over https is NOT offline: the forge answered.
    server.refuse.store(404, Ordering::SeqCst);
    let missing = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 404");
    assert_ne!(
        contact::failure_of(&missing),
        contact::Failure::Offline,
        "a 404 over https is never reported as offline: {missing}"
    );
    assert_eq!(contact::failure_of(&missing), contact::Failure::Error);

    // A 403 on a private organisation repository, with the oracle answering for
    // a GitHub host and the approval page it names.
    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);
    contact::set_oracle(Arc::new(FixedOracle(
        contact::OracleAnswer::NeedsOrgApproval {
            url: Some(APPROVAL_PAGE.to_string()),
        },
    )));
    server.refuse.store(403, Ordering::SeqCst);
    let walled = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 403");
    assert_eq!(
        contact::failure_of(&walled),
        contact::Failure::NeedsOrgApproval,
        "{walled}"
    );
    assert_eq!(
        contact::Failure::NeedsOrgApproval.next_step(),
        Some("open the approval page"),
        "the state names the step"
    );
    assert_eq!(
        contact::action_of(&walled).as_deref(),
        Some(APPROVAL_PAGE),
        "and the page that step opens travels with it: {walled}"
    );
    drop(machine);
}

/// The approval page a GitHub organisation's owner acts on. The oracle
/// reads it off the forge's answer; these cases hand it in.
const APPROVAL_PAGE: &str = "https://github.com/orgs/acme/policies/applications";

/// On a TWO leg plan the twin's verdict is what the person is told. With the
/// memory at `ssh-failed` the twin goes first and the configured ssh remote
/// stays behind it; when the twin answers 403 and the oracle says the
/// organisation has not approved Joy, that is the answer, not the ssh leg's
/// refusal.
#[test]
fn a_twin_that_answered_403_is_not_followed_by_the_ssh_leg() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");
    with_a_readable_key(&machine.root);
    // The `ssh-failed` row, and a machine that HAS something to offer over ssh,
    // which makes the plan two legs long.
    resolver::remember(
        "joy-test.invalid",
        HostMemory::new(TransportState::SshFailed),
    );

    let checkout = tmp.path().join("checkout");
    checkout_ahead(
        &checkout,
        &forge_dir,
        "ssh://git@joy-test.invalid/forge.git",
        base,
    );
    // The push establishes what is needed to tell a 403 that means "your
    // organisation has not approved Joy" from one that means anything else: a
    // token that worked on this host before.
    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("the twin carried the push");
    assert_eq!(server.pushes.load(Ordering::SeqCst), 1);

    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);
    contact::set_oracle(Arc::new(FixedOracle(
        contact::OracleAnswer::NeedsOrgApproval {
            url: Some(APPROVAL_PAGE.to_string()),
        },
    )));
    server.refuse.store(403, Ordering::SeqCst);
    let walled = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 403");
    assert_eq!(
        contact::failure_of(&walled),
        contact::Failure::NeedsOrgApproval,
        "the twin's verdict, and not the ssh leg's: {walled}"
    );
    assert_eq!(contact::action_of(&walled).as_deref(), Some(APPROVAL_PAGE));
    drop(machine);
}

/// The forge token is asked from the plugin per host, not per contact: a 1 Hz
/// chat poll must not spawn a plugin or a .NET GCM process per contact. The
/// login the project pinned travels on every question as its account. The
/// pin lives in the per project app state file, never in `project.yaml`, which
/// is committed and synced to the forge and would publish one person's work
/// account.
#[test]
fn the_plugin_is_asked_once_per_host_and_carries_the_project_s_pinned_login() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, plugin) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);

    let pin = joy_core::auth::session::app_state_project_file(&checkout).expect("app state path");
    std::fs::create_dir_all(pin.parent().expect("a parent")).expect("state dir");
    std::fs::write(
        &pin,
        r#"{"member":"scotty","forgeLogin":{"127.0.0.1":"scotty-work"}}"#,
    )
    .expect("write the pin");
    assert_eq!(
        resolver::pinned_login(&checkout, "127.0.0.1").as_deref(),
        Some("scotty-work"),
        "the engine reads the pin out of the project's own app state"
    );

    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("push");
    // A second operation on the same host IN THE SAME DIRECTION: the plugin
    // answered once and its answer is what this one reads.
    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("push again");
    // One in the other direction is a different question: a read may be
    // answered by a login that may not push, so the write scoped answer is not
    // replayed for it.
    let advertised = forge::ls_remote_refs(
        &checkout,
        &Auth::local(HostKind::Background),
        &["refs/heads/main"],
    )
    .expect("ls-remote");
    assert!(advertised.contains_key("refs/heads/main"));

    let asked = plugin.asked();
    assert_eq!(
        asked.len(),
        2,
        "asked per host and per direction, never per contact: {asked:?}"
    );
    for question in &asked {
        assert_eq!(
            question.asking.account.as_deref(),
            Some("scotty-work"),
            "the pin travels on the question"
        );
        assert_eq!(
            question.asking.host,
            HostKind::Background,
            "and so does the host kind"
        );
    }
    assert_eq!(
        asked.iter().filter(|q| q.access == Access::Write).count(),
        1,
        "a push asks for a login that may write, once for both pushes: {asked:?}"
    );
    assert_eq!(
        asked.iter().filter(|q| q.access == Access::Read).count(),
        1,
        "and a fetch asks for its own: {asked:?}"
    );
    assert_eq!(
        plugin.pages.load(Ordering::SeqCst),
        2,
        "the twin's address rides with the answer, once per direction"
    );
    drop(machine);
}

/// `probe_write_access_raw` runs on THE TRANSPORT THAT CARRIES THE CREDENTIAL
/// for this operation, not always on the configured remote: if the operation
/// would push over the twin, the probe uses the twin.
#[test]
fn the_probe_runs_on_the_transport_that_carries_the_credential() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);

    forge::probe_write_access(&checkout, &Auth::local(HostKind::Background))
        .expect("the twin carries the credential, so the twin is probed");
    assert!(
        server.requests.load(Ordering::SeqCst) > 0,
        "the probe really reached the twin"
    );
    drop(machine);
}

/// If neither transport has a credential, the probe is not run at all and the
/// state is `needs_sign_in`, never `no_push_rights`. WinCNG reads no
/// openssh-key-v1 file, so a Windows machine has no ssh credential either.
#[test]
fn a_machine_with_no_credential_at_all_is_needs_sign_in_and_never_no_push_rights() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let machine = machine_without_a_plugin();

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);

    let refused = forge::probe_write_access(&checkout, &Auth::local(HostKind::Background))
        .expect_err("there is nothing to probe with");
    assert_eq!(
        contact::failure_of(&refused),
        contact::Failure::NeedsSignIn,
        "{refused}"
    );
    assert_eq!(
        server.requests.load(Ordering::SeqCst),
        0,
        "and nothing was dialled to find that out"
    );
    drop(machine);
}

/// `refs/joy/chats` has no libgit2 tracking ref on either remote and needs
/// none. joy keeps its own, `refs/joy/chats-remote`, and after a successful
/// chat push sets it to the pushed oid, so the union merge reconciles against
/// what the forge holds.
#[test]
fn a_chat_push_sets_the_chat_tracking_ref_to_what_the_forge_now_holds() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    let tip = checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    {
        let repo = git2::Repository::open(&checkout).expect("open");
        repo.reference("refs/joy/chats", tip, true, "a chat")
            .expect("chat ref");
        assert!(
            repo.find_reference("refs/joy/chats-remote").is_err(),
            "nothing has been pushed yet"
        );
    }

    forge::push_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
    )
    .expect("the twin carried the chat ref");

    let repo = git2::Repository::open(&checkout).expect("open");
    assert_eq!(
        repo.refname_to_id("refs/joy/chats-remote").ok(),
        Some(tip),
        "the reconcile runs against what the forge holds"
    );
    assert_eq!(server.pushes.load(Ordering::SeqCst), 1);
    drop(machine);
}

/// A CONFIGURED https remote takes the forge token and then a credential from
/// joy's helper runner, all inside one contact: no twin, no second contact.
/// Over a NAMED remote `git_remote_upload` rebuilds the active refspecs from
/// the configured ones (remote.c:2995-2997), so libgit2 writes the tracking ref
/// and the engine writes nothing.
#[test]
fn a_configured_https_remote_uses_the_plugin_s_token_in_one_contact() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");

    let checkout = tmp.path().join("checkout");
    let tip = checkout_ahead(&checkout, &forge_dir, &server.url("forge.git"), base);

    forge::push(&checkout, &Auth::local(HostKind::Background)).expect("the token carried it");

    assert_eq!(
        forge::ahead_behind(&checkout).expect("ahead behind"),
        (0, 0),
        "a named remote updates its own tracking ref"
    );
    assert_eq!(server.pushes.load(Ordering::SeqCst), 1, "one contact");
    let bare = git2::Repository::open_bare(&forge_dir).expect("bare");
    assert_eq!(bare.refname_to_id("refs/heads/main").expect("main"), tip);
    assert!(
        resolver::recall("127.0.0.1").is_none(),
        "an https remote has no ssh story to remember"
    );
    drop(machine);
}

/// A 401 for a token that worked before (one
/// the plugin calls proven, on the FIRST contact of a process) asks
/// the plugin for one renewal and runs the SAME leg again,
/// instead of failing `needs_sign_in`. The forge refuses one specific password
/// only; the renewed token is another it takes.
#[test]
fn a_401_for_a_token_that_worked_before_renews_once_and_retries_the_same_leg() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    server.revoke_token("stale-token");
    let (machine, plugin) = machine(&server.url("forge.git"), "stale-token");
    plugin.say_when_renewing(Says::token("renewed-token"));

    let checkout = tmp.path().join("checkout");
    let tip = checkout_ahead(&checkout, &forge_dir, &server.url("forge.git"), base);

    forge::push(&checkout, &Auth::local(HostKind::Background))
        .expect("the renewed token carried it after the one retry");

    let bare = git2::Repository::open_bare(&forge_dir).expect("bare");
    assert_eq!(bare.refname_to_id("refs/heads/main").expect("main"), tip);
    assert_eq!(
        server.pushes.load(Ordering::SeqCst),
        1,
        "the SAME leg's second contact is the one that lands, not a second leg"
    );
    let renewals = plugin.asked().iter().filter(|q| q.renew).count();
    assert_eq!(
        renewals, 1,
        "at most one refresh per lock holder: the retry asks for a renewal once, not per contact"
    );
    drop(machine);
}

/// A 401 the renewal does NOT cure (the forge names a refusal, or stays stuck)
/// ends in `needs_sign_in`: the engine makes the one retry and no more, and the
/// person is not told to sign in twice for one contact.
#[test]
fn a_401_the_renewal_does_not_cure_still_ends_in_needs_sign_in() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    // Both the original AND the renewed password are refused: a refresh that
    // granted a token the forge still will not take.
    server.revoke_token("stale-token");
    let (machine, plugin) = machine(&server.url("forge.git"), "stale-token");
    plugin.say_when_renewing(Says::token("still-no-good"));
    server.revoke_token("still-no-good");

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, &server.url("forge.git"), base);

    let error = forge::push(&checkout, &Auth::local(HostKind::Background))
        .expect_err("neither the stale nor the renewed token authenticates");
    assert_eq!(
        contact::failure_of(&error),
        contact::Failure::NeedsSignIn,
        "{error}"
    );
    assert_eq!(
        server.pushes.load(Ordering::SeqCst),
        0,
        "nothing was ever accepted"
    );
    drop(machine);
}

/// A transport failure DURING the renewal (the plugin refuses it with
/// `offline`) never reads as `needs_sign_in`: it is joy's or the
/// wire's failure, not the forge's refusal, so the person reads that the forge
/// could not be reached.
#[test]
fn a_transport_failure_during_the_renewal_reads_as_offline_not_needs_sign_in() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    server.revoke_token("stale-token");
    let (machine, plugin) = machine(&server.url("forge.git"), "stale-token");
    plugin.say_when_renewing(Says::refuses("offline"));

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, &server.url("forge.git"), base);

    let error = forge::push(&checkout, &Auth::local(HostKind::Background))
        .expect_err("the renewal could not be attempted");
    assert_eq!(
        contact::failure_of(&error),
        contact::Failure::Offline,
        "{error}"
    );
    assert_eq!(
        server.pushes.load(Ordering::SeqCst),
        0,
        "nothing was ever accepted"
    );
    drop(machine);
}

/// `busy` is not "nobody is signed in": the door already waited its lock bound
/// once. The resolver asks ONE more time (the plugin's own wait is the
/// bound), so a holder that finished meanwhile is read correctly.
#[test]
fn a_busy_answer_that_clears_on_the_one_extra_ask_is_read_correctly() {
    let _serial = lock();
    let (machine, plugin) = machine("https://127.0.0.1/never-dialled.git", "good-token");
    plugin.busy.store(1, Ordering::SeqCst);

    let started = std::time::Instant::now();
    let facts = resolver::host_facts(
        "https://127.0.0.1/owner/repo.git",
        None,
        HostKind::Background,
        contact::ContactDirection::Fetch,
    );
    assert!(
        facts.token.is_some(),
        "a holder that finished by the one extra ask is not an absent token"
    );
    assert_eq!(plugin.asked().len(), 2, "the plugin was asked twice");
    // the plugin answers at once, so the resolver adds no wait of its own
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "no blind wait between the two asks: {:?}",
        started.elapsed()
    );
    drop(machine);
}

/// Still `busy` after the one extra ask: the call learnt nothing and caches
/// NOTHING. A cached `no-login` style absence would send the next contact out
/// with no credential and read a stuck lock as "nobody is signed in"; the next
/// ask must reach the plugin again at once.
#[test]
fn a_busy_answer_that_never_clears_is_never_cached_as_an_absence() {
    let _serial = lock();
    let (machine, plugin) = machine("https://127.0.0.1/never-dialled.git", "good-token");
    let remote = "https://127.0.0.1/owner/repo.git";
    plugin.busy.store(usize::MAX, Ordering::SeqCst);

    let started = std::time::Instant::now();
    let facts = resolver::host_facts(
        remote,
        None,
        HostKind::Background,
        contact::ContactDirection::Fetch,
    );
    assert!(facts.token.is_none(), "still busy after the one extra ask");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "no blind wait between the two asks: {:?}",
        started.elapsed()
    );

    plugin.busy.store(0, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let facts = resolver::host_facts(
        remote,
        None,
        HostKind::Background,
        contact::ContactDirection::Fetch,
    );
    assert!(
        facts.token.is_some(),
        "nothing was cached as an absence, so the very next ask reaches the plugin again"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "no no-login style wait stood in the way of the very next ask: {:?}",
        started.elapsed()
    );
    drop(machine);
}

/// What a plugin says that passes on a credential another tool holds: nobody
/// checked it, so it proves nothing on its own and the state file has to carry
/// the fact.
fn unproven_token() -> Says {
    Says::Token {
        secret: "a-token".to_string(),
        proven: false,
    }
}

/// Write the row another joy process left behind: a credential
/// authenticated on this host, minutes ago, in a command that has long
/// since exited.
fn another_process_signed_in(home: &Path, host: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock after 1970")
        .as_secs();
    std::fs::write(
        home.join("forge-state.json"),
        format!(
            r#"{{"version":1,"hosts":{{}},"tokens":{{"{host}":{{"at":{now},"proof":"contact"}}}}}}"#
        ),
    )
    .expect("the state another process left");
}

/// A one shot CLI command makes exactly ONE contact, so "a credentialed contact
/// to this host has already succeeded" can never hold if the fact lives in a
/// process local map. It lives in joy's state file, so the row fires on the
/// FIRST contact of a process. The plugin passes on a credential of another
/// tool, which joy never validated: only the state file can answer.
///
/// The row is the PUSH row: a push refused where the read worked is "you can
/// read this and not write it". A fetch 404 is not: this remote is not an
/// organisation repository, and an organisation wall would send a person to a
/// settings page that does not exist.
#[test]
fn a_token_that_authenticated_in_another_process_feeds_the_push_row() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, plugin) = machine(&server.url("forge.git"), "a-token");
    plugin.say(unproven_token());
    another_process_signed_in(&machine.root, "127.0.0.1");
    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    server.refuse.store(404, Ordering::SeqCst);

    let missing = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 404");

    assert_eq!(
        contact::failure_of(&missing),
        contact::Failure::Error,
        "no plugin named a wall here: {missing}"
    );
    assert!(
        missing
            .to_string()
            .contains("does not have this repository"),
        "{missing}"
    );
    assert!(
        server.requests.load(Ordering::SeqCst) >= 2,
        "the 401 and its replay: the token really went over the wire"
    );

    assert!(contact::token_worked_before("127.0.0.1"));
    let refused = contact::classify(&contact::ContactEvidence {
        error: git2::Error::new(
            git2::ErrorCode::GenericError,
            git2::ErrorClass::Http,
            "unexpected http status code: 404",
        ),
        transport: contact::Transport::Https,
        direction: contact::ContactDirection::Push,
        credential: contact::CredentialSource::TokenPresented,
        token_worked_before: contact::token_worked_before("127.0.0.1"),
        host: "127.0.0.1".to_string(),
        proxy: None,
        org_wall: None,
        plugin_not_allowed: false,
    });
    assert_eq!(refused, contact::Failure::NoPushRights);
    drop(machine);
}

/// A machine that has never got in anywhere reads a 404 as a 404: the row is
/// written only where a credential really authenticated. joy invents no wall.
#[test]
fn a_404_stays_a_missing_repository_where_no_token_ever_authenticated() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, plugin) = machine(&server.url("forge.git"), "a-token");
    plugin.say(unproven_token());
    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    server.refuse.store(404, Ordering::SeqCst);

    let missing = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 404");

    assert_eq!(
        contact::failure_of(&missing),
        contact::Failure::Error,
        "no credential has ever authenticated here, so this is a missing repository: {missing}"
    );
    assert!(
        missing
            .to_string()
            .contains("does not have this repository"),
        "{missing}"
    );
    drop(machine);
}

/// The plugin's answer says when the server accepted the token before, so the first contact of
/// a fresh process knows a token for this host is good, and the state file
/// carries it to the next process.
#[test]
fn a_token_the_plugin_calls_proven_counts_at_once_and_is_written_down() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, _) = machine(&server.url("forge.git"), "a-token");
    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, "ssh://git@127.0.0.1/forge.git", base);
    server.refuse.store(404, Ordering::SeqCst);

    let missing = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 404");

    assert_eq!(
        contact::failure_of(&missing),
        contact::Failure::Error,
        "the fetch is a missing repository; the fact is what is written down: {missing}"
    );
    let written = std::fs::read_to_string(machine.root.join("forge-state.json"))
        .expect("joy's own state file");
    assert!(
        written.contains("\"tokens\"") && written.contains("127.0.0.1"),
        "and the next process reads it from here: {written}"
    );
    assert!(
        !written.contains("a-token"),
        "the fact is written down, never the credential: {written}"
    );
    drop(machine);
}

/// Where the PLUGIN found an organisation wall, the forge's refusal of that
/// repository is that wall, and the approval page travels with it. Both numbers
/// GitHub answers are proved: 404 for a private repository a token may not see,
/// and the 401 the unauthenticated twin gets with no credential. Neither reads
/// as "sign in".
#[test]
fn a_wall_the_plugin_named_is_the_verdict_for_this_repository() {
    let _serial = lock();
    let tmp = tempfile::tempdir().expect("tempdir");
    let forge_dir = tmp.path().join("forge.git");
    let base = forge_repository(&forge_dir);
    let server = serve(forge_dir.clone(), Answer::Ok);
    let (machine, plugin) = machine(&server.url("forge.git"), "a-token");
    let approval = "https://github.com/organizations/acme/settings/oauth_application_policy";
    plugin.say(Says::Refuses {
        reason: "needs-approval".to_string(),
        next_step: Some(approval.to_string()),
    });
    contact::set_host_family("127.0.0.1", contact::HostFamily::GitHub);

    let checkout = tmp.path().join("checkout");
    checkout_ahead(&checkout, &forge_dir, &server.url("forge.git"), base);
    server.refuse.store(404, Ordering::SeqCst);

    let walled = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge answered 404");
    assert_eq!(
        contact::failure_of(&walled),
        contact::Failure::NeedsOrgApproval,
        "{walled}"
    );
    assert_eq!(
        contact::action_of(&walled).as_deref(),
        Some(approval),
        "the page an owner acts on travels with the state: {walled}"
    );
    assert_eq!(
        contact::Failure::NeedsOrgApproval.sentence("127.0.0.1"),
        "Your organisation must approve Joy for this repository."
    );

    // The same wall behind the 401 a private repository answers when there is
    // no credential to present.
    resolver::invalidate_all_facts();
    server.refuse.store(0, Ordering::SeqCst);
    let challenged = forge::fetch_ref(
        &checkout,
        &Auth::local(HostKind::Background),
        "refs/joy/chats",
        "refs/joy/chats-tracking",
    )
    .expect_err("the forge asked for a credential joy does not have");
    assert_eq!(
        contact::failure_of(&challenged),
        contact::Failure::NeedsOrgApproval,
        "a person behind the wall is signed in already: {challenged}"
    );
    drop(machine);
}
