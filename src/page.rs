//! Makes the page out of the last answer's text and the sources it cites.

use std::net::Ipv6Addr;

use serde_json::Value;

/// Characters (Unicode scalar values) of a page, its sources and notes included.
const MOST: usize = 3000;
const MOST_FOR_SOURCES: usize = 1500;
const MOST_FOR_TITLE: usize = 100;
const MOST_FOR_ADDRESS: usize = 500;
/// Of the host, and its port, that is left of an address that was cut.
pub const MOST_FOR_SITE: usize = MOST_FOR_ADDRESS / 2;

const HEADING: &str = "Sources:";
const NO_SOURCE: &str = "No source is cited here.";
const SOURCES_LEFT_OUT: &str = "[Some sources are left out: they were too long for the page.]";
const CUT: &str = "[Cut: the page was longer than 3000 characters.]";
const CUT_ANSWER: &str = "[Cut: the answer reached the most tokens one request may write.]";
const EARLY: &str = "[Written early: the search was stopped at the limit for winding down.]";

/// The text of an answer, with what its citations refer to.
#[derive(Clone)]
pub struct Draft {
    /// Blocks of text as the provider sent them.
    pub texts: Vec<Value>,
    /// The addresses of all pages fetched so far, in order.
    pub fetched: Vec<String>,
    /// Whether the answer was cut at the most tokens it may have.
    pub is_cut: bool,
}

/// A piece of text with the numbers of its sources, which count from 0.
struct Piece<'a> {
    text: &'a str,
    sources: Vec<usize>,
}

pub fn page(draft: &Draft, is_early: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = length(HEADING);
    let mut pieces: Vec<Piece> = Vec::new();
    let mut has_left_out = false;
    let mut is_cut = false;
    // Which sources there are: as many as fit, and no text behind the first
    // that has one which does not.
    for block in &draft.texts {
        let mut sources = Vec::new();
        let mut misses = false;
        for citation in block["citations"].as_array().into_iter().flatten() {
            let line = source(citation, &draft.fetched);
            let number = match lines.iter().position(|known| *known == line) {
                Some(number) => number,
                None => {
                    let number = lines.len();
                    let more = length(&numbered(number, &line)) + 1;
                    if used + more > MOST_FOR_SOURCES {
                        misses = true;
                        continue;
                    }
                    used += more;
                    lines.push(line);
                    number
                }
            };
            if !sources.contains(&number) {
                sources.push(number);
            }
        }
        if misses {
            if pieces.iter().any(|piece| !piece.sources.is_empty()) {
                is_cut = true;
                break;
            }
            has_left_out = true;
        }
        pieces.push(Piece {
            text: block["text"].as_str().unwrap_or_default(),
            sources,
        });
    }

    let mut notes = Vec::new();
    if draft.is_cut {
        notes.push(CUT_ANSWER);
    }
    if is_early {
        notes.push(EARLY);
    }
    if has_left_out {
        notes.push(SOURCES_LEFT_OUT);
    }
    if !is_cut {
        let whole = lay_out(&pieces, &lines, &notes);
        if length(&whole) <= MOST {
            return whole;
        }
    }
    notes.insert(0, CUT);
    cut(pieces, &lines, &notes)
}

/// The longest beginning of the text that fits with its own sources.
fn cut(mut pieces: Vec<Piece>, lines: &[String], notes: &[&str]) -> String {
    loop {
        let whole = lay_out(&pieces, lines, notes);
        let over = length(&whole).saturating_sub(MOST);
        if over == 0 {
            return whole;
        }
        let Some(last) = pieces.last_mut() else {
            return whole;
        };
        let has = length(last.text);
        // What is left of a piece still has all its sources.
        let kept = beginning(last.text, has.saturating_sub(over)).trim_end();
        if kept.is_empty() {
            pieces.pop();
        } else {
            last.text = kept;
        }
    }
}

fn lay_out(pieces: &[Piece], lines: &[String], notes: &[&str]) -> String {
    // Numbered anew, since those of a text that was cut away are gone.
    let mut kept: Vec<usize> = Vec::new();
    let mut text = String::new();
    for piece in pieces {
        let body = piece.text.trim_end();
        text.push_str(body);
        for source in &piece.sources {
            let number = kept
                .iter()
                .position(|known| known == source)
                .unwrap_or_else(|| {
                    kept.push(*source);
                    kept.len() - 1
                });
            text.push_str(&format!("[{}]", number + 1));
        }
        text.push_str(&piece.text[body.len()..]);
    }
    let mut parts = vec![text.trim().to_owned()];
    if !notes.is_empty() {
        parts.push(notes.join("\n"));
    }
    if kept.is_empty() {
        parts.push(NO_SOURCE.into());
    } else {
        let mut list = HEADING.to_owned();
        for (number, source) in kept.iter().enumerate() {
            list.push('\n');
            list.push_str(&numbered(number, &lines[*source]));
        }
        parts.push(list);
    }
    parts.join("\n\n")
}

fn numbered(number: usize, line: &str) -> String {
    format!("[{}] {line}", number + 1)
}

/// The line for one source, without its number.
fn source(citation: &Value, fetched: &[String]) -> String {
    let title = citation["title"]
        .as_str()
        .or_else(|| citation["document_title"].as_str())
        .unwrap_or_default();
    let title = shown_title(title);
    let address = citation["url"].as_str().or_else(|| {
        let at = usize::try_from(citation["document_index"].as_u64()?).ok()?;
        fetched.get(at).map(String::as_str)
    });
    let address = address
        .and_then(shown)
        .unwrap_or_else(|| "(address not known)".into());
    if title.is_empty() {
        address
    } else {
        format!("{title} {address}")
    }
}

pub fn shown_title(title: &str) -> String {
    let title: String = title
        .chars()
        .map(|it| if is_unprintable(it) { ' ' } else { it })
        .collect();
    beginning(title.trim(), MOST_FOR_TITLE).trim_end().into()
}

/// The address for a field of its own, and whether it was cut to its scheme and
/// host for its length. `None` when it cannot lead to a web page.
pub fn web_address(address: &str) -> Option<(String, bool)> {
    let (scheme, rest) = address.split_once("://")?;
    shown(address)?;
    let site = rest.split(['/', '?', '#', '\\']).next()?;
    let site = site.rsplit('@').next()?;
    if !is_host_with_port(site) {
        return None;
    }
    if length(address) <= MOST_FOR_ADDRESS {
        Some((address.into(), false))
    } else {
        Some((format!("{scheme}://{site}"), true))
    }
}

/// A name or an address of the internet, and a port if there is a colon.
fn is_host_with_port(site: &str) -> bool {
    let (is_host, port) = if let Some(rest) = site.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return false;
        };
        let port = match after.strip_prefix(':') {
            None if !after.is_empty() => return false,
            port => port,
        };
        (host.parse::<Ipv6Addr>().is_ok(), port)
    } else {
        let (host, port) = match site.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (site, None),
        };
        // Not only ASCII: a name may stand there in its own script.
        let is_forbidden = |it: char| it.is_ascii() && !it.is_ascii_alphanumeric();
        let is_label = |label: &str| {
            !label.is_empty() && !label.replace(['-', '_'], "").contains(is_forbidden)
        };
        // One dot may stand at the end, for the root of all names.
        let name = host.strip_suffix('.').unwrap_or(host);
        (name.split('.').all(is_label), port)
    };
    // A colon with nothing after it stands for the usual port.
    let is_port = |port: &str| {
        port.is_empty() || port.bytes().all(|it| it.is_ascii_digit()) && port.parse::<u16>().is_ok()
    };
    is_host && port.is_none_or(is_port)
}

/// The address as it is, or the site alone when it is too long. `None` when it
/// is no address of a web page.
fn shown(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let is_web = ["http", "https"]
        .iter()
        .any(|web| scheme.eq_ignore_ascii_case(web));
    if !is_web
        || address
            .chars()
            .any(|it| it.is_whitespace() || is_unprintable(it))
    {
        return None;
    }
    if length(address) <= MOST_FOR_ADDRESS {
        return Some(address.into());
    }
    let site = rest.split(['/', '?', '#', '\\']).next()?;
    let site = site.rsplit('@').next()?;
    if site.is_empty() || length(site) > MOST_FOR_SITE {
        return None;
    }
    Some(format!("{scheme}://{site} (full address too long)"))
}

/// Control characters, line breaks, and marks that turn the direction of text.
fn is_unprintable(it: char) -> bool {
    it.is_control()
        || matches!(it, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub fn length(text: &str) -> usize {
    text.chars().count()
}

pub fn beginning(text: &str, most: usize) -> &str {
    match text.char_indices().nth(most) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}
