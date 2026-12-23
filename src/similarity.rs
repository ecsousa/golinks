// SPDX-License-Identifier: AGPL-3.0-or-later

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;

const MIN_SIMILARITY_SCORE: f64 = 0.55;

/// A suggested similar link returned by `suggestLinks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestedLink {
    pub key: String,
    pub target: String,
}

/// Extracts sorted, deduplicated lowercase 2-character bigrams from `keyword`.
pub fn extract_bigrams(keyword: &str) -> Vec<String> {
    let chars: Vec<char> = keyword.to_lowercase().chars().collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    let mut grams = BTreeSet::new();
    for pair in chars.windows(2) {
        let mut s = String::with_capacity(pair[0].len_utf8() + pair[1].len_utf8());
        s.push(pair[0]);
        s.push(pair[1]);
        grams.insert(s);
    }
    grams.into_iter().collect()
}

/// Computes Optimal String Alignment (Damerau-Levenshtein) edit distance over Unicode scalars.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();

    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in dp.iter_mut().enumerate().take(m + 1) {
        row[0] = i;
    }
    for (j, cell) in dp[0].iter_mut().enumerate().take(n + 1) {
        *cell = j;
    }

    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut best = (dp[i - 1][j] + 1)
                .min(dp[i][j - 1] + 1)
                .min(dp[i - 1][j - 1] + cost);

            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                best = best.min(dp[i - 2][j - 2] + 1);
            }
            dp[i][j] = best;
        }
    }

    dp[m][n]
}

/// Scores and ranks candidate `(key, target)` pairs against `query`, returning at most `limit`
/// similar links above threshold (excluding exact case-sensitive matches).
pub fn rank_suggestions(
    query: &str,
    candidates: Vec<(String, String)>,
    limit: usize,
) -> Vec<SuggestedLink> {
    let trimmed = query.trim();
    let q = trimmed.to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let q_len = q.chars().count();

    let mut scored: Vec<(f64, usize, SuggestedLink)> = Vec::new();
    for (key, target) in candidates {
        if key == trimmed {
            continue;
        }
        let cand = key.to_lowercase();
        let cand_len = cand.chars().count();
        let max_len = q_len.max(cand_len);
        let min_len = q_len.min(cand_len);
        if max_len == 0 {
            continue;
        }

        let dist = damerau_levenshtein(&q, &cand);
        let edit_sim = 1.0 - (dist as f64 / max_len as f64);

        let is_prefix = cand.starts_with(&q) || q.starts_with(&cand);
        let is_substring = cand.contains(&q) || (cand_len >= 2 && q.contains(&cand));
        let ratio = min_len as f64 / max_len as f64;

        let partial_score = if is_prefix {
            0.85 + 0.14 * ratio
        } else if is_substring {
            0.72 + 0.12 * ratio
        } else {
            0.0
        };

        if q_len == 1 && !is_prefix && !is_substring {
            continue;
        }

        let score = partial_score.max(edit_sim);
        if score >= MIN_SIMILARITY_SCORE {
            scored.push((score, dist, SuggestedLink { key, target }));
        }
    }

    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.key.cmp(&b.2.key))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, _, item)| item).collect()
}

/// Ranks candidate `(key, target)` pairs for address-bar autocomplete, returning at most `limit`
/// keywords ordered by: exact match, prefix match, then substring/fuzzy similarity.
pub fn rank_autocomplete_keywords(
    query: &str,
    candidates: Vec<(String, String)>,
    limit: usize,
) -> Vec<String> {
    let trimmed = query.trim();
    let q = trimmed.to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let q_len = q.chars().count();

    let mut seen_keywords: HashSet<String> = HashSet::new();
    let mut scored: Vec<(f64, usize, String)> = Vec::new();
    for (key, _target) in candidates {
        let cand = key.to_lowercase();
        if !seen_keywords.insert(cand.clone()) {
            continue;
        }
        let cand_len = cand.chars().count();
        let max_len = q_len.max(cand_len);
        let min_len = q_len.min(cand_len);
        if max_len == 0 {
            continue;
        }

        let dist = damerau_levenshtein(&q, &cand);
        let score = if cand == q {
            2.0
        } else if cand.starts_with(&q) {
            1.0 + (min_len as f64 / max_len as f64)
        } else {
            let edit_sim = 1.0 - (dist as f64 / max_len as f64);
            let is_prefix = q.starts_with(&cand);
            let is_substring = cand.contains(&q) || (cand_len >= 2 && q.contains(&cand));
            let ratio = min_len as f64 / max_len as f64;
            let partial_score = if is_prefix {
                0.85 + 0.14 * ratio
            } else if is_substring {
                0.72 + 0.12 * ratio
            } else {
                0.0
            };

            if q_len == 1 && !is_prefix && !is_substring {
                continue;
            }
            partial_score.max(edit_sim)
        };

        if score >= MIN_SIMILARITY_SCORE {
            scored.push((score, dist, key));
        }
    }

    scored.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, _, key)| key).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_bigrams_lowercases_deduplicates_and_handles_short_strings() {
        assert_eq!(extract_bigrams(""), Vec::<String>::new());
        assert_eq!(extract_bigrams("a"), Vec::<String>::new());
        assert_eq!(extract_bigrams("Go"), vec!["go"]);
        assert_eq!(extract_bigrams("banana"), vec!["an", "ba", "na"]);
        assert_eq!(extract_bigrams("Google"), vec!["gl", "go", "le", "og", "oo"]);
    }

    #[test]
    fn damerau_levenshtein_counts_transpositions_as_one_edit() {
        assert_eq!(damerau_levenshtein("google", "google"), 0);
        assert_eq!(damerau_levenshtein("gogle", "google"), 1);
        assert_eq!(damerau_levenshtein("googel", "google"), 1);
        assert_eq!(damerau_levenshtein("gthub", "github"), 1);
        assert_eq!(damerau_levenshtein("abc", "xyz"), 3);
    }

    #[test]
    fn rank_suggestions_matches_typos_and_partials_caps_at_three_and_filters_unrelated() {
        let candidates = vec![
            ("google".into(), "https://example.com/google".into()),
            ("gdocs".into(), "https://example.com/gdocs".into()),
            ("gmail".into(), "https://example.com/gmail".into()),
            ("docs".into(), "https://example.com/docs".into()),
            ("api-docs".into(), "https://example.com/api-docs".into()),
            ("work-docs".into(), "https://example.com/work-docs".into()),
            ("notes".into(), "https://example.com/notes".into()),
            ("calendar".into(), "https://example.com/calendar".into()),
        ];

        // Typo match
        let typo = rank_suggestions("gogle", candidates.clone(), 3);
        assert_eq!(typo.first().map(|s| s.key.as_str()), Some("google"));
        assert!(!typo.iter().any(|s| s.key == "calendar"));
        assert!(!typo.iter().any(|s| s.key == "notes"));

        // Partial prefix/substring match, capped at 3
        let partial = rank_suggestions("doc", candidates.clone(), 3);
        assert_eq!(partial.len(), 3);
        assert_eq!(partial[0].key, "docs");
        assert!(partial.iter().all(|s| s.key.contains("doc")));

        // Case-variant miss suggests the existing link, while exact match is excluded
        let wrong_case = rank_suggestions("GOOGLE", candidates.clone(), 3);
        assert_eq!(wrong_case.first().map(|s| s.key.as_str()), Some("google"));
        let exact = rank_suggestions("google", candidates.clone(), 3);
        assert!(!exact.iter().any(|s| s.key == "google"));

        // Completely unrelated query returns empty
        let none = rank_suggestions("zzzzqqq", candidates, 3);
        assert!(none.is_empty());
    }

    #[test]
    fn rank_autocomplete_keywords_prioritizes_exact_then_prefix_then_fuzzy() {
        let candidates = vec![
            ("dcos".into(), "https://example.com/dcos".into()),
            ("docs/api".into(), "https://example.com/docs-api".into()),
            ("docs".into(), "https://example.com/docs".into()),
            ("docs".into(), "https://example.com/docs?q=%s".into()),
            ("api-docs".into(), "https://example.com/api-docs".into()),
            ("notes".into(), "https://example.com/notes".into()),
        ];

        let ranked = rank_autocomplete_keywords("docs", candidates.clone(), 3);
        assert_eq!(ranked, vec!["docs", "docs/api", "api-docs"]);

        let prefix = rank_autocomplete_keywords("doc", candidates.clone(), 5);
        assert_eq!(prefix[0], "docs");
        assert_eq!(prefix[1], "docs/api");
        assert!(!prefix.iter().any(|k| k == "notes"));

        assert!(rank_autocomplete_keywords("zzzzqqq", candidates, 5).is_empty());
    }
}
