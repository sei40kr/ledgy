use std::collections::BTreeMap;

use domain::account_title::{AccountTitle, Expense};
use domain::fiscal_year::OpenFiscalYear;
use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};
use domain::money::MonetaryAmountOutOfRangeError;
use domain::monthly_summary::{AccountTitleTotals, Month, MonthlySummary, summary_deltas};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::{SystemTransactionSource, TransactionContent};

use crate::ports::{Books, HouseholdApportionmentEffect, StorageError};
use crate::record_transaction::WriteTransactionError;

/// The household part of an expense is more yen than a line holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HouseholdApportionmentNotBookableError {
    pub year: FiscalYearId,
    pub error: MonetaryAmountOutOfRangeError,
}

pub(crate) enum BookingError {
    NotBookable(HouseholdApportionmentNotBookableError),
    Storage(StorageError),
}

/// Concurrent writes to the expenses a fiscal year splits all race for its one
/// system transaction, so several may lose in a row.
const MAX_ATTEMPTS: usize = 5;

pub(crate) async fn retry_conflicts<T, E, F: Future<Output = Result<T, E>>>(
    is_conflict: impl Fn(&E) -> bool,
    mut attempt: impl FnMut() -> F,
) -> Result<T, E> {
    for _ in 1..MAX_ATTEMPTS {
        match attempt().await {
            Err(error) if is_conflict(&error) => {}
            result => return result,
        }
    }
    attempt().await
}

/// The content the system transaction of `apportionment` gets, as `summaries`
/// stand once `deltas` are added. What it booked itself is left out.
pub(crate) async fn transaction_content<B: Books>(
    books: &B,
    apportionment: &HouseholdApportionment,
    summaries: &[MonthlySummary],
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<Option<TransactionContent>, BookingError> {
    let year = apportionment.year();
    let source = SystemTransactionSource::HouseholdApportionment;
    let booked = books
        .system_transaction(year, &source)
        .await
        .map_err(BookingError::Storage)?;
    let own = books
        .account_titles_including_deleted()
        .await
        .map_err(BookingError::Storage)?;
    let expenses: Vec<Expense> = standard_account_titles()
        .into_iter()
        .chain(own.into_iter().map(|own| own.value))
        .filter_map(|title| match title {
            AccountTitle::Expense(expense) => Some(expense),
            _ => None,
        })
        .collect();
    for id in apportionment.business_shares().keys() {
        if !expenses.iter().any(|expense| expense.id() == id) {
            let message = format!("the household apportionment names no account title {id}");
            return Err(BookingError::Storage(StorageError { message }));
        }
    }
    let unbooked = summary_deltas(booked.as_ref(), None);
    let totals = summaries
        .iter()
        .map(|summary| (summary.month, &summary.totals))
        .chain(deltas.iter().map(|(month, totals)| (*month, totals)))
        .chain(unbooked.iter().map(|(month, totals)| (*month, totals)));
    apportionment
        .transaction_content(&expenses, totals)
        .map_err(|error| {
            BookingError::NotBookable(HouseholdApportionmentNotBookableError { year, error })
        })
}

/// What a transaction write that adds `deltas` does to the household
/// apportionment of each of `years`. A year none of whose expenses it touches
/// is absent.
pub(crate) async fn effects<B: Books>(
    books: &B,
    years: &[OpenFiscalYear],
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<Vec<HouseholdApportionmentEffect>, WriteTransactionError> {
    use WriteTransactionError as E;
    let mut effects = Vec::new();
    for year in years {
        let expenses = touched_expenses(year.id(), deltas);
        if expenses.is_empty() {
            continue;
        }
        // The version first: a write landing before the rest is read then
        // makes this one a conflict instead of going unseen.
        let read = books
            .household_apportionment(year.id())
            .await
            .map_err(E::Storage)?;
        let apportionment = &read.household_apportionment;
        if !expenses.iter().any(|id| apportionment.splits(id)) {
            effects.push(HouseholdApportionmentEffect::Unaffected { read });
            continue;
        }
        let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
        let content = transaction_content(books, apportionment, &summaries, deltas)
            .await
            .map_err(|error| match error {
                BookingError::NotBookable(error) => E::HouseholdApportionmentNotBookable(error),
                BookingError::Storage(error) => E::Storage(error),
            })?;
        effects.push(HouseholdApportionmentEffect::Rebooked { read, content });
    }
    Ok(effects)
}

/// Moving an amount between months leaves the year's balance as it is, but it
/// counts: another write may read the one month before the move and the other
/// after it.
fn touched_expenses(
    year: FiscalYearId,
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Vec<&ExpenseAccountTitleId> {
    deltas
        .iter()
        .filter(|(month, _)| month.fiscal_year() == year)
        .flat_map(|(_, totals)| totals.keys())
        .filter_map(|id| match id {
            AccountTitleId::Expense(id) => Some(id),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    async fn attempts(results: &[Result<(), &'static str>]) -> (usize, Result<(), &'static str>) {
        let made = Cell::new(0);
        let result = retry_conflicts(
            |error| *error == "conflict",
            || async {
                made.set(made.get() + 1);
                results[(made.get() - 1).min(results.len() - 1)]
            },
        )
        .await;
        (made.get(), result)
    }

    #[tokio::test]
    async fn retries_conflicts_alone_and_gives_up_in_the_end() {
        let conflict = Err("conflict");

        assert_eq!(attempts(&[conflict, conflict, Ok(())]).await, (3, Ok(())));
        assert_eq!(
            attempts(&[conflict, Err("closed")]).await,
            (2, Err("closed"))
        );
        assert_eq!(attempts(&[conflict]).await, (MAX_ATTEMPTS, conflict));
    }
}
