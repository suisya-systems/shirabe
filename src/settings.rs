//! The settings file. The service alone reads it; the commands go by what the
//! service wrote into the record.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use toml::de::{DeTable, DeValue};

use crate::amount::Amount;
use crate::args::is_currency;
use crate::job::Limits;

/// A name with a point is one in a table.
const NAMES: [&str; 15] = [
    "most_minutes",
    "most_cost",
    "most_wait_hours",
    "currency",
    "wind_down_percent",
    "model",
    "prices.input",
    "prices.cache_write",
    "prices.cache_read",
    "prices.output",
    "prices.search",
    "request_searches",
    "request_fetches",
    "page_tokens",
    "answer_tokens",
];

pub struct Settings {
    pub ceilings: Ceilings,
    pub asking: Asking,
}

/// The ceilings in force. In this order they are `most` in the answer to `who`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ceilings {
    pub minutes: u64,
    pub cost: Amount,
    pub currency: String,
    pub wait_hours: u64,
}

impl Ceilings {
    pub fn allow(&self, limits: &Limits) -> bool {
        limits.minutes <= self.minutes
            && limits.cost <= self.cost
            && limits.currency == self.currency
            && limits.wait_hours <= self.wait_hours
    }
}

/// How the provider is asked, and what it takes for that.
pub struct Asking {
    pub wind_down_percent: u64,
    pub model: String,
    pub prices: Prices,
    pub request_searches: u64,
    pub request_fetches: u64,
    pub page_tokens: u64,
    pub answer_tokens: u64,
}

/// As the provider's price list has them, in the currency of the ceilings.
pub struct Prices {
    /// These four for 1,000,000 tokens.
    pub input: Amount,
    pub cache_write: Amount,
    pub cache_read: Amount,
    pub output: Amount,
    /// For 1,000 searches.
    pub search: Amount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Unset,
    Unreadable,
    Zero,
    Negative,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    pub setting: String,
    pub kind: Kind,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            Kind::Unset => "unset",
            Kind::Unreadable => "unreadable",
            Kind::Zero => "zero",
            Kind::Negative => "negative",
        };
        write!(f, "{} is {kind}", self.setting)
    }
}

pub fn list(faults: &[Fault]) -> String {
    let faults: Vec<_> = faults.iter().map(Fault::to_string).collect();
    format!("the settings stop the service: {}", faults.join(", "))
}

pub struct Read {
    pub settings: Result<Settings, Vec<Fault>>,
    /// What the person should also know, a line each.
    pub remarks: Vec<String>,
}

pub fn read(path: &Path) -> Read {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return all(Kind::Unset, format!("there is no file {}", path.display()));
        }
        Err(error) => {
            let remark = format!("{} cannot be read: {error}", path.display());
            return all(Kind::Unreadable, remark);
        }
    };
    let table = match DeTable::parse(&text) {
        Ok(table) => table.into_inner(),
        Err(error) => {
            let before = error.span().and_then(|span| text.get(..span.start));
            let line = before.map_or(String::new(), |before| {
                format!(", line {}", before.matches('\n').count() + 1)
            });
            return all(
                Kind::Unreadable,
                format!("{} is not TOML{line}", path.display()),
            );
        }
    };

    let mut found = Found {
        table: &table,
        faults: Vec::new(),
    };
    let settings = found.settings();
    Read {
        settings: settings.ok_or(found.faults),
        remarks: unknown(&table)
            .iter()
            .map(|name| format!("unknown setting {name:?}"))
            .collect(),
    }
}

fn all(kind: Kind, remark: String) -> Read {
    let faults = NAMES.map(|name| Fault {
        setting: name.into(),
        kind,
    });
    Read {
        settings: Err(faults.into()),
        remarks: vec![remark],
    }
}

fn unknown(table: &DeTable) -> Vec<String> {
    let mut names = Vec::new();
    for (name, value) in table {
        let name = name.get_ref();
        if NAMES.contains(&name.as_ref()) && !name.contains('.') {
            continue;
        }
        let prefix = format!("{name}.");
        if !NAMES.iter().any(|known| known.starts_with(&prefix)) {
            names.push(name.to_string());
        } else if let DeValue::Table(inner) = value.get_ref() {
            names.extend(
                inner
                    .keys()
                    .map(|inner| format!("{prefix}{}", inner.get_ref()))
                    .filter(|name| !NAMES.contains(&name.as_str())),
            );
        }
    }
    names
}

struct Found<'a> {
    table: &'a DeTable<'a>,
    faults: Vec<Fault>,
}

impl Found<'_> {
    /// Looks at every setting before it gives up, so that all faults are named.
    fn settings(&mut self) -> Option<Settings> {
        let minutes = self.get("most_minutes", whole);
        let cost = self.get("most_cost", amount);
        let wait_hours = self.get("most_wait_hours", whole);
        let currency = self.get("currency", currency);
        let wind_down_percent = self.get("wind_down_percent", percent);
        let model = self.get("model", model);
        let input = self.get("prices.input", amount);
        let cache_write = self.get("prices.cache_write", amount);
        let cache_read = self.get("prices.cache_read", amount);
        let output = self.get("prices.output", amount);
        let search = self.get("prices.search", amount);
        let request_searches = self.get("request_searches", whole);
        let request_fetches = self.get("request_fetches", whole);
        let page_tokens = self.get("page_tokens", whole);
        let answer_tokens = self.get("answer_tokens", whole);
        Some(Settings {
            ceilings: Ceilings {
                minutes: minutes?,
                cost: cost?,
                currency: currency?,
                wait_hours: wait_hours?,
            },
            asking: Asking {
                wind_down_percent: wind_down_percent?,
                model: model?,
                prices: Prices {
                    input: input?,
                    cache_write: cache_write?,
                    cache_read: cache_read?,
                    output: output?,
                    search: search?,
                },
                request_searches: request_searches?,
                request_fetches: request_fetches?,
                page_tokens: page_tokens?,
                answer_tokens: answer_tokens?,
            },
        })
    }

    fn get<T>(&mut self, name: &str, read: fn(&DeValue) -> Result<T, Kind>) -> Option<T> {
        let value = match name.split_once('.') {
            None => self.table.get(name).ok_or(Kind::Unset),
            Some((outer, inner)) => match self.table.get(outer).map(|outer| outer.get_ref()) {
                None => Err(Kind::Unset),
                Some(DeValue::Table(table)) => table.get(inner).ok_or(Kind::Unset),
                Some(_) => Err(Kind::Unreadable),
            },
        };
        value
            .and_then(|value| read(value.get_ref()))
            .map_err(|kind| {
                self.faults.push(Fault {
                    setting: name.into(),
                    kind,
                });
            })
            .ok()
    }
}

fn whole(value: &DeValue) -> Result<u64, Kind> {
    let number = match value {
        DeValue::Integer(number) if number.radix() == 10 => number.as_str(),
        _ => return Err(Kind::Unreadable),
    };
    // Far above any use, and small enough to count with.
    match positive(number)?.parse::<u32>() {
        Ok(number) => Ok(number.into()),
        Err(_) => Err(Kind::Unreadable),
    }
}

/// At 100 there would be nothing left to write the page with.
fn percent(value: &DeValue) -> Result<u64, Kind> {
    match whole(value)? {
        percent if percent < 100 => Ok(percent),
        _ => Err(Kind::Unreadable),
    }
}

fn amount(value: &DeValue) -> Result<Amount, Kind> {
    let number = match value {
        DeValue::Integer(number) if number.radix() == 10 => number.as_str(),
        DeValue::Float(number) => number.as_str(),
        _ => return Err(Kind::Unreadable),
    };
    // Its form comes first: with too many decimals even a zero is unreadable.
    if Amount::parse(number.trim_start_matches(['+', '-'])).is_none() {
        return Err(Kind::Unreadable);
    }
    match Amount::parse(positive(number)?) {
        Some(amount) if amount < Amount::TOO_LARGE => Ok(amount),
        _ => Err(Kind::Unreadable),
    }
}

fn currency(value: &DeValue) -> Result<String, Kind> {
    match value {
        DeValue::String(code) if is_currency(code) => Ok(code.to_string()),
        _ => Err(Kind::Unreadable),
    }
}

fn model(value: &DeValue) -> Result<String, Kind> {
    let is_named = |name: &str| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._".contains(&byte))
    };
    match value {
        DeValue::String(name) if is_named(name) => Ok(name.to_string()),
        _ => Err(Kind::Unreadable),
    }
}

/// The number without its sign, when it is a plain decimal above zero.
fn positive(number: &str) -> Result<&str, Kind> {
    let (negative, digits) = match number.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, number.strip_prefix('+').unwrap_or(number)),
    };
    if !digits
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        Err(Kind::Unreadable)
    } else if digits.bytes().all(|byte| matches!(byte, b'0' | b'.')) {
        Err(Kind::Zero)
    } else if negative {
        Err(Kind::Negative)
    } else {
        Ok(digits)
    }
}
