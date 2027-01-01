//! Reading the attributes of a stored item. A missing or mistyped attribute
//! is a [`StorageError`] naming the item, since only this adapter writes the
//! table.

use std::collections::HashMap;

use application::ports::StorageError;
use aws_sdk_dynamodb::types::AttributeValue;
use domain::concurrency::{ConcurrencyVersion, Versioned};

pub(crate) type Item = HashMap<String, AttributeValue>;

pub(crate) fn s(value: impl Into<String>) -> AttributeValue {
    AttributeValue::S(value.into())
}

pub(crate) fn string<'a>(item: &'a Item, name: &str) -> Result<&'a str, StorageError> {
    item.get(name)
        .and_then(|value| value.as_s().ok())
        .map(String::as_str)
        .ok_or_else(|| malformed(item, &format!("no string attribute {name}")))
}

pub(crate) fn list<'a>(item: &'a Item, name: &str) -> Result<&'a [AttributeValue], StorageError> {
    item.get(name)
        .and_then(|value| value.as_l().ok())
        .map(Vec::as_slice)
        .ok_or_else(|| malformed(item, &format!("no list attribute {name}")))
}

/// An item that this adapter could not have written, named by its sort key.
pub(crate) fn malformed(item: &Item, problem: &str) -> StorageError {
    let sk = item
        .get("sk")
        .and_then(|sk| sk.as_s().ok())
        .map_or("?", String::as_str);
    StorageError {
        message: format!("item {sk} is malformed: {problem}"),
    }
}

pub(crate) fn number<T: std::str::FromStr>(item: &Item, name: &str) -> Result<T, StorageError> {
    item.get(name)
        .and_then(|value| value.as_n().ok())
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| malformed(item, &format!("no number attribute {name}")))
}

pub(crate) fn version(item: &Item) -> Result<ConcurrencyVersion, StorageError> {
    match item.get("version") {
        None => Ok(ConcurrencyVersion::UNVERSIONED),
        Some(_) => number(item, "version").map(ConcurrencyVersion::new),
    }
}

pub(crate) fn set_next_version(item: &mut Item, read: &impl Versioned) {
    let next = AttributeValue::N(read.version().next().get().to_string());
    item.insert("version".to_owned(), next);
}

pub(crate) fn unchanged(read: &impl Versioned) -> (&'static str, Option<Item>) {
    let version = read.version();
    if version == ConcurrencyVersion::UNVERSIONED {
        return ("attribute_not_exists(version)", None);
    }
    let version = AttributeValue::N(version.get().to_string());
    let values = Item::from([(":version".to_owned(), version)]);
    ("version = :version", Some(values))
}
