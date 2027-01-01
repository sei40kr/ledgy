use std::collections::{BTreeMap, BTreeSet};

use domain::account_title::{AccountTitle, Expense};
use domain::fiscal_year::OpenFiscalYear;
use domain::household_apportionment::{
    HouseholdApportionmentEntryError, household_apportionment_entry,
};
use domain::ids::{AccountTitleId, FiscalYearId};
use domain::money::MonetaryAmountOutOfRangeError;
use domain::monthly_summary::{AccountTitleTotals, Month, summary_deltas};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::SystemTransactionSource;

use crate::ports::{Books, ConcurrencyVersion, HouseholdApportionmentEntry, StorageError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HouseholdApportionmentNotBookableError {
    pub year: FiscalYearId,
    pub error: MonetaryAmountOutOfRangeError,
}

pub(crate) enum EntryError {
    NotBookable(HouseholdApportionmentNotBookableError),
    Storage(StorageError),
}

pub(crate) fn splits_any(
    year: &OpenFiscalYear,
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> bool {
    let split: BTreeSet<_> = year
        .household_apportionments()
        .iter()
        .filter(|apportionment| apportionment.has_household_part())
        .map(|apportionment| AccountTitleId::Expense(apportionment.expense_id().clone()))
        .collect();
    deltas
        .iter()
        .filter(|(month, _)| month.fiscal_year() == year.id())
        .any(|(_, totals)| totals.keys().any(|id| split.contains(id)))
}

pub(crate) async fn entry<B: Books>(
    books: &B,
    year: &OpenFiscalYear,
    deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> Result<HouseholdApportionmentEntry, EntryError> {
    let id = year.id();
    let source = SystemTransactionSource::HouseholdApportionment;
    let read = books
        .system_transaction(id, &source)
        .await
        .map_err(EntryError::Storage)?;
    let summaries = books
        .monthly_summaries()
        .await
        .map_err(EntryError::Storage)?;
    let own = books
        .account_titles_including_deleted()
        .await
        .map_err(EntryError::Storage)?;
    let expenses: Vec<Expense> = standard_account_titles()
        .into_iter()
        .chain(own.into_iter().map(|own| own.value))
        .filter_map(|title| match title {
            AccountTitle::Expense(expense) => Some(expense),
            _ => None,
        })
        .collect();
    let without_read = summary_deltas(read.value.as_ref(), None);
    let totals = summaries
        .iter()
        .map(|summary| (summary.value.month, &summary.value.totals))
        .chain(deltas.iter().map(|(month, totals)| (*month, totals)))
        .chain(without_read.iter().map(|(month, totals)| (*month, totals)));
    let content =
        household_apportionment_entry(year, &expenses, totals).map_err(|error| match error {
            HouseholdApportionmentEntryError::AmountOutOfRange(error) => {
                EntryError::NotBookable(HouseholdApportionmentNotBookableError { year: id, error })
            }
            HouseholdApportionmentEntryError::UnknownExpense { id } => {
                let message = format!("a household apportionment names no account title: {id}");
                EntryError::Storage(StorageError { message })
            }
        })?;
    let mut summary_versions: BTreeMap<_, _> = Month::all_of(id)
        .map(|month| (month, ConcurrencyVersion::UNVERSIONED))
        .collect();
    for summary in &summaries {
        if let Some(version) = summary_versions.get_mut(&summary.value.month) {
            *version = summary.version;
        }
    }
    Ok(HouseholdApportionmentEntry {
        year: id,
        read,
        content,
        summary_versions,
    })
}
