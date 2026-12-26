//! A tenant's own account titles, partners, and tags. The item of one has
//! sort key `<kind prefix><id>` and holds, besides what its kind adds:
//!
//! - `name` (string), a reserved word, so expressions spell it `#name`.
//! - `refs` (number): how many live transactions have a current revision
//!   that references the item, 0 when it is added. A transaction write that
//!   starts or stops referencing it adds 1 or -1 to `refs` in the same
//!   `TransactWriteItems`, conditioned on `deleted = false`
//!   ([`crate::transactions`]).
//! - `deleted` (boolean): true once the item is soft-deleted. No item is ever
//!   removed.
//!
//! Renaming and deleting are conditioned on the name read, `deleted = false`,
//! and `refs = 0`, so they and a transaction write that starts using the
//! item cannot both succeed.
//!
//! Names are unique among a kind's items that are not deleted through name
//! locks: an item at sort key `NAME#<kind>#<name>` holding `holder`, the sort
//! key of the item with that name, and `released` (boolean). Adding or
//! renaming puts the lock of the new name in the same `TransactWriteItems`,
//! on condition that it does not exist or is released. Renaming and deleting
//! set `released` on the lock of the old name.

use application::ports::{AddError, OwnItem, RenameError, StorageError, Stored, UpdateError};
use aws_sdk_dynamodb::error::{BuildError, SdkError};
use aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError;
use aws_sdk_dynamodb::types::builders::UpdateBuilder;
use aws_sdk_dynamodb::types::{AttributeValue, Put, TransactWriteItem, Update};
use domain::ids::{PartnerId, TagId};
use domain::name::Name;
use domain::partner::Partner;
use domain::tag::Tag;

use crate::item::{Item, malformed, s, string};
use crate::{DynamoDbBooks, storage_error};

/// The sort key prefixes of one kind of item and of its name locks.
pub(crate) struct Kind {
    pub(crate) prefix: &'static str,
    lock_prefix: &'static str,
}

pub(crate) const ACCOUNT_TITLES: Kind = Kind {
    prefix: "AT#",
    lock_prefix: "NAME#AT#",
};

pub(crate) const PARTNERS: Kind = Kind {
    prefix: "PT#",
    lock_prefix: "NAME#PT#",
};

pub(crate) const TAGS: Kind = Kind {
    prefix: "TG#",
    lock_prefix: "NAME#TG#",
};

const LOCK_FREE: &str = "attribute_not_exists(sk) OR released = :true";
const UNCHANGED_AND_UNUSED: &str = "#name = :name AND deleted = :false AND refs = :zero";

impl Kind {
    pub(crate) fn sk(&self, id: &str) -> String {
        format!("{}{id}", self.prefix)
    }

    fn lock_sk(&self, name: &str) -> String {
        format!("{}{name}", self.lock_prefix)
    }
}

fn number(value: u64) -> AttributeValue {
    AttributeValue::N(value.to_string())
}

fn boolean(value: bool) -> AttributeValue {
    AttributeValue::Bool(value)
}

impl DynamoDbBooks {
    /// Every item of `kind` that is not deleted, read by `parse`.
    pub(crate) async fn live<T>(
        &self,
        kind: &Kind,
        parse: impl Fn(&Item) -> Result<T, StorageError>,
    ) -> Result<Vec<T>, StorageError> {
        let every = self.every(kind, parse).await?;
        Ok(every
            .into_iter()
            .filter(|item| !item.deleted)
            .map(|item| item.value)
            .collect())
    }

    /// Every item of `kind`, deleted ones included, read by `parse`.
    pub(crate) async fn every<T>(
        &self,
        kind: &Kind,
        parse: impl Fn(&Item) -> Result<T, StorageError>,
    ) -> Result<Vec<OwnItem<T>>, StorageError> {
        let items = self.query(kind.prefix).await?;
        items
            .iter()
            .map(|item| {
                Ok(OwnItem {
                    value: parse(item)?,
                    deleted: deleted(item)?,
                })
            })
            .collect()
    }

    /// The item of `kind` with `id` read by `parse`, unless it is deleted.
    pub(crate) async fn find<T>(
        &self,
        kind: &Kind,
        id: &str,
        parse: impl Fn(&Item) -> Result<T, StorageError>,
    ) -> Result<Option<Stored<T>>, StorageError> {
        let Some(item) = self.get(kind.sk(id)).await? else {
            return Ok(None);
        };
        if deleted(&item)? {
            return Ok(None);
        }
        let refs = item
            .get("refs")
            .and_then(|refs| refs.as_n().ok())
            .and_then(|refs| refs.parse::<u64>().ok())
            .ok_or_else(|| malformed(&item, "refs is not a count"))?;
        Ok(Some(Stored {
            value: parse(&item)?,
            in_use: refs > 0,
        }))
    }

    /// Adds the item of `kind` with `id` and `name`, holding `attributes` as
    /// well, and takes the lock of its name.
    pub(crate) async fn add(
        &self,
        kind: &Kind,
        id: &str,
        name: &str,
        attributes: Item,
    ) -> Result<(), AddError> {
        let mut item = self.key(kind.sk(id));
        item.extend(attributes);
        item.extend([
            ("name".to_owned(), s(name)),
            ("refs".to_owned(), number(0)),
            ("deleted".to_owned(), boolean(false)),
        ]);
        let actions = || {
            let put = Put::builder()
                .table_name(&self.table_name)
                .set_item(Some(item))
                .condition_expression("attribute_not_exists(sk)")
                .build()?;
            let put = TransactWriteItem::builder().put(put).build();
            Ok(vec![put, self.lock(kind, id, name)?])
        };
        let actions =
            actions().map_err(|error: BuildError| AddError::Storage(storage_error(error)))?;
        self.transact(actions).await.map_err(|error| {
            if condition_failed(&error, 1) {
                AddError::NameTaken
            } else {
                AddError::Storage(storage_error(error))
            }
        })
    }

    /// Renames the item of `kind` with `id` from `old` to `new`, moving its
    /// name lock.
    pub(crate) async fn rename(
        &self,
        kind: &Kind,
        id: &str,
        old: &str,
        new: &str,
    ) -> Result<(), RenameError> {
        let actions = || {
            let update = self
                .update(kind.sk(id), "SET #name = :new", old)
                .expression_attribute_values(":new", s(new))
                .build()?;
            let update = TransactWriteItem::builder().update(update).build();
            Ok(vec![
                update,
                self.lock(kind, id, new)?,
                self.release(kind, old)?,
            ])
        };
        let actions =
            actions().map_err(|error: BuildError| RenameError::Storage(storage_error(error)))?;
        self.transact(actions).await.map_err(|error| {
            if condition_failed(&error, 0) {
                RenameError::Conflict
            } else if condition_failed(&error, 1) {
                RenameError::NameTaken
            } else {
                RenameError::Storage(storage_error(error))
            }
        })
    }

    /// Soft-deletes the item of `kind` with `id` and `name`, releasing its
    /// name lock.
    pub(crate) async fn delete(
        &self,
        kind: &Kind,
        id: &str,
        name: &str,
    ) -> Result<(), UpdateError> {
        let actions = || {
            let update = self
                .update(kind.sk(id), "SET deleted = :true", name)
                .expression_attribute_values(":true", boolean(true))
                .build()?;
            let update = TransactWriteItem::builder().update(update).build();
            Ok(vec![update, self.release(kind, name)?])
        };
        let actions =
            actions().map_err(|error: BuildError| UpdateError::Storage(storage_error(error)))?;
        self.transact(actions).await.map_err(|error| {
            if condition_failed(&error, 0) {
                UpdateError::Conflict
            } else {
                UpdateError::Storage(storage_error(error))
            }
        })
    }

    /// An update of the item at `sk` applying `expression`, conditioned on its
    /// name still being `name` and on it being neither deleted nor used.
    fn update(&self, sk: String, expression: &str, name: &str) -> UpdateBuilder {
        Update::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk)))
            .update_expression(expression)
            .condition_expression(UNCHANGED_AND_UNUSED)
            .expression_attribute_names("#name", "name")
            .expression_attribute_values(":name", s(name))
            .expression_attribute_values(":false", boolean(false))
            .expression_attribute_values(":zero", number(0))
    }

    /// Takes the lock of `name` for the item of `kind` with `id`.
    fn lock(&self, kind: &Kind, id: &str, name: &str) -> Result<TransactWriteItem, BuildError> {
        let mut lock = self.key(kind.lock_sk(name));
        lock.extend([
            ("holder".to_owned(), s(kind.sk(id))),
            ("released".to_owned(), boolean(false)),
        ]);
        let put = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(lock))
            .condition_expression(LOCK_FREE)
            .expression_attribute_values(":true", boolean(true))
            .build()?;
        Ok(TransactWriteItem::builder().put(put).build())
    }

    fn release(&self, kind: &Kind, name: &str) -> Result<TransactWriteItem, BuildError> {
        let update = Update::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(kind.lock_sk(name))))
            .update_expression("SET released = :true")
            .expression_attribute_values(":true", boolean(true))
            .build()?;
        Ok(TransactWriteItem::builder().update(update).build())
    }

    /// Applies `actions` all at once, or none of them.
    ///
    /// Every write goes through here, even one of a single item. The SDK
    /// resends a call that failed with a 5xx or a timeout, though DynamoDB may
    /// have applied it. It gives each `TransactWriteItems` call one
    /// `ClientRequestToken` for all its attempts, so DynamoDB answers the
    /// resend with success. `PutItem` and `UpdateItem` take no token: their
    /// resend would fail the very condition the first attempt made false, and
    /// report a write that was applied as refused.
    pub(crate) async fn transact(
        &self,
        actions: Vec<TransactWriteItem>,
    ) -> Result<(), SdkError<TransactWriteItemsError>> {
        self.dynamodb
            .transact_write_items()
            .set_transact_items(Some(actions))
            .send()
            .await
            .map(|_| ())
    }
}

fn deleted(item: &Item) -> Result<bool, StorageError> {
    item.get("deleted")
        .and_then(|deleted| deleted.as_bool().ok())
        .copied()
        .ok_or_else(|| malformed(item, "no boolean attribute deleted"))
}

/// Whether the transaction was canceled because action `index` failed its
/// condition.
pub(crate) fn condition_failed<R>(
    error: &SdkError<TransactWriteItemsError, R>,
    index: usize,
) -> bool {
    cancellation_code(error, index) == Some("ConditionalCheckFailed")
}

/// Whether the transaction was canceled because another write to the item of
/// action `index` was in progress.
pub(crate) fn conflicted<R>(error: &SdkError<TransactWriteItemsError, R>, index: usize) -> bool {
    cancellation_code(error, index) == Some("TransactionConflict")
}

fn cancellation_code<R>(
    error: &SdkError<TransactWriteItemsError, R>,
    index: usize,
) -> Option<&str> {
    let Some(TransactWriteItemsError::TransactionCanceledException(canceled)) =
        error.as_service_error()
    else {
        return None;
    };
    canceled.cancellation_reasons().get(index)?.code()
}

pub(crate) fn name(item: &Item) -> Result<Name, StorageError> {
    Name::new(string(item, "name")?).map_err(|_| malformed(item, "invalid name"))
}

/// A partner, which holds nothing but what every kind holds.
pub(crate) fn partner(item: &Item) -> Result<Partner, StorageError> {
    let id = PartnerId::new(id(&PARTNERS, item)?).map_err(|_| malformed(item, "no ID"))?;
    Ok(Partner {
        id,
        name: name(item)?,
    })
}

/// A tag, which holds nothing but what every kind holds.
pub(crate) fn tag(item: &Item) -> Result<Tag, StorageError> {
    let id = TagId::new(id(&TAGS, item)?).map_err(|_| malformed(item, "no ID"))?;
    Ok(Tag {
        id,
        name: name(item)?,
    })
}

/// The ID in an item's sort key.
pub(crate) fn id<'a>(kind: &Kind, item: &'a Item) -> Result<&'a str, StorageError> {
    string(item, "sk")?
        .strip_prefix(kind.prefix)
        .ok_or_else(|| malformed(item, "the sort key has the wrong prefix"))
}
