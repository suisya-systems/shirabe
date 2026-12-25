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

const NAMES: [&str; 4] = ["most_minutes", "most_cost", "most_wait_hours", "currency"];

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
    pub ceilings: Result<Ceilings, Vec<Fault>>,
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

    let mut faults = Vec::new();
    let mut value = |setting: &str, read: fn(&DeValue) -> Result<Value, Kind>| {
        let value = match table.get(setting) {
            Some(value) => read(value.get_ref()),
            None => Err(Kind::Unset),
        };
        value
            .map_err(|kind| {
                faults.push(Fault {
                    setting: setting.into(),
                    kind,
                });
            })
            .ok()
    };
    let minutes = value(NAMES[0], whole);
    let cost = value(NAMES[1], amount);
    let wait_hours = value(NAMES[2], whole);
    let currency = value(NAMES[3], currency);
    let ceilings = match (minutes, cost, wait_hours, currency) {
        (
            Some(Value::Whole(minutes)),
            Some(Value::Amount(cost)),
            Some(Value::Whole(wait_hours)),
            Some(Value::Currency(currency)),
        ) => Ok(Ceilings {
            minutes,
            cost,
            currency,
            wait_hours,
        }),
        _ => Err(faults),
    };
    let remarks = table
        .keys()
        .filter(|name| !NAMES.contains(&name.get_ref().as_ref()))
        .map(|name| format!("unknown setting {:?}", name.get_ref()))
        .collect();
    Read { ceilings, remarks }
}

fn all(kind: Kind, remark: String) -> Read {
    let faults = NAMES.map(|name| Fault {
        setting: name.into(),
        kind,
    });
    Read {
        ceilings: Err(faults.into()),
        remarks: vec![remark],
    }
}

enum Value {
    Whole(u64),
    Amount(Amount),
    Currency(String),
}

fn whole(value: &DeValue) -> Result<Value, Kind> {
    let number = match value {
        DeValue::Integer(number) if number.radix() == 10 => number.as_str(),
        _ => return Err(Kind::Unreadable),
    };
    // Far above any use, and small enough to count with.
    match positive(number)?.parse::<u32>() {
        Ok(number) => Ok(Value::Whole(number.into())),
        Err(_) => Err(Kind::Unreadable),
    }
}

fn amount(value: &DeValue) -> Result<Value, Kind> {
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
        Some(amount) if amount < Amount::TOO_LARGE => Ok(Value::Amount(amount)),
        _ => Err(Kind::Unreadable),
    }
}

fn currency(value: &DeValue) -> Result<Value, Kind> {
    match value {
        DeValue::String(code) if is_currency(code) => Ok(Value::Currency(code.to_string())),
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
