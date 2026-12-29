//! Does a read-only command line only read files inside the places the session works in?
//!
//! [`super::readonly`] decides that a command cannot write; this module decides *what* it
//! reads. [`ReadScope`] holds the allowed roots, and a [`Walk`] follows one script segment by
//! segment (its `for` bindings and `cd`s), so each command's paths are resolved against the
//! directory it would run in. Paths are compared after symlinks are followed. Whatever cannot
//! be told (an unbound variable, an option that follows links, ...) is "not inside", i.e. the
//! user is asked.

use super::protect::canonical_prefix;
use super::readonly::{long_veto, short_veto, Sep, Word};
use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

/// Device files that hold nothing of anyone's.
const DEVICES: [&str; 11] = [
    "/dev/null",
    "/dev/zero",
    "/dev/random",
    "/dev/urandom",
    "/dev/stdin",
    "/dev/stdout",
    "/dev/stderr",
    "/dev/tty",
    "/dev/fd/0",
    "/dev/fd/1",
    "/dev/fd/2",
];

/// Directory entries one glob may look at before it is given up on.
const GLOB_LIMIT: usize = 20_000;
/// Alternatives one word with variables may stand for.
const VALUES_LIMIT: usize = 64;

/// Where a session's read-only commands may read without asking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadScope {
    /// Canonical directories.
    roots: Vec<PathBuf>,
    /// rustup's `toolchains/`, of which only each toolchain's library sources are allowed.
    toolchains: Option<PathBuf>,
    home: Option<PathBuf>,
    /// `CDPATH` is set, so a bare `cd name` may not go where it reads as.
    cdpath: bool,
}

impl ReadScope {
    /// `dirs`: the session's own directories (checkout, clone, attachments). `env`: the
    /// environment its commands run in.
    pub fn new(dirs: &[PathBuf], env: impl Fn(&str) -> Option<String>) -> Self {
        let var = |k: &str| env(k).filter(|v| !v.is_empty());
        let home = var("HOME").map(PathBuf::from).filter(|h| h.is_absolute());
        let mut scope = ReadScope {
            roots: dirs
                .iter()
                .filter(|d| d.is_absolute())
                .filter_map(|d| canonical_prefix(d))
                .collect(),
            toolchains: None,
            cdpath: var("CDPATH").is_some(),
            home: home.clone(),
        };
        // A tool directory moved by its variable must not open up the home directory or more.
        let real_home = home.as_deref().and_then(canonical_prefix);
        let tool_dir = |p: PathBuf| {
            let p = canonical_prefix(&p).filter(|_| p.is_absolute())?;
            let covers_home = real_home.as_deref().is_some_and(|h| h.starts_with(&p));
            (p.parent().is_some() && !covers_home).then_some(p)
        };
        let or_home = |k: &str, dir: &str| {
            var(k)
                .map(PathBuf::from)
                .or_else(|| Some(home.as_deref()?.join(dir)))
        };
        // Dependency sources, which agents search all the time. Only these two: Cargo's home
        // itself holds `credentials.toml`.
        if let Some(cargo) = or_home("CARGO_HOME", ".cargo") {
            for sub in ["registry/src", "git/checkouts"] {
                scope.roots.extend(tool_dir(cargo.join(sub)));
            }
        }
        // The standard library's sources (`toolchains/<name>/lib/rustlib/src`).
        if let Some(rustup) = or_home("RUSTUP_HOME", ".rustup") {
            scope.toolchains = tool_dir(rustup.join("toolchains"));
        }
        // Go's counterpart of Cargo's registry: dependency sources, no logins (those are in
        // `~/.netrc` and git's config).
        let gomod = var("GOMODCACHE").map(PathBuf::from).or_else(|| {
            let gopath = var("GOPATH").and_then(|p| std::env::split_paths(&p).next());
            gopath
                .or_else(|| Some(home.as_deref()?.join("go")))
                .map(|g| g.join("pkg/mod"))
        });
        scope.roots.extend(gomod.and_then(tool_dir));
        // Codex's skills, which it opens with shell commands each time it uses one. Only the
        // `skills` directories: what is beside them holds the login (`auth.json`). The last
        // component is not resolved, so a `skills` that is itself a link contains nothing
        // (no resolved path goes through a link).
        let codex_home = var("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(home.as_deref()?.join(".codex")));
        for parent in [codex_home, home.as_deref().map(|h| h.join(".agents"))] {
            let parent = parent.filter(|p| p.is_absolute());
            if let Some(parent) = parent.as_deref().and_then(canonical_prefix) {
                scope.roots.push(parent.join("skills"));
            }
        }
        scope
    }

    /// Is `real` (canonical) in an allowed root?
    pub fn contains(&self, real: &Path) -> bool {
        if self.roots.iter().any(|r| real.starts_with(r)) {
            return true;
        }
        let Some(rest) = self
            .toolchains
            .as_deref()
            .and_then(|t| real.strip_prefix(t).ok())
        else {
            return false;
        };
        let mut parts = rest.components().skip(1).map(Component::as_os_str);
        ["lib", "rustlib", "src"]
            .iter()
            .all(|want| parts.next().is_some_and(|p| p == *want))
    }

    /// Does `val`, as a command running in `cwd` would open it, stay inside?
    fn reads_inside(&self, cwd: &Path, val: &Val) -> bool {
        let text = val.text.as_str();
        // `-` is standard input.
        if text.is_empty() || text == "-" {
            return true;
        }
        let (base, rest) = if text == "~" || text.starts_with("~/") {
            let Some(home) = &self.home else { return false };
            (home.clone(), text[1..].trim_start_matches('/'))
        } else if text.starts_with('~') || text.starts_with('=') && text.len() > 1 {
            // Another user's home, the directory stack, zsh's `=command`.
            return false;
        } else if text.starts_with('/') {
            (PathBuf::from("/"), text.trim_start_matches('/'))
        } else {
            (cwd.to_path_buf(), text)
        };
        let literal = base.join(rest);
        if DEVICES.iter().any(|d| literal == Path::new(d)) {
            return true;
        }
        let real_inside = |p: &Path| {
            canonical_prefix(p)
                .is_some_and(|r| self.contains(&r) || DEVICES.iter().any(|d| r == Path::new(d)))
        };
        if !val.glob || !text.contains(['*', '?', '[']) {
            return real_inside(&literal);
        }
        match expand_glob(&base, rest) {
            // Nothing matches: bash passes the pattern itself.
            Some(m) if m.paths.is_empty() => real_inside(&literal),
            // A file named like an option would be read as one.
            Some(m) => !m.option_like && m.paths.iter().all(|p| real_inside(p)),
            None => false,
        }
    }

    /// Start following a script run in `cwd`.
    pub fn walk(&self, cwd: &Path) -> Walk<'_> {
        let real = canonical_prefix(cwd).unwrap_or_else(|| cwd.to_path_buf());
        Walk {
            scope: self,
            cwds: vec![Cwd {
                logical: cwd.to_path_buf(),
                real,
            }],
            lost: !cwd.is_absolute(),
            depth: 0,
            vars: HashMap::new(),
        }
    }
}

/// One value of a word: what the command gets, and whether the shell globs it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Val {
    text: String,
    glob: bool,
}

/// A directory the script may be in: as `cd` names it (`$PWD`) and where that really is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cwd {
    logical: PathBuf,
    real: PathBuf,
}

/// The shell state of one script, as far as it matters for what is read.
pub struct Walk<'a> {
    scope: &'a ReadScope,
    /// Every directory the next command may run in.
    cwds: Vec<Cwd>,
    /// A `cd` went somewhere that cannot be told.
    lost: bool,
    /// Open `for` / `if` blocks.
    depth: usize,
    /// What `for` loops bound; `None`: unknown.
    vars: HashMap<String, Option<Vec<Val>>>,
}

impl Walk<'_> {
    /// Take note of the blocks a segment opens or closes and of what a `for` binds.
    pub fn enter(&mut self, words: &[Word]) {
        let mut w = words;
        while let Some(first) = w.first().filter(|f| f.plain) {
            match first.text.as_str() {
                "if" => self.depth += 1,
                "do" | "then" | "else" | "elif" => {}
                _ => break,
            }
            w = &w[1..];
        }
        match w.first().filter(|f| f.plain).map(|f| f.text.as_str()) {
            Some("done" | "fi") => self.depth = self.depth.saturating_sub(1),
            Some("for") if w.len() >= 3 => {
                self.depth += 1;
                let mut values = Some(Vec::new());
                for word in &w[3..] {
                    match (values.as_mut(), self.loop_values(word)) {
                        (Some(all), Some(more)) => all.extend(more),
                        _ => values = None,
                    }
                }
                // What an earlier loop left stays possible: this one may not run.
                let name = w[1].text.clone();
                let merged = match (self.vars.remove(&name), values) {
                    (None, new) => new,
                    (Some(Some(mut old)), Some(new)) => {
                        old.extend(new);
                        Some(old)
                    }
                    _ => None,
                };
                self.vars
                    .insert(name, merged.filter(|v| v.len() <= VALUES_LIMIT));
            }
            _ => {}
        }
    }

    fn loop_values(&self, word: &Word) -> Option<Vec<Val>> {
        let mut word = word.clone();
        // An unquoted `~` is replaced when the loop starts, not where the variable is used.
        if word.plain && word.text.starts_with(['~', '=']) {
            let rest = word.text.strip_prefix('~')?;
            if !(rest.is_empty() || rest.starts_with('/')) {
                return None;
            }
            word.text = format!("{}{rest}", self.scope.home.as_deref()?.display());
        }
        let mut all = BTreeSet::new();
        for cwd in &self.cwds {
            for v in self.expand(&word, &cwd.logical)? {
                all.insert((v.text, v.glob));
            }
        }
        Some(
            all.into_iter()
                .map(|(text, glob)| Val { text, glob })
                .collect(),
        )
    }

    /// The values `word` may have; `None` when it holds something unbound.
    fn expand(&self, word: &Word, pwd: &Path) -> Option<Vec<Val>> {
        let mut out = vec![Val {
            text: String::new(),
            glob: word.glob,
        }];
        let mut done = 0;
        for var in &word.vars {
            let rest = &word.text[var.at + 1..];
            let (name_len, values) = match &var.name {
                Some(name) => {
                    let len = if rest.starts_with('{') {
                        name.len() + 2
                    } else {
                        name.len()
                    };
                    let one = |p: &Path| {
                        vec![Val {
                            text: p.display().to_string(),
                            glob: false,
                        }]
                    };
                    let values = match name.as_str() {
                        "HOME" => one(self.scope.home.as_deref()?),
                        "PWD" if !self.lost => one(pwd),
                        _ => self.vars.get(name)?.clone()?,
                    };
                    (len, values)
                }
                // `$?`, `$#`, `$$`, `$!`: a number.
                None if rest.starts_with(['?', '#', '$', '!']) => {
                    let zero = Val {
                        text: "0".into(),
                        glob: false,
                    };
                    (1, vec![zero])
                }
                None => return None,
            };
            let before = &word.text[done..var.at];
            let mut next = Vec::new();
            for head in &out {
                for v in &values {
                    next.push(Val {
                        text: format!("{}{before}{}", head.text, v.text),
                        glob: head.glob
                            || v.glob
                            || !var.quoted && v.text.contains(['*', '?', '[']),
                    });
                }
            }
            if next.len() > VALUES_LIMIT {
                return None;
            }
            out = next;
            done = var.at + 1 + name_len;
        }
        let tail = word.text.get(done..)?;
        for v in &mut out {
            v.text.push_str(tail);
        }
        Some(out)
    }

    /// Is any directory the next command may run in one for which `f` holds? Also true when
    /// the directory cannot be told.
    pub fn any_cwd(&self, f: impl Fn(&Path) -> bool) -> bool {
        self.lost || self.cwds.iter().any(|c| f(&c.real))
    }

    /// Follow a command that moves the shell in a way orochi does not model.
    pub fn lose(&mut self) {
        self.lost = true;
    }

    /// Follow `cd`, between the separators `before` and `after`. True when where it goes is
    /// known and inside.
    pub fn cd(&mut self, cmd: &[Word], before: Sep, after: Option<Sep>) -> bool {
        let moved = self.cd_to(cmd, before, after);
        let Some((cwds, replace)) = moved else {
            self.lose();
            return false;
        };
        let inside = !self.lost && cwds.iter().all(|c| self.scope.contains(&c.real));
        if replace {
            self.cwds.clear();
        }
        for c in cwds {
            if !self.cwds.contains(&c) {
                self.cwds.push(c);
            }
        }
        if self.cwds.len() > VALUES_LIMIT {
            self.lose();
        }
        inside
    }

    /// Where `cd` leads from each current directory, and whether it surely happens.
    fn cd_to(&self, cmd: &[Word], before: Sep, after: Option<Sep>) -> Option<(Vec<Cwd>, bool)> {
        let args = match &cmd[1..] {
            [dashes, rest @ ..] if dashes.text == "--" => rest,
            rest => rest,
        };
        let [target] = args else { return None };
        // In a pipeline it moves only a subshell; after `||` or in a block it may not run.
        let straight = self.depth == 0
            && !matches!(before, Sep::Or | Sep::Pipe)
            && !matches!(after, Some(Sep::Or | Sep::Pipe));
        if !straight || self.lost || target.glob || target.text.starts_with('-') {
            return None;
        }
        let mut out = Vec::new();
        for cwd in &self.cwds {
            let values = self.expand(target, &cwd.logical)?;
            let [val] = values.as_slice() else {
                return None;
            };
            let text = val.text.as_str();
            let path = if text == "~" || text.starts_with("~/") {
                let home = self.scope.home.as_deref()?;
                home.join(text[1..].trim_start_matches('/'))
            } else {
                // `name` (no leading `/` or `.`) is searched in `CDPATH` first.
                if text.is_empty()
                    || text.starts_with(['~', '-', '='])
                    || self.scope.cdpath && !text.starts_with(['/', '.'])
                {
                    return None;
                }
                PathBuf::from(text)
            };
            let dir = |p: PathBuf| std::fs::canonicalize(p).ok().filter(|r| r.is_dir());
            // The shell takes `..` off the path as written, and failing that asks the kernel,
            // which follows links first. Either way must stay inside.
            let logical = lexical(&cwd.logical.join(&path));
            let by_name = dir(logical.clone());
            let by_link = dir(cwd.real.join(&path));
            if by_name.is_none() && by_link.is_none() {
                return None;
            }
            out.extend(by_name.map(|real| Cwd {
                logical: logical.clone(),
                real,
            }));
            out.extend(by_link.map(|real| Cwd {
                logical: real.clone(),
                real,
            }));
        }
        out.dedup();
        // After `&&` the `cd` may be skipped while a later `;` still runs.
        Some((out, matches!(before, Sep::Start | Sep::Semi)))
    }

    /// Does this read-only command (one `readonly::command_ok` passed) read only inside?
    pub fn command_inside(&self, cmd: &[Word]) -> bool {
        if self.lost {
            return reads(self, cmd, Path::new("/")).is_some_and(|r| !r.cwd && r.paths.is_empty());
        }
        self.cwds.iter().all(|cwd| {
            reads(self, cmd, &cwd.logical).is_some_and(|r| {
                (!r.cwd || self.scope.contains(&cwd.real))
                    && r.paths
                        .iter()
                        .all(|p| self.scope.reads_inside(&cwd.real, p))
            })
        })
    }
}

/// `p` with `.` and `..` taken off as written.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

struct Matches {
    paths: Vec<PathBuf>,
    /// A name starting with `-` matched at the front of a relative pattern.
    option_like: bool,
}

/// What `pattern` (relative to `base`) matches, as bash or zsh would expand it, or a superset.
/// `None`: too much to look at, or a zsh `***` that follows links.
fn expand_glob(base: &Path, pattern: &str) -> Option<Matches> {
    let mut cur = vec![base.to_path_buf()];
    let mut seen = 0usize;
    let mut option_like = false;
    let relative = base != Path::new("/");
    let parts: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
    let entries = |dir: &Path, seen: &mut usize| -> Option<Vec<std::fs::DirEntry>> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Some(Vec::new());
        };
        let mut out = Vec::new();
        for e in rd.filter_map(Result::ok) {
            *seen += 1;
            if *seen > GLOB_LIMIT {
                return None;
            }
            out.push(e);
        }
        Some(out)
    };
    for (i, part) in parts.iter().enumerate() {
        if !part.contains(['*', '?', '[']) {
            for p in &mut cur {
                p.push(part);
            }
            continue;
        }
        if part.starts_with("***") {
            return None;
        }
        // zsh's `**/` is every directory below, without following links.
        if *part == "**" && i + 1 < parts.len() {
            let mut all = cur.clone();
            let mut next = 0;
            while next < all.len() {
                for e in entries(&all[next], &mut seen)? {
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        all.push(e.path());
                    }
                }
                next += 1;
            }
            // bash (no `globstar`) reads it as `*`, which does go through a linked directory.
            for dir in &cur {
                for e in entries(dir, &mut seen)? {
                    if e.file_type().is_ok_and(|t| t.is_symlink()) {
                        all.push(e.path());
                    }
                }
            }
            cur = all;
            continue;
        }
        let mut next = Vec::new();
        for dir in &cur {
            let mut names: Vec<std::ffi::OsString> = entries(dir, &mut seen)?
                .into_iter()
                .map(|e| e.file_name())
                .collect();
            // Older bash lets `.*` match `.` and `..`.
            if part.starts_with('.') {
                names.extend([".".into(), "..".into()]);
            }
            for name in names {
                let shown = name.to_string_lossy();
                if glob_matches(part, &shown) {
                    option_like |= i == 0 && relative && shown.starts_with('-');
                    next.push(dir.join(&name));
                }
            }
        }
        cur = next;
    }
    cur.retain(|p| p.symlink_metadata().is_ok());
    Some(Matches {
        paths: cur,
        option_like,
    })
}

/// `*`, `?` and `[...]` against one file name.
fn glob_matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    // Named classes are not worth telling apart.
    if pattern.contains("[[") {
        return true;
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // Where the last `*` was, and how much of the name it has taken.
    let (mut i, mut j, mut star) = (0, 0, None::<(usize, usize)>);
    while j < n.len() {
        let step = match p.get(i) {
            Some('*') => {
                star = Some((i, j));
                i += 1;
                continue;
            }
            Some('?') => Some(i + 1),
            Some('[') => match class(&p[i..], n[j]) {
                Some((hit, len)) => hit.then_some(i + len),
                None => (n[j] == '[').then_some(i + 1),
            },
            Some(&c) => (c == n[j]).then_some(i + 1),
            None => None,
        };
        match (step, star) {
            (Some(next), _) => {
                i = next;
                j += 1;
            }
            (None, Some((at, took))) => {
                i = at + 1;
                j = took + 1;
                star = Some((at, j));
            }
            (None, None) => return false,
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// The bracket expression at the start of `p`: whether `c` is in it, and its length.
fn class(p: &[char], c: char) -> Option<(bool, usize)> {
    let mut i = 1;
    let negated = matches!(p.get(i), Some('!' | '^'));
    i += usize::from(negated);
    let mut hit = false;
    let mut first = true;
    loop {
        let &a = p.get(i)?;
        if a == ']' && !first {
            return Some((hit != negated, i + 1));
        }
        first = false;
        match (p.get(i + 1), p.get(i + 2)) {
            (Some('-'), Some(&b)) if b != ']' => {
                hit |= a <= c && c <= b;
                i += 3;
            }
            _ => {
                hit |= a == c;
                i += 1;
            }
        }
    }
}

/// What one command reads.
#[derive(Default)]
struct Reads {
    paths: Vec<Val>,
    /// It reads the directory it runs in.
    cwd: bool,
}

/// An argument with what it may expand to (`None`: unknown).
struct Arg<'a> {
    text: &'a str,
    vals: Option<Vec<Val>>,
}

impl Arg<'_> {
    fn is_option(&self) -> bool {
        self.text.len() > 1 && self.text.starts_with('-')
    }
}

impl Reads {
    fn arg(&mut self, a: &Arg) -> Option<()> {
        self.paths.extend(a.vals.clone()?);
        Some(())
    }

    /// A value written into the option itself (`-f/x`, `--file=/x`).
    fn attached(&mut self, value: &str) {
        self.paths.push(Val {
            text: value.to_string(),
            glob: false,
        });
    }

    /// The value of a `--name=value` option, which may name a file (`git blame --contents=x`)
    /// unless the option is known to take a pattern. Anything else (`--color=auto`) is a
    /// relative name, so checking it costs nothing.
    fn long_value(&mut self, a: &Arg) -> Option<()> {
        let Some((name, _)) = a.text.split_once('=') else {
            return Some(());
        };
        const NOT_PATHS: [&str; 8] = [
            "--author",
            "--committer",
            "--grep",
            "--format",
            "--pretty",
            "--include",
            "--exclude",
            "--exclude-dir",
        ];
        if NOT_PATHS.contains(&name) {
            return Some(());
        }
        for v in a.vals.as_ref()? {
            if let Some((_, value)) = v.text.split_once('=') {
                self.attached(value);
            }
        }
        Some(())
    }
}

/// The arguments of `cmd` with their variables filled in; `None` when an expansion could
/// change which arguments there are.
fn arguments<'a>(walk: &Walk, cmd: &'a [Word], pwd: &Path) -> Option<Vec<Arg<'a>>> {
    // These only print what they get, so `echo "--- $f ---"` is no option of theirs
    // (`printf -v` is not read-only).
    let prints = matches!(cmd[0].text.as_str(), "echo" | "printf");
    let mut out = Vec::new();
    for word in &cmd[1..] {
        // `-*` is whatever files are so named, each read as an option.
        if !prints && word.loose_glob && word.text.starts_with('-') {
            return None;
        }
        let mut vals = walk.expand(word, pwd);
        if let Some(first) = word.vars.first() {
            let long = word.text.starts_with("--") && word.text[..first.at].contains('=');
            if !prints && word.text.starts_with('-') && !long {
                return None;
            }
            let loose = word.vars.iter().any(|v| !v.quoted);
            match &mut vals {
                None if loose => return None,
                None => {}
                Some(vals) => {
                    if !prints && first.at == 0 && vals.iter().any(|v| v.text.starts_with('-')) {
                        return None;
                    }
                    // Unquoted, the value is split into words (bash), each read by itself.
                    if loose {
                        let mut pieces = Vec::new();
                        for v in vals.iter() {
                            if v.text.trim().is_empty() {
                                return None;
                            }
                            if v.text.contains(char::is_whitespace) {
                                // Which of them is the pattern cannot be told.
                                if matches!(cmd[0].text.as_str(), "grep" | "find" | "git") {
                                    return None;
                                }
                                pieces.extend(v.text.split_whitespace().map(|p| Val {
                                    text: p.to_string(),
                                    glob: v.glob,
                                }));
                            }
                        }
                        if !prints && pieces.iter().any(|p| p.text.starts_with('-')) {
                            return None;
                        }
                        vals.extend(pieces);
                    }
                }
            }
        }
        out.push(Arg {
            text: &word.text,
            vals,
        });
    }
    Some(out)
}

/// What `cmd` reads when run with `$PWD` = `pwd`; `None`: cannot be told, or it follows links.
fn reads(walk: &Walk, cmd: &[Word], pwd: &Path) -> Option<Reads> {
    let args = arguments(walk, cmd, pwd)?;
    let mut r = Reads::default();
    match cmd[0].text.as_str() {
        "pwd" | "env" => {}
        // Only a glob reads anything: it lists a directory.
        "echo" | "printf" => {
            for v in args.iter().filter_map(|a| a.vals.as_ref()) {
                r.paths.extend(v.iter().filter(|v| v.glob).cloned());
            }
        }
        "which" => {
            for a in &args {
                let vals = a.vals.as_ref()?;
                let named = vals.iter().filter(|v| v.glob || v.text.contains('/'));
                r.paths.extend(named.cloned());
            }
        }
        "cat" | "head" | "tail" | "wc" | "stat" => plain(&mut r, &args, cmd[0].text == "wc")?,
        "ls" => ls(&mut r, &args)?,
        "tree" => tree(&mut r, &args)?,
        "file" => file(&mut r, &args)?,
        "date" => date(&mut r, &args)?,
        "test" => test(&mut r, &args)?,
        "[" => test(&mut r, args.split_last()?.1)?,
        "grep" => search(&mut r, &args, &GREP)?,
        "rg" => search(&mut r, &args, &RG)?,
        "find" => find(&mut r, &args)?,
        "sed" => sed(&mut r, &args)?,
        "awk" => awk(&mut r, &args)?,
        "git" => git(&mut r, &args)?,
        _ => return None,
    }
    Some(r)
}

/// Commands whose operands are the files they read.
fn plain(r: &mut Reads, args: &[Arg], wc: bool) -> Option<()> {
    let mut options = true;
    for a in args {
        if options && a.text == "--" {
            options = false;
        } else if options && a.is_option() {
            // `wc --files0-from` reads the files a file names.
            let name = a.text.split('=').next().unwrap_or(a.text);
            if wc && name.len() > 2 && "--files0-from".starts_with(name) {
                return None;
            }
            r.long_value(a)?;
        } else {
            r.arg(a)?;
        }
    }
    Some(())
}

/// Does a short option of `args` hold one of `flags` (letters after one of `valued` are its
/// value), or is a long one (an abbreviation of) one of `long`?
fn has_flag(args: &[Arg], flags: &str, valued: &str, long: &[&str]) -> bool {
    args.iter()
        .take_while(|a| a.text != "--")
        .any(|a| short_veto(a.text, flags, valued) || long_veto(a.text, long))
}

/// The operands of a command whose options `valued` (letters) take the next argument. Those
/// values are checked too (`ls -T` takes one on Linux and none on macOS), but not counted.
fn operands(r: &mut Reads, args: &[Arg], valued: &str) -> Option<usize> {
    let (mut n, mut options, mut value) = (0, true, false);
    for a in args {
        let is_value = std::mem::take(&mut value);
        if options && a.text == "--" {
            options = false;
        } else if options && a.text.starts_with("--") {
            r.long_value(a)?;
        } else if options && a.is_option() {
            let letters = &a.text[1..];
            value = letters
                .find(|c| valued.contains(c))
                .is_some_and(|at| at + 1 == letters.len());
        } else {
            r.arg(a)?;
            n += usize::from(!is_value);
        }
    }
    Some(n)
}

fn ls(r: &mut Reads, args: &[Arg]) -> Option<()> {
    // Recursing through links leaves wherever they lead.
    if has_flag(args, "L", "", &["--dereference"]) && has_flag(args, "R", "", &["--recursive"]) {
        return None;
    }
    r.cwd = operands(r, args, "IwTD")? == 0;
    Some(())
}

fn tree(r: &mut Reads, args: &[Arg]) -> Option<()> {
    // `-l` follows links to directories.
    if has_flag(args, "l", "LPIHT", &[]) {
        return None;
    }
    r.cwd = operands(r, args, "LPIHT")? == 0;
    Some(())
}

fn file(r: &mut Reads, args: &[Arg]) -> Option<()> {
    // `-f` reads the files a file names, `-m` a colon-separated list of magic files.
    if has_flag(args, "fm", "eFP", &["--files-from", "--magic-file"]) {
        return None;
    }
    plain(r, args, false)
}

fn date(r: &mut Reads, args: &[Arg]) -> Option<()> {
    for a in args {
        if a.text.starts_with("--") {
            r.long_value(a)?;
        } else if a.is_option() {
            // GNU `-f datefile` and `-r reference` written as one word.
            match a.text[1..].split_once(['f', 'r']) {
                Some((_, value)) if !value.is_empty() => r.attached(value),
                _ => {}
            }
        } else if !a.text.starts_with('+') {
            r.arg(a)?;
        }
    }
    Some(())
}

fn test(r: &mut Reads, args: &[Arg]) -> Option<()> {
    const STRINGS: [&str; 11] = [
        "=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge",
    ];
    let op = |i: usize| args.get(i).map(|a| a.text);
    // A lone word is only tested for being empty.
    if args.len() == 1 {
        return Some(());
    }
    for (i, a) in args.iter().enumerate() {
        let compared = op(i + 1).is_some_and(|o| STRINGS.contains(&o))
            || i > 0 && op(i - 1).is_some_and(|o| STRINGS.contains(&o) || matches!(o, "-n" | "-z"));
        let operator = STRINGS.contains(&a.text) || a.is_option() || matches!(a.text, "!" | "-");
        if !compared && !operator {
            r.arg(a)?;
        }
    }
    Some(())
}

/// The options of `grep` and `rg`, to tell the pattern from the files.
struct Search {
    rg: bool,
    /// Short options that take no value.
    flags: &'static str,
    /// Short options that take one.
    valued: &'static str,
    long_flags: &'static [&'static str],
    long_valued: &'static [&'static str],
}

const GREP: Search = Search {
    rg: false,
    flags: "EFGPivwxclLnhHoqsraIbzZTuUVyJMOp0123456789",
    valued: "efmABCdD",
    long_flags: &[
        "basic-regexp",
        "byte-offset",
        "color",
        "colour",
        "count",
        "extended-regexp",
        "files-with-matches",
        "files-without-match",
        "fixed-strings",
        "ignore-case",
        "invert-match",
        "line-buffered",
        "line-number",
        "line-regexp",
        "no-filename",
        "no-messages",
        "null",
        "null-data",
        "only-matching",
        "perl-regexp",
        "quiet",
        "recursive",
        "silent",
        "text",
        "with-filename",
        "word-regexp",
    ],
    long_valued: &[
        "after-context",
        "before-context",
        "binary-files",
        "devices",
        "directories",
        "exclude",
        "exclude-dir",
        "exclude-from",
        "file",
        "include",
        "include-dir",
        "label",
        "max-count",
        "regexp",
    ],
};

const RG: Search = Search {
    rg: true,
    flags: "abcFhHiIlnNopPqsSuUvVwx.0",
    valued: "efgtTABCmMdjrE",
    long_flags: &[
        "byte-offset",
        "case-sensitive",
        "column",
        "count",
        "count-matches",
        "crlf",
        "files",
        "files-with-matches",
        "files-without-match",
        "fixed-strings",
        "glob-case-insensitive",
        "heading",
        "hidden",
        "ignore-case",
        "invert-match",
        "json",
        "line-number",
        "line-regexp",
        "max-columns-preview",
        "multiline",
        "multiline-dotall",
        "no-config",
        "no-filename",
        "no-heading",
        "no-ignore",
        "no-ignore-vcs",
        "no-line-number",
        "no-messages",
        "no-require-git",
        "null",
        "null-data",
        "one-file-system",
        "only-matching",
        "passthru",
        "pcre2",
        "pretty",
        "quiet",
        "smart-case",
        "stats",
        "text",
        "trim",
        "type-list",
        "vimgrep",
        "with-filename",
        "word-regexp",
    ],
    long_valued: &[
        "after-context",
        "before-context",
        "color",
        "colors",
        "context",
        "context-separator",
        "dfa-size-limit",
        "encoding",
        "engine",
        "field-context-separator",
        "field-match-separator",
        "file",
        "glob",
        "hyperlink-format",
        "iglob",
        "ignore-file",
        "max-columns",
        "max-count",
        "max-depth",
        "max-filesize",
        "maxdepth",
        "path-separator",
        "pre-glob",
        "regex-size-limit",
        "regexp",
        "replace",
        "sort",
        "sortr",
        "threads",
        "type",
        "type-add",
        "type-clear",
        "type-not",
    ],
};

fn search(r: &mut Reads, args: &[Arg], s: &Search) -> Option<()> {
    // Following links while recursing: rg `-L`, GNU grep `-R`, BSD grep `-S`.
    let follows = if s.rg {
        has_flag(args, "L", s.valued, &["--follow"])
    } else {
        has_flag(args, "RS", s.valued, &["--dereference-recursive"])
    };
    if follows {
        return None;
    }
    let mut operands = Vec::new();
    // The pattern comes from an option, or there is none.
    let mut no_pattern = false;
    // Set when an option is not understood: then every operand counts as a file.
    let mut unsure = false;
    let mut recursive = s.rg;
    let (mut i, mut options) = (0, true);
    while i < args.len() {
        let a = &args[i];
        // The option's name, and its value when written into it.
        let mut option: Option<(String, Option<&str>)> = None;
        if options && a.text == "--" {
            options = false;
        } else if options && a.text.starts_with("--") {
            let (name, value) = match a.text[2..].split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (&a.text[2..], None),
            };
            let valued = s.long_valued.contains(&name);
            if !valued && !s.long_flags.contains(&name) {
                unsure = true;
                r.long_value(a)?;
            }
            recursive |= name == "recursive";
            no_pattern |= matches!(name, "files" | "type-list");
            if valued {
                option = Some((name.to_string(), value));
            } else if value.is_some() && a.vals.is_none() {
                return None;
            }
        } else if options && a.is_option() {
            let letters = &a.text[1..];
            for (at, c) in letters.char_indices() {
                recursive |= c == 'r';
                if s.valued.contains(c) {
                    let rest = &letters[at + c.len_utf8()..];
                    option = Some((c.to_string(), (!rest.is_empty()).then_some(rest)));
                    break;
                }
                unsure |= !s.flags.contains(c);
            }
        } else {
            operands.push(a);
        }
        if let Some((name, value)) = option {
            // The value is the next argument.
            let next = match value {
                Some(_) => None,
                None => {
                    i += 1;
                    args.get(i)
                }
            };
            recursive |= (name == "directories" || name == "d" && !s.rg)
                && value.or(next.map(|n| n.text)) == Some("recurse");
            no_pattern |= matches!(name.as_str(), "e" | "regexp" | "f" | "file");
            // Every value but a pattern is checked: it names a file (`-f`), or is a number or
            // a word, which as a relative name costs nothing.
            let pattern = matches!(
                name.as_str(),
                "e" | "regexp" | "g" | "glob" | "iglob" | "include" | "exclude" | "exclude-dir"
            ) || s.rg && matches!(name.as_str(), "r" | "replace");
            match (value, next) {
                _ if pattern => {}
                (Some(v), _) if !a.text.contains('$') => r.attached(v),
                (Some(_), _) => r.long_value(a)?,
                (None, Some(n)) => r.arg(n)?,
                (None, None) => {}
            }
        }
        i += 1;
    }
    let skip = usize::from(!no_pattern && !unsure && !operands.is_empty());
    for a in operands.iter().skip(skip) {
        r.arg(a)?;
    }
    r.cwd = recursive && operands.len() == skip;
    Some(())
}

fn find(r: &mut Reads, args: &[Arg]) -> Option<()> {
    if args
        .iter()
        .any(|a| matches!(a.text, "-L" | "-follow" | "-files0-from"))
    {
        return None;
    }
    let mut i = 0;
    let mut starts = 0;
    // Options before the starting points; BSD find lets them be bundled (`-LE`).
    while let Some(a) = args.get(i) {
        let bundle = a
            .text
            .strip_prefix('-')
            .filter(|c| !c.is_empty() && c.chars().all(|c| "HLPEXdsx".contains(c)));
        match a.text {
            "--" => {}
            "-D" => i += 1,
            "-f" => {
                i += 1;
                r.arg(args.get(i)?)?;
                starts += 1;
            }
            o if o.starts_with("-O") => {}
            _ => match bundle {
                Some(c) if c.contains('L') => return None,
                Some(_) => {}
                None => break,
            },
        }
        i += 1;
    }
    while let Some(a) = args.get(i) {
        if a.is_option() || matches!(a.text, "(" | ")" | "!" | ",") {
            break;
        }
        r.arg(a)?;
        starts += 1;
        i += 1;
    }
    r.cwd = starts == 0;
    // The expression. A value is checked unless it is a name pattern: it is a file
    // (`-newer`), or a number or a word, which as a relative name costs nothing.
    const PATTERNS: [&str; 10] = [
        "-name",
        "-iname",
        "-path",
        "-ipath",
        "-regex",
        "-iregex",
        "-wholename",
        "-iwholename",
        "-lname",
        "-ilname",
    ];
    while let Some(a) = args.get(i) {
        if PATTERNS.contains(&a.text) {
            i += 1;
        } else if !a.is_option() && !matches!(a.text, "(" | ")" | "!" | ",") {
            r.arg(a)?;
        }
        i += 1;
    }
    Some(())
}

fn sed(r: &mut Reads, args: &[Arg]) -> Option<()> {
    // With `-e` anywhere, every other word is a file.
    let mut script = args.iter().any(|a| a.text == "-e");
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.text == "-e" {
            i += 1;
        } else if !a.is_option() {
            if script {
                r.arg(a)?;
            }
            script = true;
        }
        i += 1;
    }
    Some(())
}

fn awk(r: &mut Reads, args: &[Arg]) -> Option<()> {
    let mut i = 0;
    while let Some(a) = args.get(i) {
        match a.text {
            "-F" | "-v" => i += 2,
            "--" => {
                i += 1;
                break;
            }
            _ if a.is_option() => i += 1,
            _ => break,
        }
    }
    // A program can point awk at other files through its argument list.
    let program = args.get(i)?.text;
    if ["ARGV", "ARGC", "SYMTAB"]
        .iter()
        .any(|bad| program.contains(bad))
    {
        return None;
    }
    for a in args.iter().skip(i + 1) {
        let assigns = a.text.split_once('=').is_some_and(|(name, _)| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if !assigns {
            r.arg(a)?;
        }
    }
    Some(())
}

/// Every argument of a git command that could be a file: with a path outside the repository
/// `git diff` compares files on disk, and some options read one.
fn git(r: &mut Reads, args: &[Arg]) -> Option<()> {
    r.cwd = true;
    let mut i = 0;
    while args.get(i).is_some_and(|a| a.text == "--no-pager") {
        i += 1;
    }
    let sub = args.get(i)?.text;
    i += 1;
    let history = matches!(sub, "log" | "show" | "diff");
    let mut options = true;
    while let Some(a) = args.get(i) {
        if options && a.text == "--" {
            options = false;
        } else if options && a.text.starts_with("--") {
            if matches!(a.text, "--grep" | "--author" | "--committer")
                || sub == "ls-files" && a.text == "--exclude"
            {
                i += 1;
            }
            r.long_value(a)?;
        } else if options && a.is_option() {
            let letters = &a.text[1..];
            // Options whose value is a pattern or a line range, not a file to open.
            let pattern = history && matches!(letters, "S" | "G")
                || sub == "ls-files" && letters == "x"
                || (history || sub == "blame") && letters == "L";
            if pattern {
                i += 1;
            } else if let Some(file) = letters.strip_prefix('O') {
                if !file.is_empty() {
                    r.attached(file);
                }
            } else {
                // `ls-files -X <file>` and `blame -S <revs-file>`, which may be bundled with
                // other letters and written as one word.
                let flag = match sub {
                    "ls-files" => Some('X'),
                    "blame" => Some('S'),
                    _ => None,
                };
                if let Some((_, file)) = flag.and_then(|f| letters.split_once(f)) {
                    if !file.is_empty() {
                        r.attached(file);
                    }
                }
            }
        } else {
            r.arg(a)?;
        }
        i += 1;
    }
    Some(())
}

/// Is it `cd`, which reads nothing but moves what follows?
pub fn is_cd(cmd: &[Word]) -> bool {
    cmd.first().is_some_and(|w| w.text == "cd")
}

/// Commands (allowed by the user's rules) after which the directory cannot be told.
pub fn moves_shell(cmd: &[Word]) -> bool {
    cmd.first().is_some_and(|w| {
        matches!(
            w.text.as_str(),
            "pushd" | "popd" | "builtin" | "command" | "eval" | "source" | "." | "chdir"
        )
    })
}
