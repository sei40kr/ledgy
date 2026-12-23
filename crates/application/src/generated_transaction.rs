//! What every transaction the books generate for a fiscal year shares, such
//! as the household transfer and the depreciation entry: a UUID v5 per year
//! and generation, found again by every run, and a write that makes it match
//! the content the run computed (ADR 0006).

use chrono::{DateTime, Utc};
use domain::fiscal_year::OpenFiscalYear;
use domain::ids::{FiscalYearId, TransactionId, UserId};
use domain::transaction::{
    GeneratedContentError, LiveTransaction, Transaction, TransactionContent, TransactionOrigin,
};

use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::names::Names;
use crate::ports::{Books, ConflictError};
use crate::record_transaction::{
    NamedTransaction, TransactionIdTakenError, WriteTransactionError, change, commit,
};

/// Fiscal year `id`, if the tenant has it and it is open.
pub(crate) async fn require_open<B: Books>(
    books: &B,
    id: FiscalYearId,
) -> Result<OpenFiscalYear, WriteTransactionError> {
    use WriteTransactionError as E;
    books
        .fiscal_year(&id)
        .await
        .map_err(E::Storage)?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id }))?
        .into_open()
        .map_err(E::FiscalYearClosed)
}

/// Where a fiscal year's generated transaction stands: live, or not yet
/// created under the ID the next one takes.
pub(crate) enum Slot {
    Live(LiveTransaction),
    Free(TransactionId),
}

impl Slot {
    /// The content the live transaction has now.
    pub(crate) fn content(&self) -> Option<&TransactionContent> {
        match self {
            Self::Live(live) => Some(&live.current.content),
            Self::Free(_) => None,
        }
    }
}

/// The live transaction of `origin` under the IDs `id` gives each generation,
/// else the ID of the first generation that has no transaction: a deleted one
/// stays deleted, so the next takes a new ID. Read it before what the content
/// is computed from, so a write that moves it after this read makes the run's
/// write stale instead of wrong.
pub(crate) async fn slot<B: Books>(
    books: &B,
    origin: TransactionOrigin,
    id: impl Fn(u32) -> TransactionId,
) -> Result<Slot, WriteTransactionError> {
    let mut generation = 0;
    loop {
        let id = id(generation);
        match books
            .transaction(&id)
            .await
            .map_err(WriteTransactionError::Storage)?
        {
            None => return Ok(Slot::Free(id)),
            Some(stored) if stored.origin() != origin => {
                return Err(WriteTransactionError::IdTaken(TransactionIdTakenError {
                    id,
                }));
            }
            Some(Transaction::Live(live)) => return Ok(Slot::Live(live)),
            Some(Transaction::Deleted(_)) => generation += 1,
        }
    }
}

/// Makes the transaction of `origin` in `slot` hold `content` in open fiscal
/// year `year`: creates it, revises it, or deletes it when `content` is
/// `None`. Writes nothing when it already matches, and returns the
/// transaction as left, `None` when there is none.
pub(crate) async fn converge<B: Books>(
    books: &B,
    slot: Slot,
    origin: TransactionOrigin,
    content: Result<Option<TransactionContent>, GeneratedContentError>,
    year: OpenFiscalYear,
    (by, at): (UserId, DateTime<Utc>),
    names: Names,
) -> Result<(Option<Transaction>, Names), WriteTransactionError> {
    use WriteTransactionError as E;
    let content = content.map_err(|error| match error {
        GeneratedContentError::AmountOutOfRange(error) => E::AmountOutOfRange(error),
        GeneratedContentError::Invalid(error) => E::Invalid(error),
    })?;
    let write = match (slot, content) {
        (Slot::Live(live), Some(content)) if live.current.content == content => {
            return Ok((Some(live.into()), names));
        }
        (Slot::Live(live), Some(content)) => {
            change(Some(&live), live.update(content, by, at).into(), vec![year])
        }
        (Slot::Live(live), None) => change(Some(&live), live.delete(by, at).into(), vec![year]),
        (Slot::Free(id), Some(content)) => {
            let created = LiveTransaction {
                origin,
                ..LiveTransaction::create(id, content, by, at)
            };
            change(None, created.into(), vec![year])
        }
        (Slot::Free(_), None) => return Ok((None, names)),
    };
    let NamedTransaction { transaction, names } =
        commit(books, write, names)
            .await
            .map_err(|error| match error {
                // Another run wrote the transaction after this one read it.
                E::IdTaken(_) | E::StaleRevision(_) | E::Deleted(_) => E::Conflict(ConflictError),
                error => error,
            })?;
    Ok((Some(transaction), names))
}
