//! Transactions, their revisions, and the monthly summaries, each an item in
//! the tenant's partition.
//!
//! A revision's item, at sort key `REV#<transaction ID>#<revision>` with the
//! revision number padded to 20 digits so the items sort by it, holds:
//!
//! - `revision` (number), from 1.
//! - `date` (string), `YYYY-MM-DD`.
//! - `lines` (list), in order, each a map of `memo` (string) and, for each
//!   side the line has, `debit` or `credit`: a map of `account_title_id`
//!   (string), `amount` (number of yen, positive), and `tax_category` (string,
//!   its spelling).
//! - `partner_ids`, `tag_ids`, and `supporting_document_ids` (string sets),
//!   each absent when empty, as DynamoDB has no empty set.
//! - `recorded_by` (string, the user ID) and `recorded_at` (string, RFC 3339).
//!
//! A transaction's item, at sort key `TX#<transaction ID>`, holds a copy of
//! its current revision's attributes and adds:
//!
//! - `deleted` (boolean).
//! - `account_title_ids` (string set): every account title its lines book
//!   to, which a listing filters on.
//! - `live_date_id` (string), `<YYYY-MM-DD>#<transaction ID>`, only while the
//!   transaction is live: the sort key of index [`LIVE_BY_DATE`], keyed by
//!   `tenant_id`, so the index lists live transactions by date and then ID and
//!   a deletion takes the transaction out of it.
//!
//! A system transaction's item, at the same sort key, holds the attributes of
//! its content (`date` to `supporting_document_ids`), those a transaction's item
//! adds, `version` (number), and `system` (boolean, true), which no user's
//! transaction has. It has no revision items. Its ID is derived from its
//! tenant, fiscal year, and source, which is how it is found again
//! ([`system_transaction_id`]).
//!
//! A month's summary, at sort key `MS#<YYYY-MM>`, holds one number attribute
//! per account title and side, `debit#<account title ID>` and
//! `credit#<account title ID>`: the yen booked to that side in the month.
//! Writes `ADD` to them, which starts a missing item or attribute from 0, so
//! an account title nothing was ever booked to has no attribute and one whose
//! bookings were all undone holds 0. They are top-level attributes because
//! DynamoDB cannot update a path inside a map that does not exist yet. Beside
//! them it holds `version` (number).
//!
//! Every write to a transaction is one `TransactWriteItems` of these actions,
//! in this order:
//!
//! 1. A put of the transaction's item, conditioned on `attribute_not_exists(sk)`
//!    when it creates the transaction and on `revision = :base`, the revision
//!    the write is based on, otherwise.
//! 2. A put of the new revision's item, conditioned on
//!    `attribute_not_exists(sk)`.
//! 3. For each fiscal year with a household apportionment of an expense the
//!    write books to, a put of its system transaction, or a condition check
//!    when its content stays, on the version read.
//! 4. A condition check of each fiscal year the transaction's dates fall in
//!    before and after, on the version read.
//! 5. `ADD refs :one` on each own account title, partner, tag, and supporting
//!    document the write starts referencing, and then `ADD refs :minus_one` on
//!    each it stops referencing, both conditioned on `deleted = :false`
//!    ([`crate::own`], [`crate::documents`]). An upload not registered has no
//!    supporting document's item, so it fails the condition too.
//! 6. `ADD` of the deltas to the summary of each month the write changes, and
//!    a condition check of every other month of the years in 3. Both are on the
//!    version read for the months of those years.
//!
//! A write to the household apportionments of a fiscal year carries actions 3,
//! 5, and 6 beside its own ([`crate::fiscal_years`]). One to the fixed asset
//! register puts the system transaction of each fiscal year whose depreciation
//! it changes, on the version read, and carries 4, 5, and the `ADD`s of 6
//! without a condition ([`crate::fixed_assets`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU64;

use application::ports::{
    Position, StorageError, SystemTransactionWrite, TransactionPage, TransactionQuery,
    TransactionWrite, WriteError,
};
use application::record_transaction::side;
use aws_sdk_dynamodb::error::{BuildError, SdkError};
use aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError;
use aws_sdk_dynamodb::types::{AttributeValue, ConditionCheck, Put, TransactWriteItem, Update};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use domain::account_title::TaxCategory;
use domain::concurrency::{ConcurrencyVersion, Versioned};
use domain::fiscal_year::OpenFiscalYear;
use domain::ids::{
    EmptyIdError, FiscalYearId, PartnerId, RevisionNumber, SupportingDocumentId, TagId, TenantId,
    TransactionId, UserId,
};
use domain::money::{MonetaryAmount, PositiveMonetaryAmount};
use domain::monthly_summary::{
    AccountTitleTotals, Month, MonthlySummary, SideTotals, merged_deltas, summary_deltas,
};
use domain::transaction::{
    DeletedUserTransaction, Line, LineSides, LiveTransaction, LiveUserTransaction,
    ReferenceChanges, Revision, Side, SystemTransaction, SystemTransactionSource, Transaction,
    TransactionContent, UserTransaction, reference_changes,
};
use uuid::Uuid;

use crate::item::{Item, list, malformed, number, s, set_next_version, string, unchanged, version};
use crate::own::{ACCOUNT_TITLES, PARTNERS, TAGS};
use crate::{DynamoDbBooks, documents, storage_error};

pub(crate) const LIVE_BY_DATE: &str = "live_by_date";

/// The most actions one `TransactWriteItems` takes.
const MAX_ACTIONS: usize = 100;

const PREFIX: &str = "TX#";

/// The namespace of the IDs of system transactions.
const SYSTEM_TRANSACTIONS: Uuid = Uuid::from_u128(0x5d1b_3c0e_7f42_4a6b_9e58_c2a7_146f_d093);

/// The ID of the system transaction tenant `tenant_id` has from `source` in
/// `year`. A stored one is found by it, so what these derive never changes.
pub(crate) fn system_transaction_id(
    tenant_id: &TenantId,
    year: FiscalYearId,
    source: &SystemTransactionSource,
) -> TransactionId {
    let source = match source {
        SystemTransactionSource::HouseholdApportionment => "householdApportionment",
        SystemTransactionSource::Depreciation => "depreciation",
    };
    let name = format!("{}/{}/{source}", tenant_id.as_str(), year.year());
    TransactionId::new(Uuid::new_v5(&SYSTEM_TRANSACTIONS, name.as_bytes()).to_string())
        .expect("the uuid crate spells a UUID lowercase and hyphenated")
}

/// One action of a write, with what a failure of its condition refuses.
pub(crate) type Action = (TransactWriteItem, Option<WriteError>);

#[derive(Clone)]
pub(crate) struct StoredSystemTransaction {
    version: ConcurrencyVersion,
    content: Option<TransactionContent>,
}

impl StoredSystemTransaction {
    fn absent() -> Self {
        Self {
            version: ConcurrencyVersion::UNVERSIONED,
            content: None,
        }
    }

    pub(crate) fn live(self, id: TransactionId) -> Option<SystemTransaction> {
        let version = self.version;
        self.content.map(|content| SystemTransaction {
            id,
            version,
            content,
        })
    }
}

impl Versioned for StoredSystemTransaction {
    fn version(&self) -> ConcurrencyVersion {
        self.version
    }
}

pub(crate) struct SystemChange<'a> {
    id: TransactionId,
    read: StoredSystemTransaction,
    content: Option<&'a TransactionContent>,
}

struct ReferenceCount {
    sk: String,
    delta: i64,
    refusal: Option<WriteError>,
}

/// One count per item, since `TransactWriteItems` takes no two actions on the
/// same item. Only an item a write starts referencing can have been deleted.
fn reference_counts(changes: &[ReferenceChanges]) -> Vec<ReferenceCount> {
    let added = changes.iter().map(|changes| (&changes.added, 1));
    let removed = changes.iter().map(|changes| (&changes.removed, -1));
    let mut counts: Vec<ReferenceCount> = Vec::new();
    for (references, delta) in added.chain(removed) {
        let account_titles = references.account_titles.iter().map(|id| {
            let refusal = WriteError::AccountTitleDeleted(id.clone());
            (ACCOUNT_TITLES.sk(&id.to_string()), refusal)
        });
        let partners = references.partners.iter().map(|id| {
            let refusal = WriteError::PartnerDeleted(id.clone());
            (PARTNERS.sk(id.as_str()), refusal)
        });
        let tags = references.tags.iter().map(|id| {
            let refusal = WriteError::TagDeleted(id.clone());
            (TAGS.sk(id.as_str()), refusal)
        });
        let documents = references.supporting_documents.iter().map(|id| {
            let refusal = WriteError::SupportingDocumentDeleted(id.clone());
            (documents::sk(id), refusal)
        });
        for (sk, refusal) in account_titles.chain(partners).chain(tags).chain(documents) {
            match counts.iter_mut().find(|count| count.sk == sk) {
                Some(count) => count.delta += delta,
                None => counts.push(ReferenceCount {
                    sk,
                    delta,
                    refusal: (delta > 0).then_some(refusal),
                }),
            }
        }
    }
    counts
}

pub(crate) fn sk(id: &TransactionId) -> String {
    format!("{PREFIX}{}", id.as_str())
}

/// The prefix of the sort keys of every revision of transaction `id`.
pub(crate) fn revisions_prefix(id: &TransactionId) -> String {
    format!("REV#{}#", id.as_str())
}

fn revision_sk(id: &TransactionId, number: RevisionNumber) -> String {
    format!("{}{:020}", revisions_prefix(id), number.get())
}

/// The prefix of the sort keys of every monthly summary.
pub(crate) const SUMMARIES_PREFIX: &str = "MS#";

fn summary_sk(month: Month) -> String {
    format!("{SUMMARIES_PREFIX}{:04}-{:02}", month.year(), month.month())
}

fn live_date_id(date: NaiveDate, id: &TransactionId) -> String {
    format!("{date}#{}", id.as_str())
}

fn n(value: impl ToString) -> AttributeValue {
    AttributeValue::N(value.to_string())
}

/// A string set of `values`, or `None` when there are none.
fn string_set<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<AttributeValue> {
    let values: Vec<String> = values.into_iter().map(str::to_owned).collect();
    (!values.is_empty()).then_some(AttributeValue::Ss(values))
}

fn side_item(side: &Side) -> AttributeValue {
    AttributeValue::M(Item::from([
        (
            "account_title_id".to_owned(),
            s(side.account_title_id().to_string()),
        ),
        ("amount".to_owned(), n(side.amount().value())),
        ("tax_category".to_owned(), s(side.tax_category().spelling())),
    ]))
}

fn line_item(line: &Line) -> AttributeValue {
    let mut item = Item::from([("memo".to_owned(), s(&line.memo))]);
    if let Some(debit) = line.sides.debit() {
        item.insert("debit".to_owned(), side_item(debit));
    }
    if let Some(credit) = line.sides.credit() {
        item.insert("credit".to_owned(), side_item(credit));
    }
    AttributeValue::M(item)
}

/// The attributes of a revision, which the transaction's item copies.
fn revision_attributes(revision: &Revision) -> Item {
    let mut item = content_attributes(&revision.content);
    item.extend([
        ("revision".to_owned(), n(revision.number.get())),
        ("recorded_by".to_owned(), s(revision.recorded_by.as_str())),
        (
            "recorded_at".to_owned(),
            s(revision
                .recorded_at
                .to_rfc3339_opts(SecondsFormat::AutoSi, true)),
        ),
    ]);
    item
}

fn content_attributes(content: &TransactionContent) -> Item {
    let mut item = Item::from([
        ("date".to_owned(), s(content.date().to_string())),
        (
            "lines".to_owned(),
            AttributeValue::L(content.lines().iter().map(line_item).collect()),
        ),
    ]);
    let sets = [
        (
            "partner_ids",
            string_set(content.partners().iter().map(|id| id.as_str())),
        ),
        (
            "tag_ids",
            string_set(content.tags().iter().map(|id| id.as_str())),
        ),
        (
            "supporting_document_ids",
            string_set(content.supporting_documents().iter().map(|id| id.as_str())),
        ),
    ];
    for (name, set) in sets {
        if let Some(set) = set {
            item.insert(name.to_owned(), set);
        }
    }
    item
}

/// What the item of a transaction, a user's or the system's, adds to its
/// content.
fn standing_attributes(id: &TransactionId, content: &TransactionContent, live: bool) -> Item {
    let account_title_ids = content.account_title_ids();
    let mut item = Item::from([
        ("deleted".to_owned(), AttributeValue::Bool(!live)),
        (
            "account_title_ids".to_owned(),
            AttributeValue::Ss(account_title_ids.iter().map(ToString::to_string).collect()),
        ),
    ]);
    if live {
        item.insert(
            "live_date_id".to_owned(),
            s(live_date_id(content.date(), id)),
        );
    }
    item
}

const ABSENT_OR_UNVERSIONED_SYSTEM_TRANSACTION: &str =
    "attribute_not_exists(sk) OR (#system = :true AND attribute_not_exists(version))";

fn system_transaction_unchanged(
    read: &StoredSystemTransaction,
) -> (&'static str, Option<HashMap<String, String>>, Option<Item>) {
    if read.version == ConcurrencyVersion::UNVERSIONED {
        let names = HashMap::from([("#system".to_owned(), "system".to_owned())]);
        let values = Item::from([(":true".to_owned(), AttributeValue::Bool(true))]);
        return (
            ABSENT_OR_UNVERSIONED_SYSTEM_TRANSACTION,
            Some(names),
            Some(values),
        );
    }
    let (condition, values) = unchanged(read);
    (condition, None, values)
}

impl DynamoDbBooks {
    fn revision_item(&self, id: &TransactionId, revision: &Revision) -> Item {
        let mut item = self.key(revision_sk(id, revision.number));
        item.extend(revision_attributes(revision));
        item
    }

    fn transaction_item(&self, transaction: &UserTransaction) -> Item {
        let (id, current) = (transaction.id(), transaction.current());
        let mut item = self.key(sk(id));
        item.extend(revision_attributes(current));
        let live = matches!(transaction, UserTransaction::Live(_));
        item.extend(standing_attributes(id, &current.content, live));
        item
    }

    fn system_transaction_item(
        &self,
        id: &TransactionId,
        content: &TransactionContent,
        live: bool,
        read: &StoredSystemTransaction,
    ) -> Item {
        let mut item = self.key(sk(id));
        item.extend(content_attributes(content));
        item.extend(standing_attributes(id, content, live));
        item.insert("system".to_owned(), AttributeValue::Bool(true));
        set_next_version(&mut item, read);
        item
    }

    /// Applies `write` in one `TransactWriteItems`.
    pub(crate) async fn write(&self, write: &TransactionWrite) -> Result<(), WriteError> {
        let mut changes = Vec::new();
        for system in &write.system_transactions {
            changes.push(self.system_change_as_read(system).await?);
        }
        let creates = write.based_on.is_none();
        if creates && changes.iter().any(|c| c.id == *write.transaction.id()) {
            return Err(WriteError::Exists);
        }
        self.apply(self.actions(write, &changes)).await
    }

    /// What making `content` the content of the system transaction made from
    /// `source` in `year` changes, `None` when it has that content already.
    pub(crate) async fn system_change<'a>(
        &self,
        year: FiscalYearId,
        source: &SystemTransactionSource,
        content: Option<&'a TransactionContent>,
    ) -> Result<Option<SystemChange<'a>>, StorageError> {
        let id = system_transaction_id(&self.tenant_id, year, source);
        let read = self.stored_system_transaction(&id).await?;
        let changes = read.content.as_ref() != content;
        Ok(changes.then_some(SystemChange { id, read, content }))
    }

    /// The change that makes the first transaction made from `source` in
    /// `year`, a fiscal year still to be created.
    pub(crate) fn first_system_change<'a>(
        &self,
        year: FiscalYearId,
        source: &SystemTransactionSource,
        content: &'a TransactionContent,
    ) -> SystemChange<'a> {
        SystemChange {
            id: system_transaction_id(&self.tenant_id, year, source),
            read: StoredSystemTransaction::absent(),
            content: Some(content),
        }
    }

    pub(crate) async fn apply(
        &self,
        actions: Result<Vec<Action>, BuildError>,
    ) -> Result<(), WriteError> {
        let actions = actions.map_err(|error| WriteError::Storage(storage_error(error)))?;
        if actions.len() > MAX_ACTIONS {
            return Err(WriteError::TooLarge);
        }
        let (actions, refusals): (Vec<_>, Vec<_>) = actions.into_iter().unzip();
        self.transact(actions).await.map_err(|error| {
            refusal(&error, &refusals).unwrap_or_else(|| WriteError::Storage(storage_error(error)))
        })
    }

    /// Applies `changes`, each to the system transaction of another fiscal
    /// year, if `years` are unchanged.
    pub(crate) fn system_actions(
        &self,
        years: &[OpenFiscalYear],
        changes: &[SystemChange],
        summaries: &[MonthlySummary],
    ) -> Result<Vec<Action>, BuildError> {
        self.actions_with_system_changes(
            years,
            ReferenceChanges::default(),
            BTreeMap::new(),
            changes,
            summaries,
        )
    }

    fn actions_with_system_changes(
        &self,
        years: &[OpenFiscalYear],
        references: ReferenceChanges,
        deltas: BTreeMap<Month, AccountTitleTotals>,
        changes: &[SystemChange],
        summaries: &[MonthlySummary],
    ) -> Result<Vec<Action>, BuildError> {
        let mut actions = Vec::new();
        let mut all_references = vec![references];
        let mut all_deltas = vec![deltas];
        for change in changes {
            let previous = change.read.content.as_ref();
            actions.push(self.system_action(change)?);
            all_references.push(reference_changes(previous, change.content));
            all_deltas.push(summary_deltas(previous, change.content));
        }
        let merged = merged_deltas(all_deltas);
        actions.extend(self.effects(years, &all_references, &merged, summaries)?);
        Ok(actions)
    }

    /// The change `write` makes, if its system transaction is still as read.
    pub(crate) async fn system_change_as_read<'a>(
        &self,
        write: &'a SystemTransactionWrite,
    ) -> Result<SystemChange<'a>, WriteError> {
        let id = system_transaction_id(&self.tenant_id, write.year, &write.source);
        let read = self
            .stored_system_transaction(&id)
            .await
            .map_err(WriteError::Storage)?;
        if read.clone().live(id.clone()) != write.read {
            return Err(WriteError::Conflict);
        }
        Ok(SystemChange {
            id,
            read,
            content: write.content.as_ref(),
        })
    }

    fn system_action(
        &self,
        SystemChange { id, read, content }: &SystemChange,
    ) -> Result<Action, BuildError> {
        let (condition, names, values) = system_transaction_unchanged(read);
        let action = TransactWriteItem::builder();
        let action = if read.content.as_ref() == *content {
            let check = ConditionCheck::builder()
                .table_name(&self.table_name)
                .set_key(Some(self.key(sk(id))))
                .condition_expression(condition)
                .set_expression_attribute_names(names)
                .set_expression_attribute_values(values);
            action.condition_check(check.build()?)
        } else {
            let item = content
                .or(read.content.as_ref())
                .map(|stored| self.system_transaction_item(id, stored, content.is_some(), read));
            let put = Put::builder()
                .table_name(&self.table_name)
                .set_item(item)
                .condition_expression(condition)
                .set_expression_attribute_names(names)
                .set_expression_attribute_values(values);
            action.put(put.build()?)
        };
        Ok((action.build(), Some(WriteError::Conflict)))
    }

    fn actions(
        &self,
        write: &TransactionWrite,
        changes: &[SystemChange],
    ) -> Result<Vec<Action>, BuildError> {
        let transaction = &write.transaction;
        let mut actions = self.user_puts(write.based_on, transaction)?;
        let summaries: Vec<_> = write
            .system_transactions
            .iter()
            .flat_map(|system| system.summaries.clone())
            .collect();
        actions.extend(self.actions_with_system_changes(
            &write.years,
            write.references.clone(),
            write.summary_deltas.clone(),
            changes,
            &summaries,
        )?);
        Ok(actions)
    }

    fn user_puts(
        &self,
        based_on: Option<RevisionNumber>,
        transaction: &UserTransaction,
    ) -> Result<Vec<Action>, BuildError> {
        let (condition, refusal) = match based_on {
            None => ("attribute_not_exists(sk)", WriteError::Exists),
            Some(_) => ("revision = :base", WriteError::Stale),
        };
        let base = based_on.map(|base| Item::from([(":base".to_owned(), n(base.get()))]));
        let put = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(self.transaction_item(transaction)))
            .condition_expression(condition)
            .set_expression_attribute_values(base)
            .build()?;
        let revision = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(
                self.revision_item(transaction.id(), transaction.current()),
            ))
            .condition_expression("attribute_not_exists(sk)")
            .build()?;
        Ok(vec![
            (
                TransactWriteItem::builder().put(put).build(),
                Some(refusal.clone()),
            ),
            (
                TransactWriteItem::builder().put(revision).build(),
                Some(refusal),
            ),
        ])
    }

    /// What a write to a transaction does to the rest of the books.
    fn effects(
        &self,
        years: &[OpenFiscalYear],
        references: &[ReferenceChanges],
        summary_deltas: &BTreeMap<Month, AccountTitleTotals>,
        summaries: &[MonthlySummary],
    ) -> Result<Vec<Action>, BuildError> {
        let mut actions = Vec::new();
        for year in years {
            actions.push((
                self.year_unchanged(year)?,
                Some(WriteError::FiscalYearChanged(year.id())),
            ));
        }
        for ReferenceCount { sk, delta, refusal } in reference_counts(references) {
            actions.push((self.count(sk, delta)?, refusal));
        }
        for (month, totals) in summary_deltas {
            let read = summaries.iter().find(|read| read.month == *month);
            let refusal = read.map(|_| WriteError::Conflict);
            actions.push((self.add_to_summary(*month, totals, read)?, refusal));
        }
        for read in summaries {
            if !summary_deltas.contains_key(&read.month) {
                let check = self.summary_unchanged(read)?;
                actions.push((check, Some(WriteError::Conflict)));
            }
        }
        Ok(actions)
    }

    /// Adds `delta` to the `refs` of the item at `sk`, unless it is deleted.
    fn count(&self, sk: String, delta: i64) -> Result<TransactWriteItem, BuildError> {
        let update = Update::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk)))
            .update_expression("ADD refs :delta")
            .condition_expression("deleted = :false")
            .expression_attribute_values(":delta", n(delta))
            .expression_attribute_values(":false", AttributeValue::Bool(false))
            .build()?;
        Ok(TransactWriteItem::builder().update(update).build())
    }

    fn add_to_summary(
        &self,
        month: Month,
        totals: &AccountTitleTotals,
        read: Option<&MonthlySummary>,
    ) -> Result<TransactWriteItem, BuildError> {
        let (condition, read) = read.map(unchanged).unzip();
        let mut names = HashMap::new();
        let mut values = read.flatten().unwrap_or_default();
        values.insert(":one".to_owned(), n(1));
        let mut adds = Vec::new();
        for (id, totals) in totals {
            for (side, yen) in [("debit", totals.debit), ("credit", totals.credit)] {
                if yen == 0 {
                    continue;
                }
                let index = adds.len();
                names.insert(format!("#a{index}"), format!("{side}#{id}"));
                values.insert(format!(":a{index}"), n(yen));
                adds.push(format!("#a{index} :a{index}"));
            }
        }
        let update = Update::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(summary_sk(month))))
            .update_expression(format!("ADD {}, version :one", adds.join(", ")))
            .set_condition_expression(condition.map(str::to_owned))
            .set_expression_attribute_names(Some(names))
            .set_expression_attribute_values(Some(values))
            .build()?;
        Ok(TransactWriteItem::builder().update(update).build())
    }

    fn summary_unchanged(&self, read: &MonthlySummary) -> Result<TransactWriteItem, BuildError> {
        let (condition, values) = unchanged(read);
        let check = ConditionCheck::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(summary_sk(read.month))))
            .condition_expression(condition)
            .set_expression_attribute_values(values)
            .build()?;
        Ok(TransactWriteItem::builder().condition_check(check).build())
    }

    pub(crate) async fn stored_system_transaction(
        &self,
        id: &TransactionId,
    ) -> Result<StoredSystemTransaction, StorageError> {
        let Some(item) = self.get(sk(id)).await? else {
            return Ok(StoredSystemTransaction::absent());
        };
        let content = match transaction(&item)? {
            Some(Transaction::System(system)) => Some(system.content),
            Some(Transaction::User(_)) => {
                return Err(malformed(
                    &item,
                    "a user transaction has the ID of a system transaction",
                ));
            }
            None => None,
        };
        let version = version(&item)?;
        Ok(StoredSystemTransaction { version, content })
    }

    /// One page of the live transactions `query` selects, read from index
    /// [`LIVE_BY_DATE`].
    pub(crate) async fn live_page(
        &self,
        query: &TransactionQuery,
    ) -> Result<TransactionPage, StorageError> {
        let mut values = Item::from([(":tenant_id".to_owned(), s(self.tenant_id.as_str()))]);
        // `$` sorts right after `#`, so `<to>$` follows every key dated `to`.
        let from = query.from.map(|from| from.to_string());
        let through = query.to.map(|to| format!("{to}$"));
        let range = match (&from, &through) {
            (Some(_), Some(_)) => " AND live_date_id BETWEEN :from AND :through",
            (Some(_), None) => " AND live_date_id >= :from",
            (None, Some(_)) => " AND live_date_id <= :through",
            (None, None) => "",
        };
        for (name, value) in [(":from", from), (":through", through)] {
            if let Some(value) = value {
                values.insert(name.to_owned(), s(value));
            }
        }
        let filters = [
            (
                "account_title_ids",
                query.account_title_id.as_ref().map(ToString::to_string),
            ),
            (
                "partner_ids",
                query.partner_id.as_ref().map(|id| id.as_str().to_owned()),
            ),
            (
                "tag_ids",
                query.tag_id.as_ref().map(|id| id.as_str().to_owned()),
            ),
        ];
        let mut conditions = Vec::new();
        for (set, id) in filters {
            if let Some(id) = id {
                conditions.push(format!("contains({set}, :{set})"));
                values.insert(format!(":{set}"), s(id));
            }
        }
        let filter = (!conditions.is_empty()).then(|| conditions.join(" AND "));
        let mut start = query.after.as_ref().map(|after| self.index_key(after));
        let mut transactions: Vec<LiveTransaction> = Vec::new();
        loop {
            let output = self
                .dynamodb
                .query()
                .table_name(&self.table_name)
                .index_name(LIVE_BY_DATE)
                .key_condition_expression(format!("tenant_id = :tenant_id{range}"))
                .set_filter_expression(filter.clone())
                .set_expression_attribute_values(Some(values.clone()))
                .set_exclusive_start_key(start)
                .limit(i32::try_from(query.limit + 1).unwrap_or(i32::MAX))
                .send()
                .await
                .map_err(storage_error)?;
            for item in output.items.unwrap_or_default() {
                if let Some(last) = transactions
                    .last()
                    .filter(|_| transactions.len() == query.limit)
                {
                    let next = Position {
                        date: last.content().date(),
                        id: last.id().clone(),
                    };
                    return Ok(TransactionPage {
                        transactions,
                        next: Some(next),
                    });
                }
                match transaction(&item)? {
                    Some(Transaction::User(UserTransaction::Live(live))) => {
                        transactions.push(LiveTransaction::User(live));
                    }
                    Some(Transaction::System(system)) => {
                        transactions.push(LiveTransaction::System(system));
                    }
                    Some(Transaction::User(UserTransaction::Deleted(_))) | None => {
                        return Err(malformed(
                            &item,
                            "a deleted transaction is in the live index",
                        ));
                    }
                }
            }
            start = output.last_evaluated_key;
            if start.is_none() {
                return Ok(TransactionPage {
                    transactions,
                    next: None,
                });
            }
        }
    }

    /// The key in index [`LIVE_BY_DATE`] of the transaction at `position`.
    fn index_key(&self, position: &Position) -> Item {
        let mut key = self.key(sk(&position.id));
        key.insert(
            "live_date_id".to_owned(),
            s(live_date_id(position.date, &position.id)),
        );
        key
    }
}

/// What turned the write down: the refusal of the first action whose
/// condition failed, else a conflict with a concurrent write, else `None`.
fn refusal<R>(
    error: &SdkError<TransactWriteItemsError, R>,
    refusals: &[Option<WriteError>],
) -> Option<WriteError> {
    let Some(TransactWriteItemsError::TransactionCanceledException(canceled)) =
        error.as_service_error()
    else {
        return None;
    };
    let reasons = canceled.cancellation_reasons();
    let failed = reasons
        .iter()
        .zip(refusals)
        .filter(|(reason, _)| reason.code() == Some("ConditionalCheckFailed"))
        .find_map(|(_, refusal)| refusal.clone());
    let conflict = reasons
        .iter()
        .any(|reason| reason.code() == Some("TransactionConflict"));
    failed.or(conflict.then_some(WriteError::Conflict))
}

/// The transaction of a transaction's item, or `None` when it is a deleted
/// system transaction's.
pub(crate) fn transaction(item: &Item) -> Result<Option<Transaction>, StorageError> {
    let id = string(item, "sk")?
        .strip_prefix(PREFIX)
        .and_then(|id| TransactionId::new(id).ok())
        .ok_or_else(|| malformed(item, "the sort key holds no transaction ID"))?;
    let deleted = boolean(item, "deleted")?;
    if item.contains_key("system") && boolean(item, "system")? {
        let content = content(item)?;
        let version = version(item)?;
        let system = Transaction::System(SystemTransaction {
            id,
            version,
            content,
        });
        return Ok((!deleted).then_some(system));
    }
    let current = revision(item)?;
    Ok(Some(Transaction::User(if deleted {
        DeletedUserTransaction { id, current }.into()
    } else {
        LiveUserTransaction { id, current }.into()
    })))
}

fn boolean(item: &Item, name: &str) -> Result<bool, StorageError> {
    item.get(name)
        .and_then(|value| value.as_bool().ok())
        .copied()
        .ok_or_else(|| malformed(item, &format!("no boolean attribute {name}")))
}

pub(crate) fn revision(item: &Item) -> Result<Revision, StorageError> {
    let number = NonZeroU64::new(number(item, "revision")?)
        .map(RevisionNumber::new)
        .ok_or_else(|| malformed(item, "revision 0"))?;
    let recorded_by = UserId::new(string(item, "recorded_by")?)
        .map_err(|_| malformed(item, "no user recorded the revision"))?;
    let recorded_at = DateTime::parse_from_rfc3339(string(item, "recorded_at")?)
        .map_err(|_| malformed(item, "recorded_at is not RFC 3339"))?
        .with_timezone(&Utc);
    Ok(Revision {
        number,
        content: content(item)?,
        recorded_by,
        recorded_at,
    })
}

fn content(item: &Item) -> Result<TransactionContent, StorageError> {
    let date = string(item, "date")?
        .parse()
        .map_err(|_| malformed(item, "date is not YYYY-MM-DD"))?;
    let lines = list(item, "lines")?
        .iter()
        .map(|line| {
            line.as_m()
                .map_err(|_| malformed(item, "a line is not a map"))
                .and_then(|line| self::line(item, line))
        })
        .collect::<Result<_, _>>()?;
    let partners = ids(item, "partner_ids", PartnerId::new)?;
    let tags = ids(item, "tag_ids", TagId::new)?;
    let documents = ids(item, "supporting_document_ids", SupportingDocumentId::new)?;
    TransactionContent::new(date, lines, partners, tags, documents)
        .map_err(|error| malformed(item, &format!("{error:?}")))
}

/// The IDs in string set `name`, none when it is absent.
fn ids<T: Ord>(
    item: &Item,
    name: &str,
    new: impl Fn(String) -> Result<T, EmptyIdError>,
) -> Result<BTreeSet<T>, StorageError> {
    let Some(set) = item.get(name) else {
        return Ok(BTreeSet::new());
    };
    let set = set
        .as_ss()
        .map_err(|_| malformed(item, &format!("{name} is not a string set")))?;
    set.iter()
        .map(|id| new(id.clone()).map_err(|_| malformed(item, &format!("an empty ID in {name}"))))
        .collect()
}

fn line(item: &Item, line: &Item) -> Result<Line, StorageError> {
    let side = |name: &str| {
        line.get(name)
            .map(|side| {
                side.as_m()
                    .map_err(|_| malformed(item, &format!("{name} is not a map")))
                    .and_then(|side| self::side_of(item, side))
            })
            .transpose()
    };
    let sides = match (side("debit")?, side("credit")?) {
        (Some(debit), Some(credit)) => LineSides::Both { debit, credit },
        (Some(debit), None) => LineSides::Debit(debit),
        (None, Some(credit)) => LineSides::Credit(credit),
        (None, None) => return Err(malformed(item, "a line has no side")),
    };
    Ok(Line {
        sides,
        memo: string(line, "memo")?.to_owned(),
    })
}

/// A month's summary. An account title whose totals are all 0, as undoing
/// every booking to it leaves them, is absent.
pub(crate) fn summary(item: &Item) -> Result<MonthlySummary, StorageError> {
    let month = string(item, "sk")?
        .strip_prefix(SUMMARIES_PREFIX)
        .and_then(|month| NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").ok())
        .map(Month::of)
        .ok_or_else(|| malformed(item, "the sort key holds no month"))?;
    let mut totals = AccountTitleTotals::new();
    for name in item.keys() {
        let Some((side, id)) = name.split_once('#') else {
            continue;
        };
        let id = id
            .parse()
            .map_err(|_| malformed(item, &format!("{name} names no account title ID")))?;
        let yen = number(item, name)?;
        let side_totals = totals.entry(id).or_default();
        match side {
            "debit" => side_totals.debit = yen,
            "credit" => side_totals.credit = yen,
            _ => return Err(malformed(item, &format!("{name} is neither side"))),
        }
    }
    totals.retain(|_, side_totals| *side_totals != SideTotals::default());
    Ok(MonthlySummary {
        month,
        version: version(item)?,
        totals,
    })
}

fn side_of(item: &Item, map: &Item) -> Result<Side, StorageError> {
    let id = string(map, "account_title_id")?
        .parse()
        .map_err(|_| malformed(item, "a side names no account title ID"))?;
    let amount = MonetaryAmount::new(number(map, "amount")?)
        .ok()
        .and_then(|amount| PositiveMonetaryAmount::new(amount).ok())
        .ok_or_else(|| malformed(item, "a side's amount is not a positive safe integer"))?;
    let tax_category = TaxCategory::from_spelling(string(map, "tax_category")?)
        .ok_or_else(|| malformed(item, "unknown tax category"))?;
    side(id, amount, tax_category).map_err(|error| malformed(item, &format!("{error:?}")))
}

#[cfg(test)]
mod tests {
    use std::iter;

    use application::ports::{Books, UpdateError};
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_smithy_mocks::{Rule, mock};
    use domain::account_title::AccountTitle;
    use domain::business_share::BusinessShare;
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear};
    use domain::household_apportionment::HouseholdApportionment;
    use domain::ids::AccountTitleId;

    use super::*;
    use crate::tests::{
        TENANT_A, TENANT_B, Transactions, books, canceled, committed, expense_u, key, keys,
        transact,
    };

    fn transaction_id(n: u8) -> TransactionId {
        TransactionId::new(format!("00000000-0000-4000-8000-0000000000{n:02x}")).unwrap()
    }

    fn own() -> AccountTitleId {
        expense_u("書籍代").id()
    }

    fn cash() -> AccountTitleId {
        "asset_cash".parse().unwrap()
    }

    fn yen(amount: i64) -> PositiveMonetaryAmount {
        PositiveMonetaryAmount::new(MonetaryAmount::new(amount).unwrap()).unwrap()
    }

    fn date(month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, month, day).unwrap()
    }

    /// 書籍代, one of the tenant's own, against 現金 for 1,000 yen on `date`,
    /// naming partner p-1 and tag g-1.
    fn content(date: NaiveDate) -> TransactionContent {
        let line = Line {
            sides: LineSides::Both {
                debit: side(own(), yen(1_000), TaxCategory::Taxable10).unwrap(),
                credit: side(cash(), yen(1_000), TaxCategory::OutOfScope).unwrap(),
            },
            memo: "技術書".to_owned(),
        };
        TransactionContent::new(
            date,
            vec![line],
            BTreeSet::from([PartnerId::new("p-1").unwrap()]),
            BTreeSet::from([TagId::new("g-1").unwrap()]),
            BTreeSet::new(),
        )
        .unwrap()
    }

    fn recorded(n: u8, date: NaiveDate) -> LiveUserTransaction {
        LiveUserTransaction::create(
            transaction_id(n),
            content(date),
            UserId::new("u-1").unwrap(),
            DateTime::from_timestamp(1_767_225_600, 0).unwrap(),
        )
    }

    fn year() -> OpenFiscalYear {
        crate::tests::year(2026, ConsumptionTaxMethod::General)
            .at_version(ConcurrencyVersion::new(3))
    }

    /// The write that records transaction 1 on 2026-01-15.
    fn creation() -> TransactionWrite {
        let recorded = recorded(1, date(1, 15));
        let next = Some(&recorded.current.content);
        TransactionWrite {
            summary_deltas: summary_deltas(None, next),
            references: reference_changes(None, next),
            years: vec![year()],
            system_transactions: Vec::new(),
            based_on: None,
            transaction: recorded.into(),
        }
    }

    /// The write that deletes transaction 1, based on its first revision.
    fn deletion() -> TransactionWrite {
        let recorded = recorded(1, date(1, 15));
        let previous = Some(&recorded.current.content);
        let deleted = recorded.delete(
            UserId::new("u-2").unwrap(),
            DateTime::from_timestamp(1_767_225_601, 500_000_000).unwrap(),
        );
        TransactionWrite {
            summary_deltas: summary_deltas(previous, None),
            references: reference_changes(previous, None),
            years: vec![year()],
            system_transactions: Vec::new(),
            based_on: Some(RevisionNumber::FIRST),
            transaction: deleted.into(),
        }
    }

    fn ss(values: &[&str]) -> AttributeValue {
        AttributeValue::Ss(values.iter().map(|v| (*v).to_owned()).collect())
    }

    /// The attributes of the first revision of transaction 1.
    fn first_revision() -> Item {
        let side = |id: &str, tax: &str| {
            AttributeValue::M(Item::from([
                ("account_title_id".to_owned(), s(id)),
                ("amount".to_owned(), n(1_000)),
                ("tax_category".to_owned(), s(tax)),
            ]))
        };
        Item::from([
            ("revision".to_owned(), n(1)),
            ("date".to_owned(), s("2026-01-15")),
            (
                "lines".to_owned(),
                AttributeValue::L(vec![AttributeValue::M(Item::from([
                    ("memo".to_owned(), s("技術書")),
                    ("debit".to_owned(), side("expense_u", "taxable10")),
                    ("credit".to_owned(), side("asset_cash", "outOfScope")),
                ]))]),
            ),
            ("partner_ids".to_owned(), ss(&["p-1"])),
            ("tag_ids".to_owned(), ss(&["g-1"])),
            ("recorded_by".to_owned(), s("u-1")),
            ("recorded_at".to_owned(), s("2026-01-01T00:00:00Z")),
        ])
    }

    /// The names and values an update's `ADD` clause adds, by attribute name.
    fn added(update: &Update) -> HashMap<String, AttributeValue> {
        let names = update.expression_attribute_names().unwrap();
        let values = update.expression_attribute_values().unwrap();
        update
            .update_expression()
            .strip_prefix("ADD ")
            .unwrap()
            .split(", ")
            .map(|pair| {
                let (name, value) = pair.split_once(' ').unwrap();
                let name = names.get(name).map_or(name, String::as_str);
                (name.to_owned(), values[value].clone())
            })
            .collect()
    }

    /// The key and the `refs` change of a reference count's update.
    fn counted(action: &TransactWriteItem) -> (Item, AttributeValue) {
        let update = action.update().unwrap();
        assert_eq!(update.update_expression(), "ADD refs :delta");
        assert_eq!(update.condition_expression(), Some("deleted = :false"));
        let values = update.expression_attribute_values().unwrap();
        assert_eq!(values[":false"], AttributeValue::Bool(false));
        (update.key().clone(), values[":delta"].clone())
    }

    #[tokio::test]
    async fn records_a_transaction_its_revision_references_and_summary_in_one_transaction() {
        let sent = Transactions::default();
        let books = books(&[&transact(&sent).then_output(committed)]).await;

        assert_eq!(books.write_transaction(&creation()).await, Ok(()));

        let sent = sent.lock().unwrap();
        let [item, revision, year, at, pt, tg, summary] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let put = item.put().unwrap();
        let mut expected = key("TX#00000000-0000-4000-8000-000000000001");
        expected.extend(first_revision());
        expected.extend([
            ("deleted".to_owned(), AttributeValue::Bool(false)),
            (
                "account_title_ids".to_owned(),
                ss(&["asset_cash", "expense_u"]),
            ),
            (
                "live_date_id".to_owned(),
                s("2026-01-15#00000000-0000-4000-8000-000000000001"),
            ),
        ]);
        assert_eq!(put.item(), &expected);
        assert_eq!(put.condition_expression(), Some("attribute_not_exists(sk)"));
        let put = revision.put().unwrap();
        let mut expected = key("REV#00000000-0000-4000-8000-000000000001#00000000000000000001");
        expected.extend(first_revision());
        assert_eq!(put.item(), &expected);
        assert_eq!(put.condition_expression(), Some("attribute_not_exists(sk)"));
        let check = year.condition_check().unwrap();
        assert_eq!(check.key(), &key("FY#2026"));
        assert_eq!(check.condition_expression(), "version = :version");
        assert_eq!(
            check.expression_attribute_values(),
            Some(&Item::from([(":version".to_owned(), n(3))]))
        );
        assert_eq!(counted(at), (key("AT#expense_u"), n(1)));
        assert_eq!(counted(pt), (key("PT#p-1"), n(1)));
        assert_eq!(counted(tg), (key("TG#g-1"), n(1)));
        let summary = summary.update().unwrap();
        assert_eq!(summary.key(), &key("MS#2026-01"));
        assert_eq!(summary.condition_expression(), None);
        assert_eq!(
            added(summary),
            HashMap::from([
                ("debit#expense_u".to_owned(), n(1_000)),
                ("credit#asset_cash".to_owned(), n(1_000)),
                ("version".to_owned(), n(1)),
            ])
        );
    }

    #[tokio::test]
    async fn deletes_on_the_base_revision_and_takes_the_transaction_out_of_the_index() {
        let sent = Transactions::default();
        let books = books(&[&transact(&sent).then_output(committed)]).await;

        assert_eq!(books.write_transaction(&deletion()).await, Ok(()));

        let sent = sent.lock().unwrap();
        let [item, revision, _, at, pt, tg, summary] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let put = item.put().unwrap();
        assert_eq!(put.condition_expression(), Some("revision = :base"));
        assert_eq!(
            put.expression_attribute_values(),
            Some(&Item::from([(":base".to_owned(), n(1))]))
        );
        assert_eq!(put.item()["deleted"], AttributeValue::Bool(true));
        assert_eq!(put.item()["revision"], n(2));
        assert!(!put.item().contains_key("live_date_id"), "{:?}", put.item());
        let revision = revision.put().unwrap().item();
        assert_eq!(
            revision["sk"],
            s("REV#00000000-0000-4000-8000-000000000001#00000000000000000002")
        );
        assert_eq!(revision["recorded_by"], s("u-2"));
        assert_eq!(revision["recorded_at"], s("2026-01-01T00:00:01.500Z"));
        assert!(!revision.contains_key("deleted"));
        assert_eq!(counted(at), (key("AT#expense_u"), n(-1)));
        assert_eq!(counted(pt), (key("PT#p-1"), n(-1)));
        assert_eq!(counted(tg), (key("TG#g-1"), n(-1)));
        assert_eq!(
            added(summary.update().unwrap()),
            HashMap::from([
                ("debit#expense_u".to_owned(), n(-1_000)),
                ("credit#asset_cash".to_owned(), n(-1_000)),
                ("version".to_owned(), n(1)),
            ])
        );
    }

    #[tokio::test]
    async fn refuses_by_the_first_action_whose_condition_failed() {
        let sent = Transactions::default();
        let failing = |codes| transact(&sent).then_error(canceled(codes));
        let books = books(&[
            &failing(&[
                "ConditionalCheckFailed",
                "ConditionalCheckFailed",
                "None",
                "None",
                "None",
                "None",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "ConditionalCheckFailed",
                "None",
                "None",
                "None",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "None",
                "ConditionalCheckFailed",
                "None",
                "None",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "None",
                "None",
                "ConditionalCheckFailed",
                "ConditionalCheckFailed",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "None",
                "None",
                "None",
                "ConditionalCheckFailed",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "None",
                "None",
                "None",
                "None",
                "TransactionConflict",
            ]),
            &failing(&[
                "ConditionalCheckFailed",
                "None",
                "None",
                "None",
                "None",
                "None",
                "None",
            ]),
            &failing(&[
                "None",
                "None",
                "None",
                "ConditionalCheckFailed",
                "None",
                "None",
                "None",
            ]),
        ])
        .await;
        let mut refusals = Vec::new();
        for _ in 0..6 {
            refusals.push(books.write_transaction(&creation()).await);
        }
        for _ in 0..2 {
            refusals.push(books.write_transaction(&deletion()).await);
        }

        assert_eq!(
            refusals[..7],
            [
                Err(WriteError::Exists),
                Err(WriteError::FiscalYearChanged(FiscalYearId::new(2026))),
                Err(WriteError::AccountTitleDeleted(own())),
                Err(WriteError::PartnerDeleted(PartnerId::new("p-1").unwrap())),
                Err(WriteError::TagDeleted(TagId::new("g-1").unwrap())),
                Err(WriteError::Conflict),
                Err(WriteError::Stale),
            ]
        );
        // Removing a reference fails its condition only if the storage is
        // inconsistent, which is no refusal of the write.
        assert!(
            matches!(&refusals[7], Err(WriteError::Storage(error)) if error.message.contains("TransactionCanceledException")),
            "{:?}",
            refusals[7]
        );
    }

    /// The write that records transaction 1 as [`creation`] does, also
    /// referencing supporting document d-1.
    fn evidenced_creation() -> TransactionWrite {
        let base = content(date(1, 15));
        let content = TransactionContent::new(
            base.date(),
            base.lines().to_vec(),
            base.partners().clone(),
            base.tags().clone(),
            BTreeSet::from([SupportingDocumentId::new("d-1").unwrap()]),
        )
        .unwrap();
        let recorded = LiveUserTransaction::create(
            transaction_id(1),
            content,
            UserId::new("u-1").unwrap(),
            DateTime::from_timestamp(1_767_225_600, 0).unwrap(),
        );
        let next = Some(&recorded.current.content);
        TransactionWrite {
            summary_deltas: summary_deltas(None, next),
            references: reference_changes(None, next),
            years: vec![year()],
            system_transactions: Vec::new(),
            based_on: None,
            transaction: recorded.into(),
        }
    }

    #[tokio::test]
    async fn counts_a_referenced_supporting_document_unless_it_is_deleted_or_unregistered() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&[
                "None",
                "None",
                "None",
                "None",
                "None",
                "None",
                "ConditionalCheckFailed",
                "None",
            ])),
        ])
        .await;
        let write = evidenced_creation();

        assert_eq!(books.write_transaction(&write).await, Ok(()));
        assert_eq!(
            books.write_transaction(&write).await,
            Err(WriteError::SupportingDocumentDeleted(
                SupportingDocumentId::new("d-1").unwrap()
            ))
        );

        let sent = sent.lock().unwrap();
        let [item, revision, _, _, _, _, document, _] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        for put in [item, revision] {
            assert_eq!(
                put.put().unwrap().item()["supporting_document_ids"],
                ss(&["d-1"])
            );
        }
        assert_eq!(counted(document), (key("SD#d-1"), n(1)));
    }

    #[tokio::test]
    async fn refuses_a_write_of_more_than_a_hundred_actions_without_sending_it() {
        let sent = Transactions::default();
        let books = books(&[&transact(&sent).then_output(committed)]).await;
        let naming = |count: u8| {
            let mut write = creation();
            write.references.added.tags = (0..count)
                .map(|n| TagId::new(format!("g-{n}")).unwrap())
                .collect();
            write
        };

        // 2 items, 1 year, 1 account title, 1 partner, the tags, and 1 month.
        assert_eq!(books.write_transaction(&naming(94)).await, Ok(()));
        assert_eq!(
            books.write_transaction(&naming(95)).await,
            Err(WriteError::TooLarge)
        );
        assert_eq!(sent.lock().unwrap()[0].len(), 100);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn reads_back_the_transaction_and_the_revisions_it_writes() {
        let sent = Transactions::default();
        let writer = books(&[&transact(&sent).then_output(committed)]).await;
        let write = deletion();
        writer.write_transaction(&write).await.unwrap();
        let transaction = write.transaction;
        let actions = sent.lock().unwrap()[0].clone();
        let item = actions[0].put().unwrap().item().clone();
        let deleting = actions[1].put().unwrap().item().clone();
        let mut recording = key("REV#00000000-0000-4000-8000-000000000001#00000000000000000001");
        recording.extend(first_revision());
        let revisions = vec![recording, deleting];
        let reader = books(&[
            &mock!(aws_sdk_dynamodb::Client::get_item)
                .match_requests(|req| {
                    req.key() == Some(&key("TX#00000000-0000-4000-8000-000000000001"))
                })
                .then_output(move || {
                    GetItemOutput::builder()
                        .set_item(Some(item.clone()))
                        .build()
                }),
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"]
                        == s("REV#00000000-0000-4000-8000-000000000001#")
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(revisions.clone()))
                        .build()
                }),
        ])
        .await;

        let id = transaction_id(1);
        assert_eq!(
            reader.transaction(&id).await,
            Ok(Some(Transaction::User(transaction.clone())))
        );
        assert_eq!(
            reader.revisions(&id).await,
            Ok(vec![
                recorded(1, date(1, 15)).current,
                transaction.current().clone()
            ])
        );
    }

    const SOURCE: SystemTransactionSource = SystemTransactionSource::HouseholdApportionment;

    fn tenant(id: &str) -> TenantId {
        TenantId::new(id).unwrap()
    }

    fn system_id() -> TransactionId {
        system_transaction_id(&tenant(TENANT_A), FiscalYearId::new(2026), &SOURCE)
    }

    async fn system_item(date: NaiveDate, live: bool) -> Item {
        let books = books(&[]).await;
        let read = StoredSystemTransaction {
            version: ConcurrencyVersion::new(2),
            content: None,
        };
        books.system_transaction_item(&system_id(), &content(date), live, &read)
    }

    /// The read of the source's transaction, which finds `item`.
    fn finding(item: Option<Item>) -> Rule {
        mock!(aws_sdk_dynamodb::Client::get_item)
            .match_requests(|req| req.key().unwrap()["sk"] == s(sk(&system_id())))
            .then_output(move || GetItemOutput::builder().set_item(item.clone()).build())
    }

    async fn read_back(stored: Option<Item>) -> Option<SystemTransaction> {
        let read = books(&[&finding(stored)])
            .await
            .system_transaction(FiscalYearId::new(2026), &SOURCE)
            .await;
        read.unwrap()
    }

    #[tokio::test]
    async fn reads_the_system_transaction_of_a_source_with_its_version() {
        assert_eq!(
            read_back(Some(system_item(date(1, 15), true).await)).await,
            Some(SystemTransaction {
                id: system_id(),
                version: ConcurrencyVersion::new(3),
                content: content(date(1, 15)),
            })
        );
    }

    #[tokio::test]
    async fn reads_none_when_the_system_transaction_is_deleted_or_absent() {
        let deleted = system_item(date(1, 15), false).await;

        assert_eq!(read_back(Some(deleted)).await, None);
        assert_eq!(read_back(None).await, None);
    }

    /// The write that makes `content` the source's in 2026 when `stored` is the
    /// item it read.
    fn system_write(
        stored: Option<&Item>,
        content: Option<TransactionContent>,
    ) -> SystemTransactionWrite {
        let read = stored.map(|item| transaction(item).unwrap());
        SystemTransactionWrite {
            source: SOURCE,
            year: FiscalYearId::new(2026),
            read: read.flatten().map(|read| match read {
                Transaction::System(system) => system,
                Transaction::User(user) => panic!("{user:?}"),
            }),
            summaries: Vec::new(),
            content,
        }
    }

    /// The action on the source's transaction, and those that follow from it,
    /// when `stored` is its item and `content` what it is to have.
    async fn setting(
        stored: Option<Item>,
        content: Option<TransactionContent>,
    ) -> Vec<TransactWriteItem> {
        let sent = Transactions::default();
        let write = system_write(stored.as_ref(), content);
        let rules = [finding(stored), transact(&sent).then_output(committed)];
        let books = books(&rules.each_ref()).await;
        let written = books.update_household_apportionments(&year(), &write).await;
        assert_eq!(written, Ok(()));
        let actions = sent.lock().unwrap().remove(0);
        assert_eq!(keys(&actions[..2]), ["FY#2026", &sk(&system_id())]);
        actions[1..].to_vec()
    }

    #[tokio::test]
    async fn creates_a_system_transaction_without_a_revision_over_none_or_a_deleted_one() {
        for (stored, condition, next_version) in [
            (None, ABSENT_OR_UNVERSIONED_SYSTEM_TRANSACTION, 1),
            (
                Some(system_item(date(1, 15), false).await),
                "version = :version",
                4,
            ),
        ] {
            let actions = setting(stored, Some(content(date(2, 1)))).await;

            let put = actions[0].put().unwrap();
            assert_eq!(put.condition_expression(), Some(condition));
            assert!(!put.item().contains_key("revision"));
            assert_eq!(
                transaction(put.item()),
                Ok(Some(Transaction::System(SystemTransaction {
                    id: system_id(),
                    version: ConcurrencyVersion::new(next_version),
                    content: content(date(2, 1)),
                })))
            );
            // Three references and the month.
            assert_eq!(actions.len(), 1 + 3 + 1);
        }
    }

    #[tokio::test]
    async fn checks_that_a_system_transaction_that_stays_the_same_is_as_read() {
        let live = system_item(date(1, 15), true).await;
        let deleted = system_item(date(1, 15), false).await;
        let at_version_3 = ("version = :version", (":version".to_owned(), n(3)));
        let absent = (
            ABSENT_OR_UNVERSIONED_SYSTEM_TRANSACTION,
            (":true".to_owned(), AttributeValue::Bool(true)),
        );
        for (stored, content, (condition, value)) in [
            (Some(live), Some(content(date(1, 15))), at_version_3.clone()),
            (Some(deleted), None, at_version_3),
            (None, None, absent),
        ] {
            let actions = setting(stored, content).await;

            let [check] = actions.as_slice() else {
                panic!("{actions:?}");
            };
            let check = check.condition_check().unwrap();
            assert_eq!(check.condition_expression(), condition);
            assert_eq!(
                check.expression_attribute_values(),
                Some(&Item::from([value]))
            );
        }
    }

    #[test]
    fn gives_a_source_another_id_in_another_fiscal_year_or_tenant() {
        let id = |tenant_id, year| {
            system_transaction_id(&tenant(tenant_id), FiscalYearId::new(year), &SOURCE)
        };
        assert_ne!(id(TENANT_A, 2025), id(TENANT_A, 2026));
        assert_ne!(id(TENANT_A, 2026), id(TENANT_B, 2026));
    }

    #[test]
    fn derives_the_ids_stored_system_transactions_already_have() {
        let id = |source| {
            system_transaction_id(&tenant(TENANT_A), FiscalYearId::new(2026), &source)
                .as_str()
                .to_owned()
        };

        assert_eq!(
            id(SystemTransactionSource::HouseholdApportionment),
            "cbecd17d-ce00-58ca-850e-0aa39148e7bd"
        );
        assert_eq!(
            id(SystemTransactionSource::Depreciation),
            "64b977dd-72cf-5d96-abc2-21e0e69ca185"
        );
    }

    #[tokio::test]
    async fn fails_rather_than_replacing_a_user_transaction() {
        let by_user = finding(Some(indexed(1, date(1, 15)).await));
        let write = system_write(None, Some(content(date(1, 15))));

        let failed = books(&[&by_user])
            .await
            .update_household_apportionments(&year(), &write)
            .await;

        assert!(matches!(failed, Err(UpdateError::Storage(_))));
    }

    #[tokio::test]
    async fn keeps_the_item_of_a_deleted_system_transaction_and_reads_none() {
        let actions = setting(Some(system_item(date(1, 15), true).await), None).await;

        let item = actions[0].put().unwrap().item();
        assert_eq!(item["deleted"], AttributeValue::Bool(true));
        assert_eq!(item["date"], s("2026-01-15"));
        assert!(!item.contains_key("live_date_id"));
        assert_eq!(transaction(item), Ok(None));
    }

    #[tokio::test]
    async fn replaces_a_system_transaction_only_at_the_version_read() {
        let read = system_item(date(1, 15), true).await;

        let actions = setting(Some(read), Some(content(date(2, 1)))).await;

        let put = actions[0].put().unwrap();
        assert_eq!(put.condition_expression(), Some("version = :version"));
        assert_eq!(
            put.expression_attribute_values(),
            Some(&Item::from([(":version".to_owned(), n(3))]))
        );
        assert_eq!(put.item()["version"], n(4));
    }

    #[tokio::test]
    async fn replaces_a_system_transaction_stored_without_a_version() {
        let mut read = system_item(date(1, 15), true).await;
        read.remove("version");

        let actions = setting(Some(read), Some(content(date(2, 1)))).await;

        let put = actions[0].put().unwrap();
        assert_eq!(
            put.condition_expression(),
            Some(ABSENT_OR_UNVERSIONED_SYSTEM_TRANSACTION)
        );
        assert_eq!(put.item()["version"], n(1));
    }

    /// 書籍代 to 事業主貸 for `amount` yen on December 31 of `year`.
    fn household_part(year: i32, amount: i64) -> TransactionContent {
        let drawings = "asset_owner_drawings".parse().unwrap();
        let line = Line {
            sides: LineSides::Both {
                debit: side(drawings, yen(amount), TaxCategory::OutOfScope).unwrap(),
                credit: side(own(), yen(amount), TaxCategory::Taxable8).unwrap(),
            },
            memo: String::new(),
        };
        TransactionContent::new(
            NaiveDate::from_ymd_opt(year, 12, 31).unwrap(),
            vec![line],
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .unwrap()
    }

    /// The summaries of `year` as read when only January's had a version, 5.
    fn summaries(year: i32) -> Vec<MonthlySummary> {
        Month::all_of(FiscalYearId::new(year))
            .map(|month| {
                let january = NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
                let version = if month == Month::of(january) { 5 } else { 0 };
                MonthlySummary {
                    version: ConcurrencyVersion::new(version),
                    ..MonthlySummary::empty(month)
                }
            })
            .collect()
    }

    /// The write of a household part of `amount` yen when `stored` is the item
    /// of the system transaction it read.
    fn apportioning(stored: Option<&Item>, amount: i64) -> SystemTransactionWrite {
        SystemTransactionWrite {
            summaries: summaries(2026),
            ..system_write(stored, Some(household_part(2026, amount)))
        }
    }

    /// The write that records transaction 1, 1,000 yen of 書籍代 on 2026-01-15,
    /// and makes its household part 400 yen.
    fn apportioned_creation() -> TransactionWrite {
        TransactionWrite {
            system_transactions: vec![apportioning(None, 400)],
            ..creation()
        }
    }

    async fn sent_by(stored: Option<Item>, write: &TransactionWrite) -> Vec<TransactWriteItem> {
        let sent = Transactions::default();
        let books = books(&[&finding(stored), &transact(&sent).then_output(committed)]).await;
        assert_eq!(books.write_transaction(write).await, Ok(()));
        let actions = sent.lock().unwrap().remove(0);
        let sks = keys(&actions);
        assert_eq!(sks.iter().collect::<BTreeSet<_>>().len(), sks.len());
        actions
    }

    /// What `actions` add to the summary of `month`, in yen.
    fn booked(actions: &[TransactWriteItem], month: &str) -> BTreeMap<String, AttributeValue> {
        let month = key(&format!("MS#{month}"));
        let mut updates = actions.iter().filter_map(TransactWriteItem::update);
        let update = updates.find(|update| *update.key() == month).unwrap();
        let mut added = added(update);
        assert_eq!(added.remove("version"), Some(n(1)));
        added.into_iter().collect()
    }

    fn yen_of<const N: usize>(totals: [(&str, i64); N]) -> BTreeMap<String, AttributeValue> {
        let totals = totals.map(|(name, amount)| (name.to_owned(), n(amount)));
        BTreeMap::from(totals)
    }

    #[tokio::test]
    async fn records_a_transaction_and_the_system_transaction_in_one_write() {
        let actions = sent_by(None, &apportioned_creation()).await;

        assert_eq!(
            keys(&actions)[2..7],
            [
                &sk(&system_id()),
                "FY#2026",
                "AT#expense_u",
                "PT#p-1",
                "TG#g-1"
            ]
        );
        assert_eq!(
            transaction(actions[2].put().unwrap().item()),
            Ok(Some(Transaction::System(SystemTransaction {
                id: system_id(),
                version: ConcurrencyVersion::new(1),
                content: household_part(2026, 400),
            })))
        );
        assert_eq!(counted(&actions[4]), (key("AT#expense_u"), n(2)));
        assert_eq!(
            booked(&actions, "2026-01"),
            yen_of([("debit#expense_u", 1_000), ("credit#asset_cash", 1_000)])
        );
        assert_eq!(
            booked(&actions, "2026-12"),
            yen_of([
                ("debit#asset_owner_drawings", 400),
                ("credit#expense_u", 400)
            ])
        );
    }

    #[tokio::test]
    async fn writes_only_while_every_monthly_summary_of_the_year_is_as_read() {
        let actions = sent_by(None, &apportioned_creation()).await;

        let condition =
            |action: &TransactWriteItem| match (action.update(), action.condition_check()) {
                (Some(update), _) => (
                    update.condition_expression().unwrap().to_owned(),
                    update
                        .expression_attribute_values()
                        .unwrap()
                        .get(":version")
                        .cloned(),
                ),
                (_, Some(check)) => {
                    let values = check.expression_attribute_values();
                    let version = values.and_then(|values| values.get(":version").cloned());
                    (check.condition_expression().to_owned(), version)
                }
                _ => panic!("{action:?}"),
            };
        let months = actions.iter().zip(keys(&actions));
        let months: BTreeMap<_, _> = months
            .filter(|(_, sk)| sk.starts_with("MS#"))
            .map(|(action, sk)| (sk, condition(action)))
            .collect();
        let mut expected: BTreeMap<_, _> = (2..=12)
            .map(|month| {
                let never_written = ("attribute_not_exists(version)".to_owned(), None);
                (format!("MS#2026-{month:02}"), never_written)
            })
            .collect();
        let january = ("version = :version".to_owned(), Some(n(5)));
        expected.insert("MS#2026-01".to_owned(), january);
        assert_eq!(months, expected);
    }

    #[tokio::test]
    async fn updates_the_monthly_summary_once_when_the_transaction_falls_in_the_month_of_the_system_transaction()
     {
        let recorded = recorded(1, date(12, 1));
        let next = Some(&recorded.current.content);
        let write = TransactionWrite {
            summary_deltas: summary_deltas(None, next),
            transaction: recorded.into(),
            ..apportioned_creation()
        };

        let actions = sent_by(None, &write).await;

        assert_eq!(
            booked(&actions, "2026-12"),
            yen_of([
                ("debit#expense_u", 1_000),
                ("credit#expense_u", 400),
                ("credit#asset_cash", 1_000),
                ("debit#asset_owner_drawings", 400),
            ])
        );
    }

    async fn booked_item(amount: i64) -> Item {
        let read = StoredSystemTransaction {
            version: ConcurrencyVersion::new(2),
            content: None,
        };
        let content = household_part(2026, amount);
        books(&[])
            .await
            .system_transaction_item(&system_id(), &content, true, &read)
    }

    #[tokio::test]
    async fn adds_only_the_difference_to_the_monthly_summary_when_it_replaces_the_system_transaction()
     {
        let stored = booked_item(400).await;
        let write = TransactionWrite {
            system_transactions: vec![apportioning(Some(&stored), 1_000)],
            ..creation()
        };

        let actions = sent_by(Some(stored), &write).await;

        assert_eq!(counted(&actions[4]), (key("AT#expense_u"), n(1)));
        assert_eq!(
            booked(&actions, "2026-12"),
            yen_of([
                ("debit#asset_owner_drawings", 600),
                ("credit#expense_u", 600)
            ])
        );
    }

    #[tokio::test]
    async fn takes_a_deleted_system_transaction_out_of_the_monthly_summary_and_the_reference_count()
    {
        let actions = setting(Some(booked_item(400).await), None).await;

        assert_eq!(counted(&actions[1]), (key("AT#expense_u"), n(-1)));
        assert_eq!(
            booked(&actions, "2026-12"),
            yen_of([
                ("debit#asset_owner_drawings", -400),
                ("credit#expense_u", -400)
            ])
        );
    }

    #[tokio::test]
    async fn writes_the_system_transaction_of_each_year_a_transaction_moves_between() {
        let last_year = crate::tests::year(2025, ConsumptionTaxMethod::General);
        let before = recorded(1, date(1, 15));
        let moved = content(NaiveDate::from_ymd_opt(2025, 12, 15).unwrap());
        let after = before.update(
            moved,
            before.current.recorded_by.clone(),
            DateTime::UNIX_EPOCH,
        );
        let (previous, next) = (&before.current.content, &after.current.content);
        let write = TransactionWrite {
            summary_deltas: summary_deltas(Some(previous), Some(next)),
            references: reference_changes(Some(previous), Some(next)),
            years: vec![year(), last_year],
            based_on: Some(before.current.number),
            system_transactions: vec![
                apportioning(None, 100),
                SystemTransactionWrite {
                    year: FiscalYearId::new(2025),
                    summaries: summaries(2025),
                    content: Some(household_part(2025, 400)),
                    ..apportioning(None, 400)
                },
            ],
            transaction: after.into(),
        };
        let sent = Transactions::default();
        let absent = mock!(aws_sdk_dynamodb::Client::get_item)
            .match_requests(|_| true)
            .sequence()
            .output(|| GetItemOutput::builder().build())
            .times(2)
            .build();
        let books = books(&[&absent, &transact(&sent).then_output(committed)]).await;

        assert_eq!(books.write_transaction(&write).await, Ok(()));

        let actions = sent.lock().unwrap().remove(0);
        let sks = keys(&actions);
        let in_2025 = system_transaction_id(&tenant(TENANT_A), FiscalYearId::new(2025), &SOURCE);
        assert_eq!(
            sks[2..6],
            [&sk(&system_id()), &sk(&in_2025), "FY#2026", "FY#2025"]
        );
        let months: BTreeSet<_> = sks.iter().filter(|sk| sk.starts_with("MS#")).collect();
        assert_eq!(months.len(), 24);
        assert_eq!(sks.iter().collect::<BTreeSet<_>>().len(), sks.len());
    }

    async fn write_apportioned_creation(rules: &[&Rule]) -> Result<(), WriteError> {
        let write = apportioned_creation();
        books(rules).await.write_transaction(&write).await
    }

    #[tokio::test]
    async fn refuses_as_a_conflict_when_the_system_transaction_changed_before_the_write() {
        let changed = finding(Some(system_item(date(1, 15), true).await));

        let refused = write_apportioned_creation(&[&changed]).await;

        assert_eq!(refused, Err(WriteError::Conflict));
    }

    fn failing_at(action: usize) -> &'static [&'static str] {
        let mut reasons = vec!["None"; 19];
        reasons[action] = "ConditionalCheckFailed";
        reasons.leak()
    }

    #[tokio::test]
    async fn refuses_as_a_conflict_when_the_system_transaction_or_a_monthly_summary_changes_during_the_write()
     {
        let (system_transaction, summaries) = (2, 7..19);
        for changed in iter::once(system_transaction).chain(summaries) {
            let sent = Transactions::default();
            let refusing = transact(&sent).then_error(canceled(failing_at(changed)));

            let refused = write_apportioned_creation(&[&finding(None), &refusing]).await;

            assert_eq!(refused, Err(WriteError::Conflict), "action {changed}");
        }
    }

    #[tokio::test]
    async fn refuses_a_transaction_with_the_id_of_the_system_transaction_written_with_it() {
        let recorded = LiveUserTransaction::create(
            system_id(),
            content(date(1, 15)),
            UserId::new("u-1").unwrap(),
            DateTime::UNIX_EPOCH,
        );
        let write = TransactionWrite {
            transaction: recorded.into(),
            ..apportioned_creation()
        };

        let refused = books(&[&finding(None)])
            .await
            .write_transaction(&write)
            .await;

        assert_eq!(refused, Err(WriteError::Exists));
    }

    #[tokio::test]
    async fn stores_the_household_apportionments_and_the_system_transaction_in_one_write() {
        let AccountTitle::Expense(books_title) = expense_u("書籍代") else {
            unreachable!("expense_u is an expense")
        };
        let mut updated = year();
        let share = BusinessShare::new(60).unwrap();
        updated
            .household_apportionments_mut()
            .set(HouseholdApportionment::new(&books_title, share).unwrap())
            .unwrap();
        let sent = Transactions::default();
        let books = books(&[&finding(None), &transact(&sent).then_output(committed)]).await;

        let written = books
            .update_household_apportionments(&updated, &apportioning(None, 400))
            .await;

        assert_eq!(written, Ok(()));
        let actions = sent.lock().unwrap().remove(0);
        assert_eq!(
            keys(&actions[..3]),
            ["FY#2026", &sk(&system_id()), "AT#expense_u"]
        );
        let put = actions[0].put().unwrap();
        assert_eq!(put.condition_expression(), Some("version = :version"));
        let stored = updated.at_version(ConcurrencyVersion::new(4));
        assert_eq!(
            crate::fiscal_years::parse(put.item()),
            Ok(FiscalYear::Open(stored))
        );
    }

    #[tokio::test]
    async fn refuses_household_apportionments_as_a_conflict_when_the_year_changed() {
        let sent = Transactions::default();
        let refusing = transact(&sent).then_error(canceled(&["ConditionalCheckFailed"]));

        let refused = books(&[&finding(None), &refusing])
            .await
            .update_household_apportionments(&year(), &apportioning(None, 400))
            .await;

        assert_eq!(refused, Err(UpdateError::Conflict));
    }

    /// The item of live transaction `n`, dated `date`.
    async fn indexed(n: u8, date: NaiveDate) -> Item {
        let books = books(&[]).await;
        books.transaction_item(&recorded(n, date).into())
    }

    #[tokio::test]
    async fn lists_a_page_from_the_index_within_the_dates_and_filters_after_a_position() {
        let items = vec![
            indexed(2, date(1, 15)).await,
            indexed(3, date(1, 20)).await,
            indexed(4, date(1, 31)).await,
        ];
        let books = books(&[&mock!(aws_sdk_dynamodb::Client::query)
            .match_requests(|req| {
                req.index_name() == Some("live_by_date")
                    && req.key_condition_expression()
                        == Some("tenant_id = :tenant_id AND live_date_id BETWEEN :from AND :through")
                    && req.filter_expression()
                        == Some("contains(account_title_ids, :account_title_ids) AND contains(partner_ids, :partner_ids)")
                    && req.expression_attribute_values()
                        == Some(&Item::from([
                            (":tenant_id".to_owned(), s(TENANT_A)),
                            (":from".to_owned(), s("2026-01-01")),
                            (":through".to_owned(), s("2026-01-31$")),
                            (":account_title_ids".to_owned(), s("expense_u")),
                            (":partner_ids".to_owned(), s("p-1")),
                        ]))
                    && req.exclusive_start_key()
                        == Some(&Item::from([
                            ("tenant_id".to_owned(), s(TENANT_A)),
                            ("sk".to_owned(), s("TX#00000000-0000-4000-8000-000000000001")),
                            (
                                "live_date_id".to_owned(),
                                s("2026-01-10#00000000-0000-4000-8000-000000000001"),
                            ),
                        ]))
                    && req.limit() == Some(3)
            })
            .then_output(move || QueryOutput::builder().set_items(Some(items.clone())).build())])
        .await;
        let query = TransactionQuery {
            from: Some(date(1, 1)),
            to: Some(date(1, 31)),
            account_title_id: Some(own()),
            partner_id: Some(PartnerId::new("p-1").unwrap()),
            tag_id: None,
            after: Some(Position {
                date: date(1, 10),
                id: transaction_id(1),
            }),
            limit: 2,
        };

        let page = books.live_transactions(&query).await.unwrap();

        assert_eq!(
            page.transactions,
            [recorded(2, date(1, 15)), recorded(3, date(1, 20))].map(LiveTransaction::User)
        );
        assert_eq!(
            page.next,
            Some(Position {
                date: date(1, 20),
                id: transaction_id(3)
            })
        );
    }

    #[tokio::test]
    async fn follows_the_index_across_pages_and_ends_where_it_ends() {
        let first = vec![indexed(1, date(3, 1)).await];
        let last = vec![indexed(2, date(3, 2)).await];
        let page_end = key("TX#00000000-0000-4000-8000-000000000001");
        let resume = page_end.clone();
        let books = books(&[
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.key_condition_expression()
                        == Some("tenant_id = :tenant_id AND live_date_id <= :through")
                        && req.filter_expression().is_none()
                        && req.exclusive_start_key().is_none()
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(first.clone()))
                        .set_last_evaluated_key(Some(page_end.clone()))
                        .build()
                }),
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(move |req| req.exclusive_start_key() == Some(&resume))
                .then_output(move || QueryOutput::builder().set_items(Some(last.clone())).build()),
        ])
        .await;
        let query = TransactionQuery {
            from: None,
            to: Some(date(3, 31)),
            account_title_id: None,
            partner_id: None,
            tag_id: None,
            after: None,
            limit: 50,
        };

        let page = books.live_transactions(&query).await.unwrap();

        assert_eq!(
            page.transactions,
            [recorded(1, date(3, 1)), recorded(2, date(3, 2))].map(LiveTransaction::User)
        );
        assert_eq!(page.next, None);
    }

    fn summary_item(sk: &str, attributes: &[(&str, i64)]) -> Item {
        let mut item = key(sk);
        item.extend(
            attributes
                .iter()
                .map(|&(name, yen)| (name.to_owned(), n(yen))),
        );
        item
    }

    #[tokio::test]
    async fn reads_every_monthly_summary_across_pages_without_totals_left_at_zero() {
        let first = vec![summary_item(
            "MS#2025-12",
            &[
                ("debit#asset_cash", 1_000),
                ("credit#expense_u", 1_000),
                ("debit#expense_x", 0),
                ("credit#expense_x", 0),
            ],
        )];
        let last = vec![summary_item(
            "MS#2026-01",
            &[("credit#asset_cash", 300), ("version", 7)],
        )];
        let page_end = key("MS#2025-12");
        let resume = page_end.clone();
        let query = |start: Option<Item>| {
            mock!(aws_sdk_dynamodb::Client::query).match_requests(move |req| {
                req.key_condition_expression()
                    == Some("tenant_id = :tenant_id AND begins_with(sk, :prefix)")
                    && req.expression_attribute_values()
                        == Some(&Item::from([
                            (":tenant_id".to_owned(), s(TENANT_A)),
                            (":prefix".to_owned(), s("MS#")),
                        ]))
                    && req.consistent_read() == Some(true)
                    && req.exclusive_start_key() == start.as_ref()
            })
        };
        let books = books(&[
            &query(None).then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(first.clone()))
                    .set_last_evaluated_key(Some(page_end.clone()))
                    .build()
            }),
            &query(Some(resume))
                .then_output(move || QueryOutput::builder().set_items(Some(last.clone())).build()),
        ])
        .await;
        let totals = |id: AccountTitleId, debit, credit| (id, SideTotals { debit, credit });

        assert_eq!(
            books.monthly_summaries().await,
            Ok(vec![
                MonthlySummary {
                    month: Month::of(NaiveDate::from_ymd_opt(2025, 12, 1).unwrap()),
                    version: ConcurrencyVersion::UNVERSIONED,
                    totals: AccountTitleTotals::from([
                        totals(cash(), 1_000, 0),
                        totals(own(), 0, 1_000),
                    ]),
                },
                MonthlySummary {
                    month: Month::of(date(1, 1)),
                    version: ConcurrencyVersion::new(7),
                    totals: AccountTitleTotals::from([totals(cash(), 0, 300)]),
                },
            ])
        );
    }

    #[test]
    fn refuses_a_summary_attribute_that_names_no_account_title_or_side() {
        for name in ["debit#cash", "total#asset_cash"] {
            let item = summary_item("MS#2026-01", &[(name, 1)]);
            assert!(summary(&item).is_err(), "{name}");
        }
    }
}
