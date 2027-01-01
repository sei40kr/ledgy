use std::collections::BTreeMap;

use domain::account_title::{AccountTitle, Expense};
use domain::fiscal_year::OpenFiscalYear;
use domain::household_apportionment::{
    Apportionment, ApportionmentEntryError, BusinessShares, apportion, apportionment_entry,
};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};
use domain::monthly_summary::{AccountTitleTotals, Month, MonthlySummary, summary_deltas};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::{SystemTransactionSource, TransactionContent};

use crate::ports::{
    Books, HouseholdApportionmentEffect, HouseholdApportionmentWrite, StorageError,
};
use crate::record_transaction::WriteTransactionError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HouseholdShareNotBookableError {
    pub year: FiscalYearId,
    pub error: ApportionmentEntryError,
}

/// Concurrent writes to apportioned expenses of one fiscal year all race for
/// its one entry, so several may lose in a row.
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

/// How `year` splits under `shares`, as `summaries` stand once `deltas` are
/// added. What the year's entry itself takes out of an expense is put back.
pub(crate) async fn apportioned<B: Books>(
    books: &B,
    year: FiscalYearId,
    shares: &BusinessShares,
    summaries: &[MonthlySummary],
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<Vec<Apportionment>, StorageError> {
    let source = SystemTransactionSource::HouseholdApportionment;
    let booked = books.system_transaction(year, &source).await?;
    let own = books.account_titles_including_deleted().await?;
    let titles: Vec<Expense> = standard_account_titles()
        .into_iter()
        .chain(own.into_iter().map(|own| own.value))
        .filter_map(|title| match title {
            AccountTitle::Expense(expense) => Some(expense),
            _ => None,
        })
        .collect();
    let expenses = shares
        .iter()
        .map(|(id, share)| {
            let expense = titles.iter().find(|title| title.id() == id);
            let expense = expense.cloned().ok_or_else(|| StorageError {
                message: format!("a business share names no account title {id}"),
            })?;
            Ok((expense, share))
        })
        .collect::<Result<Vec<_>, StorageError>>()?;
    let unbooked = summary_deltas(booked.as_ref(), None);
    let totals = summaries
        .iter()
        .map(|summary| (summary.month, &summary.totals))
        .chain(deltas.iter().map(|(month, totals)| (*month, totals)))
        .chain(unbooked.iter().map(|(month, totals)| (*month, totals)));
    Ok(apportion(year, expenses, totals))
}

pub(crate) fn entry(
    year: FiscalYearId,
    apportionments: &[Apportionment],
) -> Result<Option<TransactionContent>, HouseholdShareNotBookableError> {
    apportionment_entry(year, apportionments)
        .map_err(|error| HouseholdShareNotBookableError { year, error })
}

/// What a transaction write that adds `deltas` does to the apportionment of
/// each of `years`. A year none of whose expenses it touches is absent.
pub(crate) async fn apportionment_writes<B: Books>(
    books: &B,
    years: &[OpenFiscalYear],
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<Vec<HouseholdApportionmentWrite>, WriteTransactionError> {
    use WriteTransactionError as E;
    let mut writes = Vec::new();
    for year in years {
        let year = year.id();
        let expenses = touched_expenses(year, deltas);
        if expenses.is_empty() {
            continue;
        }
        // The version first: a write landing before the rest is read then
        // makes this one a conflict instead of going unseen.
        let read = books
            .household_apportionment(year)
            .await
            .map_err(E::Storage)?;
        let effect = if expenses.iter().any(|id| read.shares.apportions(id)) {
            let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
            let apportionments = apportioned(books, year, &read.shares, &summaries, deltas)
                .await
                .map_err(E::Storage)?;
            let entry = entry(year, &apportionments).map_err(E::HouseholdShareNotBookable)?;
            HouseholdApportionmentEffect::Rebooked(entry)
        } else {
            HouseholdApportionmentEffect::Unaffected
        };
        writes.push(HouseholdApportionmentWrite { year, read, effect });
    }
    Ok(writes)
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
