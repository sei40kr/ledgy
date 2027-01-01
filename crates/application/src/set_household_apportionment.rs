use std::collections::BTreeMap;

use chrono::NaiveDate;
use domain::account_title::AccountTitle;
use domain::business_share::BusinessShare;
use domain::fiscal_year::FiscalYearClosedError;
use domain::household_apportionment::{HouseholdApportionment, HouseholdApportionmentError};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId, TenantId};
use domain::monthly_summary::{Month, MonthlySummary, SideTotals};
use domain::standard_account_titles::standard_account_titles;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::household_apportionment::{
    BookingError, HouseholdApportionmentNotBookableError, retry_conflicts, transaction_content,
};
use crate::ports::{
    Books, ConflictError, HouseholdApportionmentWrite, Ledger, MonthlyTotalsRead, StorageError,
    WriteError,
};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetHouseholdApportionmentError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    FiscalYearClosed(FiscalYearClosedError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    Invalid(HouseholdApportionmentError),
    NotBookable(HouseholdApportionmentNotBookableError),
    Conflict(ConflictError),
    Storage(StorageError),
}

use SetHouseholdApportionmentError as E;

/// Sets the business share of expense `id` in the household apportionment of
/// open fiscal year `year`, and keeps the year's system transaction to it.
pub async fn set_household_apportionment<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    id: &ExpenseAccountTitleId,
    share: BusinessShare,
) -> Result<HouseholdApportionment, SetHouseholdApportionmentError> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    retry_conflicts(
        |error| matches!(error, E::Conflict(_)),
        || set(&books, year, id, share),
    )
    .await
}

async fn set<B: Books>(
    books: &B,
    year: FiscalYearId,
    id: &ExpenseAccountTitleId,
    share: BusinessShare,
) -> Result<HouseholdApportionment, E> {
    let year = books
        .fiscal_year(year)
        .await
        .map_err(E::Storage)?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))?
        .into_open()
        .map_err(E::FiscalYearClosed)?;
    let own = books.account_titles().await.map_err(E::Storage)?;
    let expense = standard_account_titles()
        .into_iter()
        .chain(own)
        .find_map(|title| match title {
            AccountTitle::Expense(expense) if expense.id() == id => Some(expense),
            _ => None,
        })
        .ok_or_else(|| {
            let id = AccountTitleId::Expense(id.clone());
            E::AccountTitleNotFound(AccountTitleNotFoundError { id })
        })?;
    let read = books
        .household_apportionment(year.id())
        .await
        .map_err(E::Storage)?;
    let apportionment = read
        .household_apportionment
        .with(&expense, share)
        .map_err(E::Invalid)?;
    let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
    let nothing = BTreeMap::new();
    let content = transaction_content(books, &apportionment, &summaries, &nothing)
        .await
        .map_err(|error| match error {
            BookingError::NotBookable(error) => E::NotBookable(error),
            BookingError::Storage(error) => E::Storage(error),
        })?;
    let write = HouseholdApportionmentWrite {
        based_on_version: read.version,
        household_apportionment: apportionment.clone(),
        expense_totals: expense_totals(year.id(), id, &summaries),
        content,
        year,
    };
    books
        .write_household_apportionment(&write)
        .await
        .map_err(|error| match error {
            WriteError::Storage(error) => E::Storage(error),
            _ => E::Conflict(ConflictError),
        })?;
    Ok(apportionment)
}

fn expense_totals(
    year: FiscalYearId,
    id: &ExpenseAccountTitleId,
    summaries: &[MonthlySummary],
) -> MonthlyTotalsRead {
    let account_title_id = AccountTitleId::Expense(id.clone());
    let totals = (1..=12)
        .map(|month| {
            let month = NaiveDate::from_ymd_opt(year.year(), month, 1)
                .map(Month::of)
                .expect("a fiscal year is in chrono's range");
            let summary = summaries.iter().find(|summary| summary.month == month);
            let totals: Option<&SideTotals> =
                summary.and_then(|summary| summary.totals.get(&account_title_id));
            (month, totals.copied().unwrap_or_default())
        })
        .collect();
    MonthlyTotalsRead {
        account_title_id,
        totals,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use domain::account_title::PurchaseTaxCategory;
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear, OpenFiscalYear};
    use domain::ids::{AccountTitleIdSuffix, RevisionNumber, UserId};
    use domain::transaction::{SystemTransactionSource, TransactionContent};

    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::record_transaction::ContentInput;
    use crate::record_transaction::tests::{
        add_books, alice, at, day, id_of, input, journal, ledger, record_as, supplies,
        transaction_id,
    };

    pub(crate) fn expense_id(name: &str) -> ExpenseAccountTitleId {
        as_expense(id_of(name))
    }

    fn as_expense(id: AccountTitleId) -> ExpenseAccountTitleId {
        let AccountTitleId::Expense(id) = id else {
            unreachable!("{id} is no expense")
        };
        id
    }

    pub(crate) async fn set_share(
        ledger: &InMemoryLedger,
        id: &ExpenseAccountTitleId,
        percent: u64,
    ) -> Result<HouseholdApportionment, SetHouseholdApportionmentError> {
        let year = FiscalYearId::new(2026);
        let share = BusinessShare::new(percent).unwrap();
        set_household_apportionment(ledger, &alice(), &tenant(TENANT_A), year, id, share).await
    }

    fn rent(month: u32, amount: i64) -> ContentInput {
        rent_on(day(2026, month, 25), amount)
    }

    fn rent_on(date: NaiveDate, amount: i64) -> ContentInput {
        input(
            date,
            vec![journal(id_of("地代家賃"), id_of("現金"), amount)],
        )
    }

    pub(crate) async fn pay_rent(ledger: &InMemoryLedger, n: u8, month: u32, amount: i64) {
        record_as(ledger, transaction_id(n), rent(month, amount))
            .await
            .unwrap();
    }

    async fn update(ledger: &InMemoryLedger, n: u8, to: ContentInput) {
        let (id, base) = (transaction_id(n), RevisionNumber::FIRST);
        update_transaction(ledger, &alice(), &tenant(TENANT_A), id, base, to, at(2))
            .await
            .unwrap();
    }

    async fn delete(ledger: &InMemoryLedger, n: u8) {
        let (id, base) = (transaction_id(n), RevisionNumber::FIRST);
        delete_transaction(ledger, &alice(), &tenant(TENANT_A), id, base, at(2))
            .await
            .unwrap();
    }

    async fn booked(ledger: &InMemoryLedger, year: i32) -> Option<TransactionContent> {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let source = SystemTransactionSource::HouseholdApportionment;
        books
            .system_transaction(FiscalYearId::new(year), &source)
            .await
            .unwrap()
    }

    /// What the system transaction of `year` moves to 事業主貸 from each account title.
    async fn household(ledger: &InMemoryLedger, year: i32) -> Vec<(AccountTitleId, i64)> {
        let Some(content) = booked(ledger, year).await else {
            return Vec::new();
        };
        let lines = content.lines().iter().map(|line| {
            let credit = line.sides.credit().unwrap();
            (credit.account_title_id(), credit.amount().value())
        });
        lines.collect()
    }

    fn rent_only(amount: i64) -> Vec<(AccountTitleId, i64)> {
        vec![(id_of("地代家賃"), amount)]
    }

    fn put_year(ledger: &InMemoryLedger, year: i32) {
        let year =
            OpenFiscalYear::new(FiscalYearId::new(year), ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&tenant(TENANT_A), year.into());
    }

    pub(crate) fn close_2026(ledger: &InMemoryLedger) {
        let year =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        let closed: FiscalYear = year.close(UserId::new("bob").unwrap(), at(5)).into();
        ledger.put_fiscal_year(&tenant(TENANT_A), closed);
    }

    #[tokio::test]
    async fn rebooks_the_transaction_as_the_share_changes() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;

        let split = set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        let id = expense_id("地代家賃");
        assert_eq!(split.business_shares()[&id].percent(), 60);
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));

        set_share(&ledger, &expense_id("地代家賃"), 30)
            .await
            .unwrap();
        assert_eq!(household(&ledger, 2026).await, rent_only(7_000));
        let december = Month::of(day(2026, 12, 1));
        let totals = ledger.monthly_summary(&tenant(TENANT_A), december);
        assert_eq!(totals[&id_of("地代家賃")].credit, 7_000);
        assert_eq!(totals[&id_of("事業主貸")].debit, 7_000);

        set_share(&ledger, &expense_id("地代家賃"), 100)
            .await
            .unwrap();
        assert_eq!(booked(&ledger, 2026).await, None);
    }

    #[tokio::test]
    async fn follows_every_recording_correction_and_deletion_of_an_expense_split() {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        assert_eq!(booked(&ledger, 2026).await, None);

        pay_rent(&ledger, 1, 1, 10_000).await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
        pay_rent(&ledger, 2, 12, 5_000).await;
        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
        update(&ledger, 1, rent(3, 20_000)).await;
        assert_eq!(household(&ledger, 2026).await, rent_only(10_000));
        update(&ledger, 2, supplies(day(2026, 12, 25), 5_000)).await;
        assert_eq!(household(&ledger, 2026).await, rent_only(8_000));
        let (id, base) = (transaction_id(1), RevisionNumber::FIRST.next());
        delete_transaction(&ledger, &alice(), &tenant(TENANT_A), id, base, at(3))
            .await
            .unwrap();
        assert_eq!(booked(&ledger, 2026).await, None);
    }

    #[tokio::test]
    async fn splits_each_year_by_its_own_shares_when_a_transaction_moves_between_them() {
        let ledger = ledger();
        put_year(&ledger, 2025);
        let id = expense_id("地代家賃");
        set_share(&ledger, &id, 60).await.unwrap();
        let (year, share) = (FiscalYearId::new(2025), BusinessShare::new(10).unwrap());
        set_household_apportionment(&ledger, &alice(), &tenant(TENANT_A), year, &id, share)
            .await
            .unwrap();
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, rent_on(day(2025, 12, 25), 10_000)).await;

        assert_eq!(household(&ledger, 2026).await, []);
        assert_eq!(household(&ledger, 2025).await, rent_only(9_000));
    }

    #[tokio::test]
    async fn lets_an_own_expense_go_once_its_last_transaction_is_deleted() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        set_share(&ledger, &as_expense(books.clone()), 50)
            .await
            .unwrap();
        let paid = input(
            day(2026, 2, 1),
            vec![journal(books.clone(), id_of("現金"), 901)],
        );
        record_as(&ledger, transaction_id(1), paid).await.unwrap();

        let content = booked(&ledger, 2026).await.unwrap();
        let credit = content.lines()[0].sides.credit().unwrap();
        assert_eq!(credit.amount().value(), 450);
        assert_eq!(credit.tax_category(), PurchaseTaxCategory::Taxable10.into());
        delete(&ledger, 1).await;
        let deleted = delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books).await;
        assert!(deleted.is_ok(), "{deleted:?}");

        let after = set_share(&ledger, &expense_id("地代家賃"), 60).await;
        assert!(after.is_ok(), "{after:?}");
    }

    #[tokio::test]
    async fn counts_a_recording_that_read_the_shares_before_they_were_set() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        let other = ledger.clone();
        ledger.before_next_write(async move {
            set_share(&other, &expense_id("地代家賃"), 60)
                .await
                .unwrap();
        });

        pay_rent(&ledger, 2, 2, 5_000).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
    }

    #[tokio::test]
    async fn counts_a_transaction_recorded_while_the_share_was_being_set() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 2, 2, 5_000).await });

        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
    }

    #[tokio::test]
    async fn counts_both_of_two_transactions_recorded_at_once() {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 2, 2, 5_000).await });

        pay_rent(&ledger, 1, 1, 10_000).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
    }

    #[tokio::test]
    async fn refuses_to_change_a_share_of_a_closed_year() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        close_2026(&ledger);

        let refused = set_share(&ledger, &expense_id("地代家賃"), 50).await;

        assert!(
            matches!(refused, Err(E::FiscalYearClosed(_))),
            "{refused:?}"
        );
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn refuses_a_missing_year_an_unknown_expense_and_depreciation() {
        let ledger = ledger();
        let unknown = ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own-9").unwrap());
        let (year, share) = (FiscalYearId::new(2030), BusinessShare::new(50).unwrap());
        let rent = expense_id("地代家賃");

        let no_year =
            set_household_apportionment(&ledger, &alice(), &tenant(TENANT_A), year, &rent, share)
                .await;
        let no_title = set_share(&ledger, &unknown, 50).await;
        let depreciation = set_share(&ledger, &expense_id("減価償却費"), 50).await;

        assert_eq!(
            no_year,
            Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))
        );
        assert_eq!(
            no_title,
            Err(E::AccountTitleNotFound(AccountTitleNotFoundError {
                id: AccountTitleId::Expense(unknown)
            }))
        );
        assert!(
            matches!(
                depreciation,
                Err(E::Invalid(
                    HouseholdApportionmentError::DepreciationExpense { .. }
                ))
            ),
            "{depreciation:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_id, year) = (tenant(TENANT_B), FiscalYearId::new(2026));
        let share = BusinessShare::new(50).unwrap();

        let refused = set_household_apportionment(
            &ledger,
            &alice(),
            &tenant_id,
            year,
            &expense_id("地代家賃"),
            share,
        )
        .await;

        assert_eq!(refused, Err(E::NotAMember(NotAMemberError { tenant_id })));
        assert!(ledger.opened().is_empty());
    }
}
