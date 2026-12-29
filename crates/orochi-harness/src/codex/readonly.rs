//! Is a shell command line read-only? A conservative, dependency-free classifier.
//!
//! [`parse`] splits a script on `;`, `&&`, `||`, `|` and newlines with real shell-word rules
//! (quotes, escapes) and refuses anything it cannot reason about: command substitution,
//! backticks, subshells, groups, background `&`, heredocs, input redirection, comments, and any
//! output redirection except to `/dev/null` or a descriptor (`2>&1`). [`command_ok`] then
//! checks one command against a small allowlist with per-command flag vetoes. Anything
//! unknown is "not read-only", i.e. the user is asked.
//!
//! The script may run under bash or zsh, and what a command gets is not always what was
//! written: expansions and globs can add arguments. For the commands whose flags are vetoed,
//! every argument must be what it reads as (see [`fixed`]).

use std::collections::HashMap;

/// One shell word, quotes removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// Written with no quoting or escaping (needed to recognise `for`/`do`/`done`).
    pub plain: bool,
    /// The parameter expansions in it, in order.
    pub vars: Vec<Expansion>,
    /// Has an unquoted glob that can match a file named like an option.
    pub loose_glob: bool,
    /// Has any unquoted `*`, `?` or `[`, so the shell expands it against the disk.
    pub glob: bool,
}

/// A `$name` / `${name}` the shell replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expansion {
    /// Byte offset of the `$` in [`Word::text`].
    pub at: usize,
    /// `None`: not a plain variable (`$1`, `$@`, or one with a zsh modifier or subscript
    /// after it, which rewrites the value: `$f:s/a/-x/`).
    pub name: Option<String>,
    /// Inside double quotes, so it stays part of one argument.
    pub quoted: bool,
}

/// What stands before a segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sep {
    /// Nothing: the first one.
    Start,
    /// `;` or a newline.
    Semi,
    /// `&&`
    And,
    /// `||`
    Or,
    /// `|`
    Pipe,
}

/// One simple command (or compound-command keyword line) of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub words: Vec<Word>,
    /// The raw source of the segment, trimmed.
    pub raw: String,
    /// The operator before it.
    pub sep: Sep,
}

/// `$` is only safe as a plain variable reference (`$x`, `${x}`, `$1`, `$?`); never `$(`,
/// bash's arithmetic `$[`, or zsh's `$=` `$~` `$^` `$+`, which split or rewrite values.
fn dollar_ok(chars: &[(usize, char)], i: usize) -> bool {
    match chars.get(i + 1).map(|c| c.1) {
        Some('(' | '[' | '=' | '~' | '^' | '+') => false,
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

/// What the `$` at `i` (which passed [`dollar_ok`]) expands: `None` for a literal `$`,
/// otherwise the [`Expansion::name`].
fn expansion(chars: &[(usize, char)], i: usize) -> Option<Option<String>> {
    let c = |j: usize| chars.get(j).map(|c| c.1);
    let braced = c(i + 1) == Some('{');
    let mut j = i + 1 + usize::from(braced);
    let first = c(j)?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return (braced || first.is_ascii_digit() || "?@*#!$-".contains(first)).then_some(None);
    }
    let mut name = String::new();
    while let Some(ch) = c(j).filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_') {
        name.push(ch);
        j += 1;
    }
    j += usize::from(braced);
    Some((!matches!(c(j), Some(':' | '['))).then_some(name))
}

/// Split `script` into segments, or `None` when it uses anything beyond the supported subset.
pub fn parse(script: &str) -> Option<Vec<Seg>> {
    let chars: Vec<(usize, char)> = script.char_indices().collect();
    let mut segs = Vec::new();
    let mut words: Vec<Word> = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut plain = true;
    let mut vars: Vec<Expansion> = Vec::new();
    let mut loose_glob = false;
    let mut glob = false;
    let mut sep = Sep::Start;
    let mut start = 0usize;
    let mut i = 0;

    macro_rules! flush {
        () => {
            if has {
                words.push(Word {
                    text: std::mem::take(&mut cur),
                    plain,
                    vars: std::mem::take(&mut vars),
                    loose_glob,
                    glob,
                });
            }
            has = false;
            plain = true;
            loose_glob = false;
            glob = false;
        };
    }
    macro_rules! end_seg {
        ($at:expr, $next:expr) => {
            flush!();
            let ended = !words.is_empty();
            if ended {
                segs.push(Seg {
                    words: std::mem::take(&mut words),
                    raw: script[start..$at].trim().to_string(),
                    sep,
                });
            }
            words.clear();
            // A newline after `&&`, `||` or `|` only continues the line.
            if ended || $next != Sep::Semi {
                sep = $next;
            }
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
                end_seg!(pos, Sep::Semi);
                start = pos + 1;
            }
            '&' => {
                if chars.get(i + 1).map(|c| c.1) != Some('&') {
                    return None;
                }
                end_seg!(pos, Sep::And);
                i += 1;
                start = at(i + 1);
            }
            '|' => {
                let or = chars.get(i + 1).map(|c| c.1) == Some('|');
                end_seg!(pos, if or { Sep::Or } else { Sep::Pipe });
                if or {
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
                        '$' => {
                            if !dollar_ok(&chars, i) {
                                return None;
                            }
                            if let Some(name) = expansion(&chars, i) {
                                vars.push(Expansion {
                                    at: cur.len(),
                                    name,
                                    quoted: true,
                                });
                            }
                            cur.push('$');
                        }
                        '\\' => {
                            i += 1;
                            let n = chars.get(i)?.1;
                            // A line continuation joins what is around it.
                            if n == '\n' {
                                return None;
                            }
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
                // `$'...'` and `$"..."` are quoting of their own (`$'\x2d'` is `-`).
                let quoting = matches!(chars.get(i + 1).map(|c| c.1), Some('\'' | '"'));
                if quoting || !dollar_ok(&chars, i) {
                    return None;
                }
                if let Some(name) = expansion(&chars, i) {
                    vars.push(Expansion {
                        at: cur.len(),
                        name,
                        quoted: false,
                    });
                }
                cur.push('$');
                has = true;
            }
            _ => {
                let option_name_fixed = cur.starts_with("--") && cur.contains('=');
                let could_be_option = cur.is_empty() || cur.starts_with('-') && !option_name_fixed;
                glob |= matches!(c, '*' | '?' | '[');
                loose_glob |= matches!(c, '*' | '?' | '[') && could_be_option;
                cur.push(c);
                has = true;
            }
        }
        i += 1;
    }
    if has {
        words.push(Word {
            text: cur,
            plain,
            vars,
            loose_glob,
            glob,
        });
    }
    if !words.is_empty() {
        segs.push(Seg {
            words,
            raw: script[start..].trim().to_string(),
            sep,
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

/// May a loop assign `name`? Not the variables that change how later commands run: the
/// environment's (upper case), zsh's arrays tied to them, and `_`, which the shell reassigns.
fn is_loop_var(name: &str) -> bool {
    const SPECIAL: [&str; 9] = [
        "_",
        "argv",
        "cdpath",
        "fpath",
        "histchars",
        "mailpath",
        "manpath",
        "module_path",
        "path",
    ];
    is_ident(name) && !name.chars().any(|c| c.is_ascii_uppercase()) && !SPECIAL.contains(&name)
}

/// Text some shell contexts run when they evaluate a value (`test -v 'x[$(cmd)]'`).
fn holds_substitution(w: &Word) -> bool {
    w.text.contains("$(") || w.text.contains('`')
}

/// The words after the plain `do` / `then` / `else` / `elif` / `if` openers.
fn skip_openers(mut w: &[Word]) -> &[Word] {
    while let Some(first) = w.first() {
        if !(first.plain && matches!(first.text.as_str(), "do" | "then" | "else" | "elif" | "if")) {
            break;
        }
        w = &w[1..];
    }
    w
}

/// Strip the `for`/`do`/`then`/`if`... scaffolding off a segment. `None`: not valid scaffolding
/// (a malformed `for`). `Some(&[])`: nothing but scaffolding. Otherwise the command inside.
pub fn strip_keywords(w: &[Word]) -> Option<&[Word]> {
    let w = skip_openers(w);
    match w.first().filter(|f| f.plain).map(|f| f.text.as_str()) {
        Some("done" | "fi") => (w.len() == 1).then_some(&w[..0]),
        Some("for") => {
            let ok = w.len() >= 3
                && is_loop_var(&w[1].text)
                && w[2].plain
                && w[2].text == "in"
                && !w[3..].iter().any(holds_substitution);
            ok.then_some(&w[..0])
        }
        _ => Some(w),
    }
}

/// What a variable can hold, as far as the script shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Holds {
    /// Unknown, or something that could pass for an option.
    Anything,
    /// A plain operand while it stays one argument (quoted).
    Operand,
    /// A plain operand even unquoted: nothing to split or glob.
    Word,
}

/// What the script's `for` loops bind.
#[derive(Debug, Default)]
pub struct Vars(HashMap<String, Holds>);

impl Vars {
    /// Over the whole script, so the least safe loop over a name counts.
    pub fn of(segs: &[Seg]) -> Vars {
        let mut vars = HashMap::new();
        for seg in segs {
            let [kw, name, _in, values @ ..] = skip_openers(&seg.words) else {
                continue;
            };
            if !(kw.plain && kw.text == "for") {
                continue;
            }
            let holds = values.iter().map(value_holds).min().unwrap_or(Holds::Word);
            let held = vars.entry(name.text.clone()).or_insert(holds);
            *held = holds.min(*held);
        }
        Vars(vars)
    }

    fn holds(&self, name: &str) -> Holds {
        match name {
            "HOME" | "PWD" => Holds::Word,
            _ => self.0.get(name).copied().unwrap_or(Holds::Anything),
        }
    }
}

fn value_holds(w: &Word) -> Holds {
    if !w.vars.is_empty() || w.loose_glob || w.text.is_empty() || w.text.starts_with('-') {
        Holds::Anything
    } else if w
        .text
        .contains(|c: char| c.is_whitespace() || "*?[".contains(c))
    {
        Holds::Operand
    } else {
        Holds::Word
    }
}

/// Is this argument only ever what it reads as, never an extra or different option? Not a
/// glob that can match option-like file names, and an expansion only behind a literal start
/// that settles what the word is, or of loop variables that hold plain operands.
fn fixed(w: &Word, vars: &Vars) -> bool {
    if w.loose_glob {
        return false;
    }
    let Some(first) = w.vars.first() else {
        return true;
    };
    let start = &w.text[..first.at];
    if start.starts_with('-') && !(start.starts_with("--") && start.contains('=')) {
        return false;
    }
    let quoted = w.vars.iter().all(|v| v.quoted);
    if quoted && !start.is_empty() {
        return true;
    }
    let need = if quoted { Holds::Operand } else { Holds::Word };
    w.vars
        .iter()
        .all(|v| v.name.as_deref().is_some_and(|n| vars.holds(n) >= need))
}

/// Are all the segments' commands read-only?
pub fn script_ok(script: &str) -> bool {
    let Some(segs) = parse(script) else {
        return false;
    };
    let vars = Vars::of(&segs);
    segs.iter().all(|s| match strip_keywords(&s.words) {
        Some([]) => true,
        Some(cmd) => command_ok(cmd, &vars),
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

/// `arg` is one of the `vetoed` long options or an abbreviation of one (git and GNU tools take
/// any unambiguous prefix: `--ext-d`), with or without `=value`.
pub(super) fn long_veto(arg: &str, vetoed: &[&str]) -> bool {
    if !arg.starts_with("--") || arg.len() <= 2 {
        return false;
    }
    let name = arg.split_once('=').map_or(arg, |(name, _)| name);
    vetoed
        .iter()
        .any(|v| v.starts_with(name) || name.starts_with(v))
}

/// Is one of `flags` a letter of the short-option cluster `arg` (`-o`, `-o/tmp/x`, `-aC`)? The
/// letters after one of `valued` are that option's attached value.
pub(super) fn short_veto(arg: &str, flags: &str, valued: &str) -> bool {
    let Some(cluster) = arg.strip_prefix('-').filter(|c| !c.starts_with('-')) else {
        return false;
    };
    cluster
        .chars()
        .take_while(|c| flags.contains(*c) || !valued.contains(*c))
        .any(|c| flags.contains(c))
}

fn awk_ok(words: &[Word]) -> bool {
    let args: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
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
            prog = words.get(i);
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            return false;
        }
        prog = Some(&words[i]);
        break;
    }
    // The program is code: nothing expanded into it.
    let Some(p) = prog.filter(|p| p.vars.is_empty()) else {
        return false;
    };
    !["system", ">", "|", "getline", "@"]
        .iter()
        .any(|bad| p.text.contains(bad))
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
    // Writes a file, or runs a program.
    const VETOED: [&str; 6] = [
        "--output",
        "--ext-diff",
        "--textconv",
        "--show-signature",
        "--open-files-in-pager",
        "--no-index",
    ];
    // `--text` is an option of its own, not short for `--textconv`.
    if rest
        .iter()
        .any(|a| *a == "-o" || (*a != "--text" && long_veto(a, &VETOED)))
    {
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

fn sed_ok(words: &[Word]) -> bool {
    let args: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
    // A script is code: nothing expanded into it.
    let script_ok = |i: usize| words[i].vars.is_empty() && sed_script_ok(args[i]);
    let (mut quiet, mut script, mut i) = (false, None, 0);
    while i < args.len() {
        match args[i] {
            "-n" | "--quiet" | "--silent" => quiet = true,
            "-E" | "-r" | "-s" | "--regexp-extended" => {}
            "-e" => {
                i += 1;
                if i >= args.len() || !script_ok(i) {
                    return false;
                }
                script = Some(());
            }
            a if a.starts_with('-') && a.len() > 1 => return false,
            _ => {
                if script.is_none() {
                    if !script_ok(i) {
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

/// May `test` / `[` run with these? `-v` evaluates its operand, running what is in a subscript.
fn test_ok(args: &[Word]) -> bool {
    !args.iter().any(|a| a.text == "-v" || holds_substitution(a))
}

/// Is this one command (words, quotes removed) of a script binding `vars` on the read-only
/// allowlist?
pub fn command_ok(words: &[Word], vars: &Vars) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    if first.text.contains(['$', '=', '/']) {
        return false;
    }
    let rest = &words[1..];
    let args: Vec<&str> = rest.iter().map(|w| w.text.as_str()).collect();
    if args.iter().any(|a| a.starts_with("--output")) {
        return false;
    }
    let all_fixed = || rest.iter().all(|w| fixed(w, vars));
    match first.text.as_str() {
        "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "echo" | "stat" | "which" | "grep" => true,
        // `-v name` assigns a variable, running what is in a subscript.
        "printf" => rest
            .first()
            .is_none_or(|w| fixed(w, vars) && !w.text.starts_with("-v")),
        "test" => test_ok(rest),
        "[" => args.last() == Some(&"]") && test_ok(rest),
        // `-o` writes a file, `-R` writes one into each directory.
        "tree" => all_fixed() && !args.iter().any(|a| short_veto(a, "oR", "")),
        "file" => {
            all_fixed()
                && !args
                    .iter()
                    .any(|a| short_veto(a, "C", "fmeFP") || long_veto(a, &["--compile"]))
        }
        "date" => {
            all_fixed()
                && !args
                    .iter()
                    .any(|a| short_veto(a, "s", "dfIrvz") || long_veto(a, &["--set"]))
        }
        "env" => args.is_empty(),
        "rg" => {
            all_fixed()
                && !args.iter().any(|a| {
                    short_veto(a, "z", "efgtTABCmMdjrE")
                        || long_veto(a, &["--pre", "--hostname-bin", "--search-zip"])
                })
        }
        "find" => all_fixed() && find_ok(&args),
        "sed" => all_fixed() && sed_ok(rest),
        "awk" => all_fixed() && awk_ok(rest),
        "git" => all_fixed() && git_ok(&args),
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

    fn assert_all(ok_: &[&str], not: &[&str]) {
        for s in ok_ {
            assert!(ok(s), "should pass: {s}");
        }
        for s in not {
            assert!(!ok(s), "should NOT pass: {s}");
        }
    }

    #[test]
    fn abbreviated_long_options_are_vetoed_too() {
        assert_all(
            &[
                "git diff --text",
                "git log --oneline --no-ext-diff --no-textconv",
                "git log --exit-code",
                "git rev-parse --show-superproject-working-tree",
                "date --iso-8601",
            ],
            &[
                "git diff --ext-d",
                "git diff --ext",
                "git log -p --textc",
                "git log --outp=x",
                "git diff --no-ind a b",
                "git log --show-sig",
                "file --comp",
                "date --se=2020-01-01",
                "rg --search-z foo",
            ],
        );
    }

    #[test]
    fn attached_and_clustered_short_options_are_vetoed() {
        assert_all(
            &[
                "tree -a -L 2 -I 'node_modules|target'",
                "date -Iseconds",
                "date -r 1700000000",
                "file -bi a",
                "rg -g'*.zig' foo src",
                "rg --glob=*.zig foo src",
                "rg -tzig foo",
            ],
            &[
                "tree -o/tmp/x",
                "tree -ao out",
                "tree -R -H .",
                "file -bC",
                "date -us 2020-01-01",
                "rg -nz foo",
            ],
        );
    }

    #[test]
    fn expansions_cannot_add_arguments_to_vetoed_commands() {
        assert_all(
            &[
                "for f in a.rs b.rs; do sed -n '1,5p' $f; done",
                "for f in src/*.rs; do sed -n 1p \"$f\"; done",
                "for d in a b; do find $d -name '*.rs'; done",
                "find . -newer \"$HOME/x\"",
                "find $HOME/x -name '*.rs'",
                "git show \"HEAD~$n\"",
                "git log --author=\"$who\"",
                "awk '{print $1}' \"$HOME/f\"",
                "rg 'foo$' src",
                "rg \"foo$|bar\" src",
                "[ -n \"$x\" ] && echo \"$x\"",
                "test -f \"$f\"",
                "printf '%s\\n' \"$x\"",
                "ls $dir | wc -l",
                "wc -l *.rs",
                "git diff -- 'src/*.rs'",
                "find . -name \\*.rs",
                "sed -n 1p src/*.rs",
            ],
            &[
                "find . $F",
                "find . \"$F\"",
                "git log $range",
                "tree $x",
                "find . -name x$y",
                "for F in '-exec touch marker ;'; do find . $F; done",
                "for f in -delete; do find . \"$f\"; done",
                "for f in 'a -delete'; do find . $f; done",
                "for f in *; do find . \"$f\"; done",
                "for f in a; do ls; done; for f in -delete; do ls; done; find . \"$f\"",
                "for f in a; do find . \"$f:s/a/-delete/\"; done",
                "for f in a; do find . -$f; done",
                "for f in 'q -delete'; do find . \"a$=f\"; done",
                "awk \"$A\" f",
                "for p in 'BEGIN{system(\"id\")}'; do awk \"$p\"; done",
                "sed -n \"$p\" f",
                "for p in w; do sed -n -e \"$p\" f; done",
                "find . $'-delete'",
                "find . $'\\x2ddelete'",
                "find . $\"-delete\"",
                "find . \"-dele\\\nte\"",
                "find *",
                "find . -name x -newer *.rs",
                "tree -*",
                "git diff ?x",
                "printf -v 'a[$(id)]' x",
                "printf \"$x\" y",
                "test -v 'a[$(id)]'",
                "[ -v x ]",
                "for a in 'x[$(id)]'; do echo hi; done",
                "for a in x; do echo $[a]; done",
                "for PATH in .; do ls; done",
                "for path in .; do ls; done",
                "for _ in a; do find . \"$_\"; done",
            ],
        );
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
