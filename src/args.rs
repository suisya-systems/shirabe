//! The command line. Every option is required, once.

use std::ffi::OsString;

use crate::amount::{Amount, is_digits};
use crate::job::Limits;

pub const USAGE: &str = "usage:
  shirabe who
  shirabe ask --desk D --folder F --key K --minutes M --cost C --currency CUR --wait-hours W  (request on stdin)
  shirabe show --desk D --key K
  shirabe answer --desk D --folder F --key K --question Q  (answer on stdin)
  shirabe cancel --desk D --key K
  shirabe forget --desk D --key K
  shirabe serve";

pub enum Command {
    Serve,
    Who,
    Ask {
        desk: String,
        folder: String,
        key: String,
        limits: Limits,
    },
    Show {
        desk: String,
        key: String,
    },
    Answer {
        desk: String,
        folder: String,
    },
    Cancel {
        desk: String,
        key: String,
    },
    Forget {
        desk: String,
        key: String,
    },
}

/// What is wrong with a call. It never repeats a value of the call, which may
/// be a key or a text given in the wrong place.
pub type Malformed = String;

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Command, Malformed> {
    let args = args
        .map(|arg| arg.into_string().map_err(|_| "an argument is not UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    let Some((command, rest)) = args.split_first() else {
        return Err("no command given".into());
    };
    Ok(match command.as_str() {
        "serve" => {
            options(rest, [])?;
            Command::Serve
        }
        "who" => {
            options(rest, [])?;
            Command::Who
        }
        "ask" => {
            let [desk, folder, key, minutes, cost, currency, wait_hours] = options(
                rest,
                [
                    "--desk",
                    "--folder",
                    "--key",
                    "--minutes",
                    "--cost",
                    "--currency",
                    "--wait-hours",
                ],
            )?;
            Command::Ask {
                desk: hex("--desk", desk)?,
                folder,
                key: hex("--key", key)?,
                limits: Limits {
                    minutes: whole("--minutes", &minutes)?,
                    cost: Amount::parse(&cost)
                        .ok_or("--cost takes digits, then optionally a point and 1 to 6 digits")?,
                    currency: if is_currency(&currency) {
                        currency
                    } else {
                        return Err("--currency takes three capital letters".into());
                    },
                    wait_hours: whole("--wait-hours", &wait_hours)?,
                },
            }
        }
        "show" => {
            let [desk, key] = desk_and_key(rest)?;
            Command::Show { desk, key }
        }
        "answer" => {
            let [desk, folder, key, question] =
                options(rest, ["--desk", "--folder", "--key", "--question"])?;
            hex("--key", key)?;
            if question.is_empty() {
                return Err("--question is empty".into());
            }
            Command::Answer {
                desk: hex("--desk", desk)?,
                folder,
            }
        }
        "cancel" => {
            let [desk, key] = desk_and_key(rest)?;
            Command::Cancel { desk, key }
        }
        "forget" => {
            let [desk, key] = desk_and_key(rest)?;
            Command::Forget { desk, key }
        }
        _ => return Err("unknown command".into()),
    })
}

fn desk_and_key(args: &[String]) -> Result<[String; 2], Malformed> {
    let [desk, key] = options(args, ["--desk", "--key"])?;
    Ok([hex("--desk", desk)?, hex("--key", key)?])
}

fn options<const N: usize>(args: &[String], names: [&str; N]) -> Result<[String; N], Malformed> {
    let mut values = [const { None }; N];
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let at = names
            .iter()
            .position(|name| name == arg)
            .ok_or("an argument that this command does not take")?;
        let value = args
            .next()
            .ok_or_else(|| format!("{} has no value", names[at]))?;
        if values[at].replace(value.clone()).is_some() {
            return Err(format!("{} is given twice", names[at]));
        }
    }
    if let Some(at) = values.iter().position(Option::is_none) {
        return Err(format!("{} is missing", names[at]));
    }
    Ok(values.map(Option::unwrap_or_default))
}

fn hex(name: &str, value: String) -> Result<String, Malformed> {
    if is_hex(&value) {
        Ok(value)
    } else {
        Err(format!("{name} takes 32 lower-case hexadecimal digits"))
    }
}

/// The form of a key and of a desk's name.
pub fn is_hex(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn is_currency(text: &str) -> bool {
    text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_uppercase())
}

/// A number too large to hold becomes the largest one, which is above any ceiling.
fn whole(name: &str, value: &str) -> Result<u64, Malformed> {
    if is_digits(value) {
        let number = value.parse().unwrap_or(u64::MAX);
        if number > 0 {
            return Ok(number);
        }
    }
    Err(format!("{name} takes a whole number from 1"))
}
