//! Branch naming helpers.

/// Lowercase, ascii-alphanumeric slug with single dashes, max 48 chars. Never empty.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out = out.trim_matches('-').to_string();
    if out.len() > 48 {
        out.truncate(48);
        out = out.trim_end_matches('-').to_string();
    }
    if out.is_empty() {
        "task".to_string()
    } else {
        out
    }
}

/// `<prefix>/<task-slug>`; no prefix (empty after slugifying) gives just the slug.
pub fn branch_name(prefix: &str, title: &str) -> String {
    let slug = slugify(title);
    let p = prefix.trim().trim_matches('/');
    if p.is_empty() {
        slug
    } else {
        // Prefix may itself contain '/', slugify each segment.
        let p: Vec<String> = p
            .split('/')
            .filter(|s| !s.is_empty())
            .map(slugify)
            .collect();
        format!("{}/{}", p.join("/"), slug)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Fix the flaky test!!"), "fix-the-flaky-test");
        assert_eq!(slugify("  ---  "), "task");
        assert_eq!(slugify("Ünï cödé"), "n-c-d");
        assert!(slugify(&"a".repeat(100)).len() <= 48);
    }

    #[test]
    fn names() {
        assert_eq!(branch_name("mhauck", "Fix Thing"), "mhauck/fix-thing");
        assert_eq!(branch_name("", "Fix Thing"), "fix-thing");
    }
}
