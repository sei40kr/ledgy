use std::collections::BTreeMap;

use domain::account_title::{AccountTitle, Expense};
use domain::fiscal_year::OpenFiscalYear;
use domain::household_apportionment::{
    HouseholdApportionmentTransactionError, HouseholdPartOutOfRangeError,
    household_apportionment_transaction,
};
use domain::ids::AccountTitleId;
use domain::monthly_summary::{AccountTitleTotals, Month, MonthlySummary};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::SystemTransactionSource;

use crate::ports::{Books, StorageError, SystemTransactionWrite};

pub(crate) enum HouseholdApportionmentWriteError {
    HouseholdPartOutOfRange(HouseholdPartOutOfRangeError),
    Storage(StorageError),
}

pub(crate) async fn household_apportionment_write<B: Books>(
    books: &B,
    year: &OpenFiscalYear,
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<SystemTransactionWrite, HouseholdApportionmentWriteError> {
    use HouseholdApportionmentWriteError as E;
    let source = SystemTransactionSource::HouseholdApportionment;
    let read = books
        .system_transaction(year.id(), &source)
        .await
        .map_err(E::Storage)?;
    let stored = books.monthly_summaries().await.map_err(E::Storage)?;
    let summaries: Vec<MonthlySummary> = year
        .period()
        .months()
        .map(|month| {
            let summary = stored.iter().find(|summary| summary.month == month);
            summary
                .cloned()
                .unwrap_or_else(|| MonthlySummary::empty(month))
        })
        .collect();
    let own = books
        .account_titles_including_deleted()
        .await
        .map_err(E::Storage)?;
    let expenses: Vec<Expense> = standard_account_titles()
        .into_iter()
        .chain(own.into_iter().map(|own| own.value))
        .filter_map(|title| match title {
            AccountTitle::Expense(expense) => Some(expense),
            _ => None,
        })
        .collect();
    let previous = read.as_ref().map(|read| &read.content);
    let content =
        household_apportionment_transaction(year, &expenses, &summaries, deltas, previous)
            .map_err(|error| match error {
                HouseholdApportionmentTransactionError::HouseholdPartOutOfRange(error) => {
                    E::HouseholdPartOutOfRange(error)
                }
                HouseholdApportionmentTransactionError::UnknownExpense { account_title_id } => {
                    let id = AccountTitleId::Expense(account_title_id);
                    let message = format!("a household apportionment names no account title: {id}");
                    E::Storage(StorageError { message })
                }
            })?;
    Ok(SystemTransactionWrite {
        source,
        year: year.id().clone(),
        read,
        summaries,
        content,
    })
}
