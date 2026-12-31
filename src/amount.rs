//! An amount of money in millionths, read from and written as decimal text.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

const DECIMALS: usize = 6;
const MILLIONTHS: u64 = 1_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(u64);

impl Amount {
    pub const ZERO: Amount = Amount(0);
    /// Stands for an amount too large to hold. No ceiling reaches it.
    pub const TOO_LARGE: Amount = Amount(u64::MAX);

    /// Digits, then optionally a point and 1 to 6 decimals.
    pub fn parse(text: &str) -> Option<Amount> {
        let (whole, decimals) = match text.split_once('.') {
            Some((whole, decimals)) => (whole, Some(decimals)),
            None => (text, None),
        };
        if !is_digits(whole) {
            return None;
        }
        let mut millionths = 0;
        if let Some(decimals) = decimals {
            if !is_digits(decimals) || decimals.len() > DECIMALS {
                return None;
            }
            millionths = format!("{decimals:0<DECIMALS$}").parse().ok()?;
        }
        let amount = whole
            .parse::<u64>()
            .ok()
            .and_then(|whole| whole.checked_mul(MILLIONTHS))
            .and_then(|whole| whole.checked_add(millionths));
        Some(amount.map_or(Amount::TOO_LARGE, Amount))
    }

    pub fn millionths(self) -> u64 {
        self.0
    }

    pub fn from_millionths(millionths: Option<u128>) -> Amount {
        millionths
            .and_then(|it| u64::try_from(it).ok())
            .map_or(Amount::TOO_LARGE, Amount)
    }

    pub fn plus(self, other: Amount) -> Amount {
        Amount(self.0.saturating_add(other.0))
    }
}

pub fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// At least 2 decimals, and as many as it takes up to 6.
impl fmt::Display for Amount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let decimals = format!("{:0>DECIMALS$}", self.0 % MILLIONTHS);
        let kept = decimals.trim_end_matches('0').len().max(2);
        write!(f, "{}.{}", self.0 / MILLIONTHS, &decimals[..kept])
    }
}

impl Serialize for Amount {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Amount {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Amount::parse(&text).ok_or_else(|| de::Error::custom("not an amount"))
    }
}
