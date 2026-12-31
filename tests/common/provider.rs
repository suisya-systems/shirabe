//! A stand-in of the provider: its answers in the form that its documents give,
//! and what they cost. Nothing here was seen in a real answer.

use std::fs::{self, File};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Desk, Home, SETTINGS, WATCHDOG, replace};

/// What a look-up that asks no provider returns: each test then fails at once.
pub const WRONG_PAGE: &str = "a page of a look-up that asked no provider";

pub const EARLY: &str = "[Written early: the search was stopped at the limit for winding down.]";
pub const CUT: &str = "[Cut: the page was longer than 3000 characters.]";
pub const CUT_ANSWER: &str = "[Cut: the answer reached the most tokens one request may write.]";
pub const SOURCES_LEFT_OUT: &str = "[Some sources are left out: they were too long for the page.]";

/// The settings of the tests with some values changed.
pub fn settings(changes: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = SETTINGS.lines().map(str::to_owned).collect();
    for (name, value) in changes {
        let line = lines
            .iter_mut()
            .find(|line| line.starts_with(&format!("{name} = ")))
            .unwrap_or_else(|| panic!("no setting {name}"));
        *line = format!("{name} = {value}");
    }
    lines.join("\n") + "\n"
}

/// Tokens read, written to the cache, read from it, written; then searches.
#[derive(Clone, Copy)]
pub struct Used(pub u128, pub u128, pub u128, pub u128, pub u128);

impl Used {
    pub fn json(self) -> Value {
        json!({
            "input_tokens": self.0,
            "cache_creation_input_tokens": self.1,
            "cache_read_input_tokens": self.2,
            "output_tokens": self.3,
            "server_tool_use": {"web_search_requests": self.4},
        })
    }

    pub fn tokens(self) -> u128 {
        self.0 + self.1 + self.2 + self.3
    }
}

/// The settings that say what a request may cost. Prices in millionths.
#[derive(Clone, Copy)]
pub struct Rates {
    pub input: u128,
    pub cache_write: u128,
    pub cache_read: u128,
    pub output: u128,
    pub search: u128,
    pub searches: u128,
    pub fetches: u128,
    pub page: u128,
    pub answer: u128,
}

/// Those of `SETTINGS`.
pub const RATES: Rates = Rates {
    input: 4_000_000,
    cache_write: 5_000_000,
    cache_read: 200_000,
    output: 20_000_000,
    search: 10_000_000,
    searches: 2,
    fetches: 1,
    page: 100,
    answer: 200,
};

impl Rates {
    /// In millionths, like the two below.
    pub fn cost(&self, used: Used) -> u128 {
        let sum = used.0 * self.input
            + used.1 * self.cache_write
            + used.2 * self.cache_read
            + used.3 * self.output
            + used.4 * 1000 * self.search;
        sum.div_ceil(1_000_000)
    }

    /// The most a request that searches may cost, one sampling after another.
    pub fn for_search(&self, conversation: u128) -> u128 {
        let results = self.searches + self.fetches;
        let (mut read, mut written) = (0, 0);
        for sampling in 0..results + 2 {
            read += conversation + written + sampling.min(results) * self.page;
            written += self.answer;
        }
        let dearest = self.input.max(self.cache_write).max(self.cache_read);
        let sum = read * dearest + written * self.output + self.searches * 1000 * self.search;
        sum.div_ceil(1_000_000)
    }

    pub fn for_write_up(&self, conversation: u128) -> u128 {
        let dearest = self.input.max(self.cache_write).max(self.cache_read);
        (conversation * dearest + self.answer * self.output).div_ceil(1_000_000)
    }
}

/// An amount as it is printed: 2 to 6 decimals.
pub fn money(millionths: u128) -> String {
    let decimals = format!("{:06}", millionths % 1_000_000);
    let kept = decimals.trim_end_matches('0').len().max(2);
    format!("{}.{}", millionths / 1_000_000, &decimals[..kept])
}

pub fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

pub fn cited(text: &str, citations: &[Value]) -> Value {
    json!({"type": "text", "text": text, "citations": citations})
}

/// Of a search result.
pub fn found(address: &str, title: &str) -> Value {
    json!({
        "type": "web_search_result_location",
        "url": address,
        "title": title,
        "encrypted_index": "aW5kZXg=",
        "cited_text": "a part of it",
    })
}

/// Of a fetched page: the document's index alone.
pub fn read(document: u64, title: &str) -> Value {
    json!({
        "type": "char_location",
        "document_index": document,
        "document_title": title,
        "start_char_index": 0,
        "end_char_index": 9,
        "cited_text": "a part of it",
    })
}

pub fn thinking(text: &str) -> Value {
    json!({"type": "thinking", "thinking": text, "signature": "c2lnbmVk"})
}

pub fn search(id: &str) -> Value {
    json!({
        "type": "server_tool_use",
        "id": id,
        "name": "web_search",
        "input": {"query": "lighthouse"},
    })
}

pub fn fetch(id: &str, address: &str) -> Value {
    json!({
        "type": "server_tool_use",
        "id": id,
        "name": "web_fetch",
        "input": {"url": address},
    })
}

pub fn results(id: &str) -> Value {
    json!({
        "type": "web_search_tool_result",
        "tool_use_id": id,
        "content": [{
            "type": "web_search_result",
            "url": "https://example.com/found",
            "title": "Found",
            "encrypted_content": "Y29udGVudA==",
            "page_age": null,
        }],
    })
}

pub fn fetched(id: &str, address: &str, body: &str) -> Value {
    json!({
        "type": "web_fetch_tool_result",
        "tool_use_id": id,
        "content": {
            "type": "web_fetch_result",
            "url": address,
            "retrieved_at": "2026-12-31T00:00:00Z",
            "content": {
                "type": "document",
                "source": {"type": "text", "media_type": "text/plain", "data": body},
                "title": "A page",
                "citations": {"enabled": true},
            },
        },
    })
}

/// The search was refused, since the turn had used up its searches.
pub fn refused(id: &str) -> Value {
    json!({
        "type": "web_search_tool_result",
        "tool_use_id": id,
        "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"},
    })
}

fn event(data: &Value) -> String {
    format!(
        "event: {}\ndata: {data}\n\n",
        data["type"].as_str().unwrap()
    )
}

/// The events of one block. Text, thinking and the input of a call come in two
/// pieces.
fn block_events(index: usize, block: &Value) -> String {
    let halves = |text: &str| {
        let middle = text.char_indices().nth(text.chars().count() / 2);
        let (one, two) = text.split_at(middle.map_or(0, |(at, _)| at));
        [one.to_owned(), two.to_owned()]
    };
    let mut start = block.clone();
    let mut deltas = Vec::new();
    match block["type"].as_str().unwrap() {
        "text" => {
            start["text"] = "".into();
            if let Some(citations) = block["citations"].as_array() {
                start["citations"] = json!([]);
                for citation in citations {
                    deltas.push(json!({"type": "citations_delta", "citation": citation}));
                }
            }
            for part in halves(block["text"].as_str().unwrap()) {
                deltas.push(json!({"type": "text_delta", "text": part}));
            }
        }
        "thinking" => {
            start["thinking"] = "".into();
            start["signature"] = "".into();
            for part in halves(block["thinking"].as_str().unwrap()) {
                deltas.push(json!({"type": "thinking_delta", "thinking": part}));
            }
            deltas.push(json!({"type": "signature_delta", "signature": block["signature"]}));
        }
        "server_tool_use" => {
            start["input"] = json!({});
            for part in halves(&block["input"].to_string()) {
                deltas.push(json!({"type": "input_json_delta", "partial_json": part}));
            }
        }
        _ => {}
    }
    let mut events =
        event(&json!({"type": "content_block_start", "index": index, "content_block": start}));
    for delta in deltas {
        events += &event(&json!({"type": "content_block_delta", "index": index, "delta": delta}));
    }
    events + &event(&json!({"type": "content_block_stop", "index": index}))
}

/// A whole answer with these figures at its start and in its last delta.
pub fn answer_with(stop_reason: &str, blocks: &[Value], start: &Value, last: &Value) -> String {
    let mut events = event(&json!({
        "type": "message_start",
        "message": {
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-opus-5-6",
            "content": [],
            "stop_reason": null,
            "usage": start,
        },
    }));
    events += &event(&json!({"type": "ping"}));
    for (index, block) in blocks.iter().enumerate() {
        events += &block_events(index, block);
    }
    events += &event(&json!({
        "type": "message_delta",
        "delta": {"stop_reason": stop_reason, "stop_sequence": null},
        "usage": last,
    }));
    events + &event(&json!({"type": "message_stop"}))
}

pub fn answer(stop_reason: &str, blocks: &[Value], used: Used) -> String {
    let start = json!({"input_tokens": 3, "output_tokens": 1});
    answer_with(stop_reason, blocks, &start, &used.json())
}

/// An answer that ends within its last block, a call of the search tool.
pub fn answer_cut_in_a_call(blocks: &[Value], used: Used) -> String {
    let whole = answer("max_tokens", blocks, used);
    let at = blocks.len();
    let start = json!({"type": "server_tool_use", "id": "cut", "name": "web_search", "input": {}});
    let call = [
        json!({"type": "content_block_start", "index": at, "content_block": start}),
        json!({"type": "content_block_delta", "index": at,
            "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"li"}}),
        json!({"type": "content_block_stop", "index": at}),
    ];
    let call: String = call.iter().map(event).collect();
    let (before, after) = whole.split_once("event: message_delta").unwrap();
    format!("{before}{call}event: message_delta{after}")
}

pub fn error(kind: &str, message: &str, code: Option<&str>) -> String {
    let mut error = json!({"type": kind, "message": message});
    if let Some(code) = code {
        error["details"] = json!({"error_code": code});
    }
    json!({"type": "error", "error": error, "request_id": "req_1"}).to_string()
}

/// The two forms that the documents give for a spend limit, and two errors that
/// look like them: status, body, and the reason of the job.
pub fn refusals() -> [(u16, String, &'static str); 4] {
    let until = "You will regain access on 2027-01-01 at 00:00 UTC.";
    [
        (
            400,
            error(
                "invalid_request_error",
                &format!("You have reached your specified workspace API usage limits. {until}"),
                None,
            ),
            "provider_limit",
        ),
        (
            429,
            error(
                "rate_limit_error",
                &format!("You have reached your API usage limits: {until}"),
                Some("enforced_spend_limit_reached"),
            ),
            "provider_limit",
        ),
        (
            400,
            error("invalid_request_error", "messages: SECRET is wrong", None),
            "error",
        ),
        (
            429,
            error("rate_limit_error", "SECRET: too many requests", None),
            "error",
        ),
    ]
}

impl Home {
    /// From here on the look-up asks the provider that the test plays.
    pub fn with_provider(self) -> Home {
        fs::create_dir(self.path.join("stand-in/replies")).unwrap();
        self.steer("page", WRONG_PAGE);
        self
    }

    pub fn reply(&self, number: usize, status: u16, body: &str) {
        let content = format!("{status}\n{body}");
        self.steer(&format!("replies/{number}"), &content);
    }

    pub fn answer_request(&self, number: usize, body: &str) {
        self.reply(number, 200, body);
    }

    /// How many requests were sent.
    pub fn requests(&self) -> usize {
        (1..)
            .take_while(|number| self.request_file(*number, "json").exists())
            .count()
    }

    fn request_file(&self, number: usize, kind: &str) -> std::path::PathBuf {
        self.path.join(format!("stand-in/requests/{number}.{kind}"))
    }

    /// The bytes of a request that was sent.
    pub fn request_text(&self, number: usize) -> String {
        fs::read_to_string(self.request_file(number, "json")).unwrap()
    }

    /// What the job's file held as reserved when the request went out.
    pub fn reserved(&self, number: usize) -> String {
        fs::read_to_string(self.request_file(number, "reserved")).unwrap()
    }

    /// Waits for a request, or fails as soon as the job has ended without it.
    #[track_caller]
    pub fn wait_for_request(&self, desk: &Desk, key: &str, number: usize) -> Value {
        let begin = Instant::now();
        while self.requests() < number {
            let job = self.show(desk, key).job();
            let is_there = self.requests() >= number;
            assert!(
                is_there || matches!(job["state"].as_str(), Some("waiting" | "working")),
                "request {number} was never sent: {job}"
            );
            assert!(begin.elapsed() < WATCHDOG, "request {number} does not come");
            thread::sleep(Duration::from_millis(5));
        }
        serde_json::from_str(&self.request_text(number)).unwrap()
    }

    pub fn wait_for_end(&self, desk: &Desk, key: &str) -> Value {
        self.wait_for(desk, key, |job| job["cost_final"] == true)
    }

    pub fn job_on_disk(&self, key: &str) -> Value {
        serde_json::from_slice(&fs::read(self.job_file(key)).unwrap()).unwrap()
    }

    /// The lock that every change is made under, until it is let go of.
    pub fn hold_lock(&self) -> File {
        let lock = File::open(self.folder().join("lock")).unwrap();
        lock.lock().unwrap();
        lock
    }
}

/// A file with the mode a person's key must have.
pub fn write_private(path: &std::path::Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    replace(path, content.as_bytes());
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
