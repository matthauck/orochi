//! Keeping credentials out of remote URLs that are shown or recorded.

use serde::Serializer;

/// `text` with credentials removed from every `scheme://userinfo@host` URL in it. For `ssh` URLs
/// the user name stays (it picks the account and is no secret) and only a password goes; for any
/// other scheme the whole userinfo goes, since a token is often the user name. The
/// `user@host:path` form cannot carry a password and is left alone.
pub fn redact_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(tail.len());
        let (authority, after) = tail.split_at(end);
        match authority.rsplit_once('@') {
            Some((userinfo, host)) => {
                let scheme = head
                    .trim_end_matches("://")
                    .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
                    .next()
                    .unwrap_or("");
                if ["ssh", "git+ssh", "ssh+git"].contains(&scheme) {
                    out.push_str(userinfo.split(':').next().unwrap_or(""));
                    out.push('@');
                }
                out.push_str(host);
            }
            None => out.push_str(authority),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `serialize_with` for a URL field.
pub(crate) fn url<S: Serializer>(v: &str, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&redact_url_userinfo(v))
}

/// `serialize_with` for an optional text that may quote a URL.
pub(crate) fn text<S: Serializer>(v: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(v) => s.serialize_some(&redact_url_userinfo(v)),
        None => s.serialize_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn userinfo_is_removed() {
        for (from, to) in [
            (
                "https://user:s3cret@github.com/o/r.git",
                "https://github.com/o/r.git",
            ),
            ("https://s3cret@github.com/o/r", "https://github.com/o/r"),
            ("http://u:p@ss@host:8080/o/r", "http://host:8080/o/r"),
            (
                "ssh://git:s3cret@host:22/o/r",
                "ssh://git@host:22/o/r",
            ),
            ("ssh://git@host/o/r", "ssh://git@host/o/r"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            ("/tmp/a@b/c", "/tmp/a@b/c"),
            ("file:///tmp/a@b/c", "file:///tmp/a@b/c"),
            (
                "git clone -- https://x:s3cret@h/o/r .bare: unable to access 'https://s3cret@h/o/r/'",
                "git clone -- https://h/o/r .bare: unable to access 'https://h/o/r/'",
            ),
            ("héllo://s3cret@h", "héllo://h"),
        ] {
            assert_eq!(redact_url_userinfo(from), to, "{from}");
        }
    }
}
