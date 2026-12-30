//! Typed search: free text plus `type:pdf`, `>10mb`, `added:today` and `*.pdf`.

use crate::recent::Item;
use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

const DAY: i64 = 86_400;
const FILTERS: [&str; 2] = ["type:", "added:"];
const DATES: [&str; 4] = ["today", "yesterday", "week", "month"];
const KINDS: [(&str, &[&str]); 7] = [
    ("archive", &["zip", "gz", "tgz", "bz2", "xz", "7z", "rar", "tar", "dmg", "pkg"]),
    ("audio", &["mp3", "m4a", "wav", "aiff", "flac", "ogg"]),
    ("code", &["rs", "py", "js", "ts", "tsx", "jsx", "go", "c", "h", "cpp", "swift", "sh", "json", "toml", "yaml", "yml", "html", "css", "sql"]),
    ("document", &["pdf", "doc", "docx", "pages", "txt", "md", "rtf", "odt", "xls", "xlsx", "numbers", "csv", "ppt", "pptx", "key"]),
    ("folder", &[]),
    ("image", &["png", "jpg", "jpeg", "gif", "heic", "webp", "svg", "tiff", "bmp", "psd"]),
    ("video", &["mp4", "mov", "mkv", "avi", "webm", "m4v"]),
];

/// The present moment and the start of the local day, in Unix seconds.
#[derive(Clone, Copy)]
pub struct Clock {
    pub now: i64,
    pub midnight: i64,
}

impl Clock {
    pub fn read() -> Self {
        // SAFETY: `localtime_r` and `mktime` only touch the values passed to them.
        unsafe {
            let now = libc::time(std::ptr::null_mut());
            let mut local: libc::tm = std::mem::zeroed();
            libc::localtime_r(&now, &mut local);
            (local.tm_hour, local.tm_min, local.tm_sec) = (0, 0, 0);
            Self { now, midnight: libc::mktime(&mut local) }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Filter {
    Type(String),
    Larger(u64),
    Smaller(u64),
    Added { from: i64, until: i64 },
    Glob(String),
}

impl Filter {
    fn parse(token: &str, clock: Clock) -> Option<Self> {
        let token = token.to_lowercase();
        if let Some(kind) = token.strip_prefix("type:") {
            return (!kind.is_empty()).then(|| Self::Type(kind.trim_start_matches('.').into()));
        }
        if let Some(date) = token.strip_prefix("added:") {
            let (from, until) = match date {
                "today" => (clock.midnight, i64::MAX),
                "yesterday" => (clock.midnight - DAY, clock.midnight),
                "week" => (clock.now - 7 * DAY, i64::MAX),
                "month" => (clock.now - 30 * DAY, i64::MAX),
                _ => (clock.now - date.strip_suffix('d')?.parse::<i64>().ok()?.checked_mul(DAY)?, i64::MAX),
            };
            return Some(Self::Added { from, until });
        }
        if let Some(size) = token.strip_prefix('>') {
            return parse_size(size).map(Self::Larger);
        }
        if let Some(size) = token.strip_prefix('<') {
            return parse_size(size).map(Self::Smaller);
        }
        token.contains('*').then_some(Self::Glob(token))
    }

    fn accepts(&self, item: &Item) -> bool {
        match self {
            Self::Type(kind) if kind == "folder" => item.is_dir && !item.is_bundle(),
            Self::Type(kind) => {
                let name = item.name.to_lowercase();
                let Some((_, extension)) = name.rsplit_once('.') else { return false };
                extension == kind
                    || KINDS.iter().any(|(name, extensions)| name == kind && extensions.contains(&extension))
            }
            Self::Larger(size) => !item.is_dir && item.size > *size,
            Self::Smaller(size) => !item.is_dir && item.size < *size,
            Self::Added { from, until } => (*from..*until).contains(&item.added),
            Self::Glob(pattern) => glob(pattern.as_bytes(), item.name.to_lowercase().as_bytes()),
        }
    }
}

fn parse_size(text: &str) -> Option<u64> {
    let digits = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(digits);
    let unit = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        _ => return None,
    };
    Some((number.parse::<f64>().ok()? * unit) as u64)
}

/// Only the last `*` ever needs another try, so many of them cost no more than a few.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // After the last `*`, and where the text that follows it was last tried.
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if pattern.get(p) == Some(&b'*') {
            p += 1;
            star = Some((p, t));
        } else if pattern.get(p) == Some(&text[t]) {
            (p, t) = (p + 1, t + 1);
        } else if let Some((after, tried)) = star {
            (p, t) = (after, tried + 1);
            star = Some((after, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

/// Splits a query into its filter tokens and its free text.
fn split(query: &str, clock: Clock) -> (Vec<&str>, String) {
    let (filters, words): (Vec<_>, Vec<_>) = query
        .split_whitespace()
        // An unfinished `type:` or `>` is still a filter, not a word to look for.
        .partition(|token| {
            Filter::parse(token, clock).is_some()
                || token.starts_with(['>', '<'])
                || FILTERS.iter().any(|name| token.to_lowercase().starts_with(name))
        });
    (filters, words.join(" "))
}

/// Indices of the matching items: best match first, or most recent first without text.
pub fn search(items: &[Item], query: &str, clock: Clock) -> Vec<usize> {
    let (tokens, text) = split(query, clock);
    let filters: Vec<_> = tokens.iter().filter_map(|token| Filter::parse(token, clock)).collect();
    let kept = (0..items.len()).filter(|ix| filters.iter().all(|filter| filter.accepts(&items[*ix])));
    if text.is_empty() {
        return kept.collect();
    }
    let pattern = Pattern::new(&text, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy);
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buffer = Vec::new();
    let mut scored: Vec<_> = kept
        .filter_map(|ix| {
            let score = pattern.score(Utf32Str::new(&items[ix].name, &mut buffer), &mut matcher)?;
            Some((score, ix))
        })
        .collect();
    // The sort is stable and `items` is already ordered by recency.
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, ix)| ix).collect()
}

/// The query after `Tab`. `names` are the matching names in display order.
pub fn complete(query: &str, names: &[&str], highlighted: Option<&str>, clock: Clock) -> Option<String> {
    let last = query.split_whitespace().next_back().filter(|_| !query.ends_with(' ')).unwrap_or("");
    let head = &query[..query.len() - last.len()];
    let typed = last.to_lowercase();
    if let Some(value) = typed.strip_prefix("type:") {
        let kind = KINDS.iter().map(|(name, _)| *name).find(|name| name.starts_with(value))?;
        return Some(format!("{head}type:{kind} "));
    }
    if let Some(value) = typed.strip_prefix("added:") {
        let date = DATES.iter().find(|name| name.starts_with(value))?;
        return Some(format!("{head}added:{date} "));
    }

    let (filters, text) = split(query, clock);
    let with_filters = |text: &str| {
        let mut parts = filters.clone();
        parts.push(text);
        parts.join(" ")
    };
    if !text.is_empty() {
        let starts: Vec<_> = names.iter().filter(|name| shared(name, &text) == text.chars().count()).collect();
        if let Some(first) = starts.first() {
            let length = starts.iter().map(|name| shared(first, name)).min().unwrap_or(0);
            if length > text.chars().count() {
                return Some(with_filters(&first.chars().take(length).collect::<String>()));
            }
        } else if typed.len() >= 2 && let Some(name) = FILTERS.iter().find(|name| name.starts_with(&typed)) {
            return Some(format!("{head}{name}"));
        }
    }
    highlighted.map(with_filters)
}

/// How many leading characters two names share, ignoring case.
fn shared(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOCK: Clock = Clock { now: 100 * DAY + 3600, midnight: 100 * DAY };

    fn item(name: &str, size: u64, added: i64) -> Item {
        Item { path: format!("/x/{name}").into(), name: name.into(), is_dir: size == 0, size, added, date: added }
    }

    fn found<'a>(items: &'a [Item], query: &str) -> Vec<&'a str> {
        search(items, query, CLOCK).into_iter().map(|ix| items[ix].name.as_str()).collect()
    }

    #[test]
    fn filters_and_text_combine() {
        let items = [
            item("Invoice March.pdf", 20_000_000, CLOCK.now),
            item("invoice-old.pdf", 5_000, CLOCK.midnight - 10),
            item("invoices", 0, CLOCK.midnight - 3 * DAY),
            item("photo.HEIC", 3_000_000, CLOCK.midnight - 4 * DAY),
        ];
        assert_eq!(found(&items, "").len(), 4);
        assert_eq!(found(&items, "invoice type:pdf >10mb added:today"), ["Invoice March.pdf"]);
        assert_eq!(found(&items, "added:yesterday"), ["invoice-old.pdf"]);
        assert_eq!(found(&items, "type:folder"), ["invoices"]);
        assert_eq!(found(&items, "type:image"), ["photo.HEIC"]);
        assert_eq!(found(&items, "*.pdf <1mb"), ["invoice-old.pdf"]);
        assert_eq!(found(&items, "added:2d").len(), 2);
        // Unfinished filters do not empty the list while they are being typed.
        assert_eq!(found(&items, "type:").len(), 4);
        assert_eq!(found(&items, ">").len(), 4);
        assert_eq!(found(&items, "nothing-like-this"), Vec::<&str>::new());
    }

    #[test]
    fn patterns_match_and_never_take_long() {
        for (pattern, text, matches) in [
            ("*", "", true), ("a*", "a", true), ("*a*b", "xaxbxb", true), ("*ab", "aab", true),
            ("a*c", "abd", false), ("*.pdf", "a.pdf.txt", false), ("a*b*c", "a-b-b-c", true), ("**x**", "axa", true),
        ] {
            assert_eq!(glob(pattern.as_bytes(), text.as_bytes()), matches, "{pattern} {text}");
        }
        let start = std::time::Instant::now();
        assert!(!glob("*a".repeat(40).as_bytes(), "a".repeat(39).as_bytes()));
        assert!(!glob(format!("{}x", "*a".repeat(100)).as_bytes(), "a".repeat(255).as_bytes()));
        assert!(start.elapsed().as_secs() < 1);
    }

    #[test]
    fn hyphens_and_spaces_are_ordinary_text() {
        let items = [item("a-b.txt", 1, 2), item("my notes.txt", 1, 1)];
        assert_eq!(found(&items, "a-b"), ["a-b.txt"]);
        assert_eq!(found(&items, "my notes"), ["my notes.txt"]);
    }

    #[test]
    fn tab_completes_like_a_shell_then_takes_the_highlight() {
        let names = ["Invoice-1.pdf", "invoice-2.pdf"];
        let tab = |query: &str| complete(query, &names, Some(names[0]), CLOCK);
        assert_eq!(tab("inv").as_deref(), Some("Invoice-"));
        assert_eq!(tab("Invoice-").as_deref(), Some("Invoice-1.pdf"));
        assert_eq!(tab("type:pdf inv").as_deref(), Some("type:pdf Invoice-"));
        assert_eq!(tab("type:im").as_deref(), Some("type:image "));
        assert_eq!(tab("added:y").as_deref(), Some("added:yesterday "));
        assert_eq!(tab("ad").as_deref(), Some("added:"));
        assert_eq!(complete("zzz", &[], None, CLOCK), None);
    }
}
