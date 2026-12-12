//! Is a shell command line read-only? A conservative, dependency-free classifier.
//!
//! [`parse`] splits a script on `;`, `&&`, `||`, `|` and newlines with real shell-word rules
//! (quotes, escapes) and refuses anything it cannot reason about: command substitution,
//! backticks, subshells, groups, background `&`, heredocs, input redirection, comments, and any
//! output redirection except to `/dev/null` or a descriptor (`2>&1`). [`command_ok`] then
//! checks one command against a small allowlist with per-command flag vetoes. Anything
//! unknown is "not read-only", i.e. the user is asked.

/// One shell word, quotes removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// Written with no quoting or escaping (needed to recognise `for`/`do`/`done`).
    pub plain: bool,
}

/// One simple command (or compound-command keyword line) of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub words: Vec<Word>,
    /// The raw source of the segment, trimmed.
    pub raw: String,
}

/// `$` is only safe as a plain variable reference (`$x`, `${x}`, `$1`, `$?`); never `$(`.
fn dollar_ok(chars: &[(usize, char)], i: usize) -> bool {
    match chars.get(i + 1).map(|c| c.1) {
        Some('(') => false,
        Some('{') => {
            let mut j = i + 2;
            let mut n = 0;
            while let Some(&(_, c)) = chars.get(j) {
                if c == '}' {
                    return n > 0;
                }
                if !(c.is_ascii_alphanumeric() || c == '_') {
                    return false;
                }
                n += 1;
                j += 1;
            }
            false
        }
        _ => true,
    }
}

/// Split `script` into segments, or `None` when it uses anything beyond the supported subset.
pub fn parse(script: &str) -> Option<Vec<Seg>> {
    let chars: Vec<(usize, char)> = script.char_indices().collect();
    let mut segs = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut plain = true;
    let mut start = 0usize;
    let mut i = 0;

    macro_rules! flush {
        () => {
            if has {
                words.push(Word {
                    text: std::mem::take(&mut cur),
                    plain,
                });
            }
            has = false;
            plain = true;
        };
    }
    macro_rules! end_seg {
        ($at:expr) => {
            flush!();
            if !words.is_empty() {
                segs.push(Seg {
                    words: std::mem::take(&mut words),
                    raw: script[start..$at].trim().to_string(),
                });
            }
            words.clear();
        };
    }
    let at = |i: usize| chars.get(i).map_or(script.len(), |c| c.0);

    while i < chars.len() {
        let (pos, c) = chars[i];
        match c {
            ' ' | '\t' => {
                flush!();
            }
            '\n' | ';' => {
                end_seg!(pos);
                start = pos + 1;
            }
            '&' => {
                if chars.get(i + 1).map(|c| c.1) != Some('&') {
                    return None;
                }
                end_seg!(pos);
                i += 1;
                start = at(i + 1);
            }
            '|' => {
                end_seg!(pos);
                if chars.get(i + 1).map(|c| c.1) == Some('|') {
                    i += 1;
                }
                start = at(i + 1);
            }
            '<' | '(' | ')' | '{' | '}' | '`' => return None,
            '#' if !has => return None,
            '>' => {
                // `2>` : a bare descriptor number belongs to the redirection.
                if has && plain && cur.chars().all(|c| c.is_ascii_digit()) {
                    cur.clear();
                    has = false;
                } else {
                    flush!();
                }
                i += 1;
                if chars.get(i).map(|c| c.1) == Some('>') {
                    i += 1;
                }
                if chars.get(i).map(|c| c.1) == Some('&') {
                    i += 1;
                    let n = chars[i.min(chars.len())..]
                        .iter()
                        .take_while(|c| c.1.is_ascii_digit())
                        .count();
                    if n == 0 {
                        return None;
                    }
                    i += n;
                } else {
                    while matches!(chars.get(i).map(|c| c.1), Some(' ' | '\t')) {
                        i += 1;
                    }
                    let target = "/dev/null";
                    let ok = chars.len() >= i + target.len()
                        && chars[i..i + target.len()]
                            .iter()
                            .map(|c| c.1)
                            .eq(target.chars());
                    i += target.len();
                    let after = chars.get(i).map(|c| c.1);
                    if !ok || !matches!(after, None | Some(' ' | '\t' | '\n' | ';' | '&' | '|')) {
                        return None;
                    }
                }
                continue;
            }
            '\\' => {
                let n = chars.get(i + 1)?.1;
                if n == '\n' {
                    return None;
                }
                cur.push(n);
                has = true;
                plain = false;
                i += 1;
            }
            '\'' => {
                has = true;
                plain = false;
                i += 1;
                loop {
                    let ch = chars.get(i)?.1;
                    if ch == '\'' {
                        break;
                    }
                    cur.push(ch);
                    i += 1;
                }
            }
            '"' => {
                has = true;
                plain = false;
                i += 1;
                loop {
                    let ch = chars.get(i)?.1;
                    match ch {
                        '"' => break,
                        '`' => return None,
                        '$' if !dollar_ok(&chars, i) => return None,
                        '\\' => {
                            i += 1;
                            let n = chars.get(i)?.1;
                            if !matches!(n, '"' | '\\' | '$' | '`') {
                                cur.push('\\');
                            }
                            cur.push(n);
                        }
                        _ => cur.push(ch),
                    }
                    i += 1;
                }
            }
            '$' => {
                if !dollar_ok(&chars, i) {
                    return None;
                }
                cur.push('$');
                has = true;
            }
            _ => {
                cur.push(c);
                has = true;
            }
        }
        i += 1;
    }
    if has {
        words.push(Word { text: cur, plain });
    }
    if !words.is_empty() {
        segs.push(Seg {
            words,
            raw: script[start..].trim().to_string(),
        });
    }
    Some(segs)
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Strip the `for`/`do`/`then`/`if`... scaffolding off a segment. `None`: not valid scaffolding
/// (a malformed `for`). `Some(&[])`: nothing but scaffolding. Otherwise the command inside.
pub fn strip_keywords(mut w: &[Word]) -> Option<&[Word]> {
    while let Some(first) = w.first() {
        if !first.plain {
            break;
        }
        match first.text.as_str() {
            "do" | "then" | "else" | "elif" | "if" => w = &w[1..],
            "done" | "fi" => return (w.len() == 1).then_some(&w[..0]),
            "for" => {
                let ok = w.len() >= 3 && is_ident(&w[1].text) && w[2].plain && w[2].text == "in";
                return ok.then_some(&w[..0]);
            }
            _ => break,
        }
    }
    Some(w)
}

/// Are all the segments' commands read-only?
pub fn script_ok(script: &str) -> bool {
    let Some(segs) = parse(script) else {
        return false;
    };
    segs.iter().all(|s| match strip_keywords(&s.words) {
        Some([]) => true,
        Some(cmd) => command_ok(cmd),
        None => false,
    })
}

/// A `sed` script of only `p`, `P`, `d`, `q`, `=` commands (optionally addressed): no `w`, `e`,
/// `r`, `s///e|w`, ...
fn sed_script_ok(script: &str) -> bool {
    fn addr(s: &str) -> Option<&str> {
        if let Some(r) = s.strip_prefix('$') {
            return Some(r);
        }
        if let Some(r) = s.strip_prefix('/') {
            let end = r.find('/')?;
            if r[..end].contains('\\') {
                return None;
            }
            return Some(&r[end + 1..]);
        }
        let n = s.chars().take_while(char::is_ascii_digit).count();
        (n > 0).then(|| &s[n..])
    }
    script.split([';', '\n']).all(|cmd| {
        let mut r = cmd.trim();
        if r.is_empty() {
            return true;
        }
        if let Some(rest) = addr(r) {
            r = rest.trim_start();
            if let Some(rest) = r.strip_prefix(',') {
                match addr(rest.trim_start()) {
                    Some(rest) => r = rest.trim_start(),
                    None => return false,
                }
            }
        }
        r = r.strip_prefix('!').unwrap_or(r).trim_start();
        matches!(r, "p" | "P" | "d" | "q" | "=")
    })
}

fn awk_ok(args: &[&str]) -> bool {
    let mut i = 0;
    let mut prog = None;
    while i < args.len() {
        let a = args[i];
        if a == "-F" || a == "-v" {
            i += 2;
            continue;
        }
        if (a.starts_with("-F") && a.len() > 2)
            || (a.starts_with("-v") && a.len() > 2 && a.contains('='))
        {
            i += 1;
            continue;
        }
        if a == "--" {
            i += 1;
            prog = args.get(i);
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            return false;
        }
        prog = Some(&args[i]);
        break;
    }
    let Some(p) = prog else { return false };
    !["system", ">", "|", "getline", "@"]
        .iter()
        .any(|bad| p.contains(bad))
}

fn find_ok(args: &[&str]) -> bool {
    const BAD: [&str; 9] = [
        "-exec", "-execdir", "-ok", "-okdir", "-delete", "-fprint", "-fprint0", "-fprintf", "-fls",
    ];
    !args.iter().any(|a| BAD.contains(a))
}

fn git_ok(args: &[&str]) -> bool {
    let mut i = 0;
    while args.get(i) == Some(&"--no-pager") {
        i += 1;
    }
    let Some(sub) = args.get(i) else { return false };
    let rest = &args[i + 1..];
    if rest.iter().any(|a| {
        *a == "-o"
            || a.starts_with("--output")
            || *a == "--ext-diff"
            || a.starts_with("--open-files-in-pager")
            || *a == "--no-index"
    }) {
        return false;
    }
    match *sub {
        "status" | "log" | "show" | "diff" | "rev-parse" | "ls-files" | "blame" => true,
        "branch" => {
            let list = rest.contains(&"--list");
            !rest.is_empty()
                && rest.iter().all(|a| {
                    matches!(
                        *a,
                        "--show-current"
                            | "--list"
                            | "-a"
                            | "--all"
                            | "-r"
                            | "--remotes"
                            | "-v"
                            | "-vv"
                            | "--verbose"
                    ) || (list && !a.starts_with('-'))
                })
        }
        "remote" => matches!(rest, ["-v"] | ["--verbose"]),
        _ => false,
    }
}

fn sed_ok(args: &[&str]) -> bool {
    let (mut quiet, mut script, mut i) = (false, None, 0);
    while i < args.len() {
        match args[i] {
            "-n" | "--quiet" | "--silent" => quiet = true,
            "-E" | "-r" | "-s" | "--regexp-extended" => {}
            "-e" => {
                i += 1;
                match args.get(i) {
                    Some(s) if sed_script_ok(s) => script = Some(()),
                    _ => return false,
                }
            }
            a if a.starts_with('-') && a.len() > 1 => return false,
            a => {
                if script.is_none() {
                    if !sed_script_ok(a) {
                        return false;
                    }
                    script = Some(());
                }
                // later non-flag words are input files
            }
        }
        i += 1;
    }
    quiet && script.is_some()
}

/// Is this one command (words, quotes removed) on the read-only allowlist?
pub fn command_ok(words: &[Word]) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    if first.text.contains(['$', '=', '/']) {
        return false;
    }
    let args: Vec<&str> = words[1..].iter().map(|w| w.text.as_str()).collect();
    if args.iter().any(|a| a.starts_with("--output")) {
        return false;
    }
    match first.text.as_str() {
        "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "echo" | "printf" | "stat" | "which"
        | "test" => true,
        "[" => args.last() == Some(&"]"),
        "tree" => !args.contains(&"-o"),
        "file" => !args
            .iter()
            .any(|a| a.starts_with("-C") || *a == "--compile"),
        "date" => !args
            .iter()
            .any(|a| a.starts_with("-s") || a.starts_with("--set")),
        "env" => args.is_empty(),
        "rg" => !args.iter().any(|a| {
            a.starts_with("--pre")
                || a.starts_with("--hostname-bin")
                || *a == "-z"
                || *a == "--search-zip"
        }),
        "grep" => true,
        "find" => find_ok(&args),
        "sed" => sed_ok(&args),
        "awk" => awk_ok(&args),
        "git" => git_ok(&args),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> bool {
        script_ok(s)
    }

    #[test]
    fn plain_reads_pass() {
        for s in [
            "pwd",
            "pwd; git status",
            "git status && git log --oneline -5 | head -20",
            "ls -la src | wc -l",
            "cat 'a b.txt'",
            "rg -n \"foo|bar\" crates/",
            "rg -o foo . 2>/dev/null",
            "rg foo . 2>&1 | head",
            "echo hi >/dev/null",
            "echo \"$HOME ${USER}\"",
            "find . -name '*.rs' -not -path './target/*'",
            "sed -n '1,40p' file.rs",
            "sed -n -e '/foo/,/bar/p' file.rs",
            "sed -n '$p' f",
            "awk '{print $1}' f",
            "awk -F: '{print $1, $3}' /etc/passwd",
            "git branch --show-current",
            "git branch --list 'feat*'",
            "git branch -a",
            "git remote -v",
            "git --no-pager diff HEAD~1",
            "git rev-parse --show-toplevel",
            "git ls-files | head",
            "git blame src/main.rs",
            "tree -L 2",
            "file a.bin",
            "stat -f %z a",
            "which cargo",
            "env",
            "date +%s",
            "test -f Cargo.toml && echo yes",
            "[ -d wt ] && echo yes",
            "printf '%s\\n' a b",
            "for f in a.rs b.rs; do sed -n '1,5p' \"$f\"; done",
            "for f in *.md\ndo\n  head -3 \"$f\"\ndone",
            "if [ -f x ]; then cat x; else echo none; fi",
            "for f in a b; do echo $f; done | head",
        ] {
            assert!(ok(s), "should pass: {s}");
        }
    }

    #[test]
    fn writes_and_redirections_fail() {
        for s in [
            "echo hi > out.txt",
            "echo hi >> out.txt",
            "echo hi >out.txt",
            "cat a 2> err.txt",
            "cat a >/dev/nullx",
            "cat < in",
            "cat <<EOF\nhi\nEOF",
            "ls | tee out",
            "tee out",
            "sed -i 's/a/b/' f",
            "sed -i.bak 's/a/b/' f",
            "sed --in-place s/a/b/ f",
            "sed -n 'w out' f",
            "sed -n 's/a/b/w out' f",
            "sed -n '1e ls' f",
            "sed 's/a/b/' f",
            "sed -n -f script.sed f",
            "sed -n",
            "find . -delete",
            "find . -name x -exec rm {} \\;",
            "find . -fprint out",
            "find . -execdir ls ;",
            "find . -ok rm x ;",
            "git push",
            "git push origin main",
            "git commit -m x",
            "git checkout main",
            "git branch newbranch",
            "git branch -D x",
            "git branch -m a b",
            "git remote add x y",
            "git remote",
            "git -c core.pager=evil log",
            "git -C /tmp status",
            "git diff --output=out",
            "git log --output out",
            "git diff --ext-diff",
            "git config user.name x",
            "git",
            "echo $(rm -rf x)",
            "echo \"$(rm x)\"",
            "echo `rm x`",
            "echo \"`rm x`\"",
            "ls $(pwd)",
            "echo ${x:=1}",
            "bash -c 'ls'",
            "sh -c ls",
            "xargs rm",
            "ls | xargs cat",
            "FOO=1 rm x",
            "FOO=1 ls",
            "rm x",
            "rm -rf /",
            "mv a b",
            "cp a b",
            "touch x",
            "curl http://x",
            "sort -o out in",
            "tree -o out",
            "file -C",
            "date -s 2020-01-01",
            "env FOO=1 rm x",
            "env rm x",
            "rg --pre 'sh' foo",
            "rg --pre=sh foo",
            "rg -z foo",
            "ls --output=x",
            "awk 'BEGIN{system(\"rm x\")}'",
            "awk '{print > \"out\"}' f",
            "awk '{print | \"sh\"}' f",
            "awk -f prog.awk f",
            "awk -i inplace '{print}' f",
            "awk",
            "ls &",
            "sleep 1 & ls",
            "(ls)",
            "{ ls; }",
            "ls # comment",
            "/bin/ls",
            "./ls",
            "$CMD",
            "'ls'x/y",
            "for f in $(ls); do cat $f; done",
            "for f in a; do rm $f; done",
            "for f in a; do $f; done",
            "for in a; do ls; done",
            "ls; rm x",
            "ls && rm x",
            "ls || rm x",
            "ls | rm x",
            "ls\nrm x",
            "echo 'unterminated",
            "echo \"unterminated",
            "ls \\\nrm x",
            "[ -f x",
            "while true; do ls; done",
            "! ls",
            "ls |& tee x",
            "&> out ls",
            "ls >&",
        ] {
            assert!(!ok(s), "should NOT pass: {s}");
        }
    }

    #[test]
    fn quoted_operators_do_not_split() {
        let segs = parse("echo 'a; rm x' \"b && c\" | wc").unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].words[1].text, "a; rm x");
        assert!(ok("echo 'a; rm x' \"b && c\" | wc"));
    }

    #[test]
    fn keywords_only_count_when_plain() {
        assert!(!ok("'do' rm x"));
        assert!(!ok("\"done\" x"));
    }
}
