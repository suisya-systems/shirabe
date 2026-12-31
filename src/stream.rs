//! Reads one answer of the provider from its stream of events.

use std::io::{BufRead, BufReader, Read};

use serde_json::Value;

/// No answer comes near this. A longer one counts as broken off.
const MOST: u64 = 64 << 20;

pub struct Answer {
    pub blocks: Vec<Block>,
    pub stop_reason: String,
    /// `None` when a figure is missing. A missing one is never taken for 0.
    pub usage: Option<Usage>,
}

/// One block of content, kept as the JSON it came in, whatever is in it.
#[derive(Clone)]
pub struct Block {
    pub json: Value,
    /// Whether it can be sent back: all that came for it was understood.
    pub is_whole: bool,
    /// Whether it is a call of a tool that was cut off in its input.
    pub is_cut: bool,
}

/// Tokens, each kind for itself, and searches.
#[derive(Clone, Copy)]
pub struct Usage {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
    pub searches: u64,
}

impl Usage {
    pub fn tokens(&self) -> u128 {
        [self.input, self.cache_write, self.cache_read, self.output]
            .into_iter()
            .map(u128::from)
            .sum()
    }
}

impl Block {
    pub fn kind(&self) -> &str {
        self.json["type"].as_str().unwrap_or_default()
    }

    pub fn is_call(&self) -> bool {
        matches!(self.kind(), "server_tool_use" | "tool_use")
    }

    pub fn is_result(&self) -> bool {
        self.kind().ends_with("_tool_result")
    }

    pub fn is_thinking(&self) -> bool {
        matches!(self.kind(), "thinking" | "redacted_thinking")
    }

    /// Whether it is a text of nothing but spaces.
    pub fn is_blank_text(&self) -> bool {
        self.kind() == "text"
            && self.json["text"]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
    }
}

/// Why there is no whole answer, without a word of its content.
pub fn read(body: impl Read) -> Result<Answer, String> {
    let mut lines = BufReader::new(body.take(MOST));
    let mut reading = Reading::default();
    let mut line = Vec::new();
    let mut data: Vec<u8> = Vec::new();
    loop {
        line.clear();
        let is_over = !matches!(lines.read_until(b'\n', &mut line), Ok(read) if read > 0);
        if is_over || line.last() != Some(&b'\n') {
            return Err("its answer was broken off".into());
        }
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if let Some(more) = line.strip_prefix(b"data:") {
            if !data.is_empty() {
                data.push(b'\n');
            }
            data.extend_from_slice(more.strip_prefix(b" ").unwrap_or(more));
        } else if line.is_empty() && !data.is_empty() {
            let event = serde_json::from_slice(&data)
                .map_err(|_| "its answer cannot be read".to_string())?;
            data.clear();
            if reading.take(event)? {
                return Ok(reading.answer());
            }
        }
    }
}

/// The names of errors in the provider's documents, as of 2027-01-01.
const ERRORS: [&str; 11] = [
    "invalid_request_error",
    "authentication_error",
    "billing_error",
    "permission_error",
    "not_found_error",
    "conflict_error",
    "request_too_large",
    "rate_limit_error",
    "api_error",
    "timeout_error",
    "overloaded_error",
];

/// The name of an error for the log. Any other name is left out: it could hold
/// a text of a job.
pub fn plain_name(name: &Value) -> &'static str {
    ERRORS
        .into_iter()
        .find(|known| name == known)
        .unwrap_or("an error with an unknown name")
}

#[derive(Default)]
struct Reading {
    blocks: Vec<Block>,
    /// The input of a call comes in pieces of JSON text. `None` once the block
    /// has ended: nothing more may come for it.
    inputs: Vec<Option<String>>,
    stop_reason: String,
    input: Option<u64>,
    cache_write: Option<u64>,
    cache_read: Option<u64>,
    output: Option<u64>,
    searches: Option<u64>,
}

impl Reading {
    /// True once the answer is whole.
    fn take(&mut self, mut event: Value) -> Result<bool, String> {
        let kind = event["type"].as_str().unwrap_or_default().to_owned();
        match kind.as_str() {
            "message_start" => self.count(&event["message"]["usage"]),
            "content_block_start" => {
                if event["index"].as_u64() != Some(self.blocks.len() as u64) {
                    return Err("its answer cannot be read".into());
                }
                let json = event["content_block"].take();
                let mut block = Block {
                    is_whole: json.is_object(),
                    json,
                    is_cut: false,
                };
                // Until its end has come.
                block.is_cut = block.is_call();
                self.blocks.push(block);
                self.inputs.push(Some(String::new()));
            }
            "content_block_delta" => {
                let at = self.index(&event)?;
                let delta = event["delta"].take();
                let input = self.inputs[at]
                    .as_mut()
                    .ok_or("its answer cannot be read")?;
                if !add(&mut self.blocks[at].json, input, delta) {
                    self.blocks[at].is_whole = false;
                }
            }
            "content_block_stop" => {
                let at = self.index(&event)?;
                let block = &mut self.blocks[at];
                let input = self.inputs[at].take().ok_or("its answer cannot be read")?;
                if block.is_call() {
                    block.is_cut = false;
                    if !input.is_empty() {
                        match serde_json::from_str(&input) {
                            Ok(input) => block.json["input"] = input,
                            Err(_) => block.is_cut = true,
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = reason.into();
                }
                let usage = &event["usage"];
                self.count(usage);
                // At the start of the message these two are only a beginning:
                // nothing has been written or searched yet.
                self.output = usage["output_tokens"].as_u64().or(self.output);
                let searches = &usage["server_tool_use"]["web_search_requests"];
                self.searches = searches.as_u64().or(self.searches);
            }
            "message_stop" => return Ok(true),
            "error" => return Err(plain_name(&event["error"]["type"]).into()),
            _ => {}
        }
        Ok(false)
    }

    fn index(&self, event: &Value) -> Result<usize, String> {
        event["index"]
            .as_u64()
            .and_then(|at| usize::try_from(at).ok())
            .filter(|at| *at < self.blocks.len())
            .ok_or_else(|| "its answer cannot be read".into())
    }

    /// The input figures. They are cumulative, so a later one replaces an
    /// earlier one.
    fn count(&mut self, usage: &Value) {
        for (name, figure) in [
            ("input_tokens", &mut self.input),
            ("cache_creation_input_tokens", &mut self.cache_write),
            ("cache_read_input_tokens", &mut self.cache_read),
        ] {
            *figure = usage[name].as_u64().or(*figure);
        }
    }

    fn answer(self) -> Answer {
        let has_searched = self.blocks.iter().any(|block| {
            block.kind() == "web_search_tool_result"
                || (block.is_call() && block.json["name"] == "web_search")
        });
        let searches = self.searches.or((!has_searched).then_some(0));
        let usage = match (
            self.input,
            self.cache_write,
            self.cache_read,
            self.output,
            searches,
        ) {
            // A request without any input is none that was counted.
            (Some(0), Some(0), Some(0), _, _) => None,
            (Some(input), Some(cache_write), Some(cache_read), Some(output), Some(searches)) => {
                Some(Usage {
                    input,
                    cache_write,
                    cache_read,
                    output,
                    searches,
                })
            }
            _ => None,
        };
        Answer {
            blocks: self.blocks,
            stop_reason: self.stop_reason,
            usage,
        }
    }
}

/// False when it is not understood.
fn add(block: &mut Value, input: &mut String, mut delta: Value) -> bool {
    let kind = delta["type"].as_str().unwrap_or_default().to_owned();
    let (from, to) = match kind.as_str() {
        "text_delta" => ("text", "text"),
        "thinking_delta" => ("thinking", "thinking"),
        "signature_delta" => ("signature", "signature"),
        "input_json_delta" => {
            let Some(more) = delta["partial_json"].as_str() else {
                return false;
            };
            input.push_str(more);
            return true;
        }
        "citations_delta" => {
            if !block.is_object() || !delta["citation"].is_object() {
                return false;
            }
            let citation = delta["citation"].take();
            match &mut block["citations"] {
                Value::Array(citations) => citations.push(citation),
                none @ Value::Null => *none = Value::Array(vec![citation]),
                _ => return false,
            }
            return true;
        }
        _ => return false,
    };
    if !block.is_object() {
        return false;
    }
    match (&mut block[to], delta[from].as_str()) {
        (Value::String(text), Some(more)) => text.push_str(more),
        (none @ Value::Null, Some(more)) => *none = more.into(),
        _ => return false,
    }
    true
}
