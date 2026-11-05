//! Subsequence fuzzy matcher for the command palette. Pure.

/// Score `query` against `text` (case-insensitive subsequence). `None` = no match.
/// Returns `(score, matched char indices)`; higher is better.
pub fn fuzzy(query: &str, text: &str) -> Option<(i32, Vec<usize>)> {
    let q: Vec<char> = query
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let t: Vec<char> = text.chars().collect();
    let tl: Vec<char> = t
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    // Greedy forward scan, then pick the best of the greedy starts at each occurrence of q[0].
    let mut best: Option<(i32, Vec<usize>)> = None;
    for start in 0..tl.len() {
        if tl[start] != q[0] {
            continue;
        }
        let mut idx = vec![start];
        let mut pos = start + 1;
        let mut ok = true;
        for qc in &q[1..] {
            match tl[pos.min(tl.len())..].iter().position(|c| c == qc) {
                Some(off) => {
                    idx.push(pos + off);
                    pos += off + 1;
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            break; // later starts can only be worse (fewer chars remain)
        }
        let s = score(&idx, &t);
        if best.as_ref().map_or(true, |(b, _)| s > *b) {
            best = Some((s, idx));
        }
    }
    best
}

fn score(idx: &[usize], t: &[char]) -> i32 {
    let mut s = 0;
    for (n, &i) in idx.iter().enumerate() {
        s += 10;
        let word_start = i == 0 || !t[i - 1].is_alphanumeric();
        if word_start {
            s += 8;
        }
        if t[i].is_uppercase() && i > 0 && t[i - 1].is_lowercase() {
            s += 4;
        }
        if n > 0 && idx[n - 1] + 1 == i {
            s += 12; // consecutive run
        } else if n > 0 {
            s -= ((i - idx[n - 1] - 1) as i32).min(8);
        }
    }
    if idx[0] == 0 {
        s += 10;
    }
    s - (t.len() as i32) / 8
}

/// Rank items by fuzzy score on a text key. Stable for ties; empty query keeps input order.
pub fn rank<T, F: Fn(&T) -> String>(items: Vec<T>, query: &str, key: F) -> Vec<(T, Vec<usize>)> {
    let mut scored: Vec<(i32, usize, T, Vec<usize>)> = items
        .into_iter()
        .enumerate()
        .filter_map(|(n, it)| fuzzy(query, &key(&it)).map(|(s, hl)| (s, n, it, hl)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, it, hl)| (it, hl)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy("", "anything"), Some((0, vec![])));
    }

    #[test]
    fn subsequence_only() {
        assert!(fuzzy("vib", "View: Inbox").is_some());
        assert!(fuzzy("xyz", "View: Inbox").is_none());
        assert!(fuzzy("ibv", "View: Inbox").is_none()); // order matters
    }

    #[test]
    fn case_insensitive_and_returns_indices() {
        let (_, idx) = fuzzy("INB", "View: Inbox").unwrap();
        assert_eq!(idx, vec![6, 7, 8]);
    }

    #[test]
    fn prefers_word_starts_and_runs() {
        let a = fuzzy("fix", "Fix flaky test").unwrap().0;
        let b = fuzzy("fix", "prefix of a thing").unwrap().0;
        assert!(a > b, "{a} vs {b}");
        let a = fuzzy("tr", "Tree (by repo)").unwrap().0;
        let b = fuzzy("tr", "Interrupt the agent").unwrap().0;
        assert!(a > b);
    }

    #[test]
    fn rank_orders_and_filters() {
        let items = vec!["Board", "Inbox", "Find task", "Tree"];
        let r: Vec<_> = rank(items, "in", |s| s.to_string())
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        assert_eq!(r[0], "Inbox");
        assert!(!r.contains(&"Tree"));
    }
}
