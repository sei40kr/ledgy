use std::collections::BTreeMap;

use domain::account_title::AccountTitle;
use domain::business_share::BusinessShare;
use domain::fiscal_year::{
    FiscalYear, FiscalYearClosedError, HouseholdApportionmentNotFoundError, OpenFiscalYear,
    TooManyHouseholdApportionmentsError,
};
use domain::household_apportionment::{HouseholdApportionment, HouseholdApportionmentError};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::household_apportionment::{EntryError, HouseholdApportionmentNotBookableError, entry};
use crate::ports::{Books, ConflictError, Ledger, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};
use crate::retry::retry_conflicts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeHouseholdApportionmentError<R> {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    FiscalYearClosed(FiscalYearClosedError),
    Refused(R),
    NotBookable(HouseholdApportionmentNotBookableError),
    Conflict(ConflictError),
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetHouseholdApportionmentError {
    AccountTitleNotFound(AccountTitleNotFoundError),
    Invalid(HouseholdApportionmentError),
    TooMany(TooManyHouseholdApportionmentsError),
}

use ChangeHouseholdApportionmentError as E;

pub async fn set_household_apportionment<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    expense_id: &ExpenseAccountTitleId,
    business_share: BusinessShare,
) -> Result<HouseholdApportionment, E<SetHouseholdApportionmentError>> {
    use SetHouseholdApportionmentError as Refusal;
    let books = open(ledger, principal, tenant_id).await?;
    retry_conflicts(is_conflict, || async {
        let mut year = open_year(&books, year).await?;
        let own = books.account_titles().await.map_err(E::Storage)?;
        let expense = standard_account_titles()
            .into_iter()
            .chain(own)
            .find_map(|title| match title {
                AccountTitle::Expense(expense) if expense.id() == expense_id => Some(expense),
                _ => None,
            })
            .ok_or_else(|| {
                let id = AccountTitleId::Expense(expense_id.clone());
                E::Refused(Refusal::AccountTitleNotFound(AccountTitleNotFoundError {
                    id,
                }))
            })?;
        let apportionment = HouseholdApportionment::new(&expense, business_share)
            .map_err(|error| E::Refused(Refusal::Invalid(error)))?;
        year.set_household_apportionment(apportionment.clone())
            .map_err(|error| E::Refused(Refusal::TooMany(error)))?;
        save(&books, year).await?;
        Ok(apportionment)
    })
    .await
}

pub async fn delete_household_apportionment<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    expense_id: &ExpenseAccountTitleId,
) -> Result<(), E<HouseholdApportionmentNotFoundError>> {
    let books = open(ledger, principal, tenant_id).await?;
    retry_conflicts(is_conflict, || async {
        let mut year = open_year(&books, year).await?;
        year.delete_household_apportionment(expense_id)
            .map_err(E::Refused)?;
        save(&books, year).await
    })
    .await
}

fn is_conflict<R>(error: &E<R>) -> bool {
    matches!(error, E::Conflict(_))
}

async fn open<L: Ledger, R>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<L::Books, E<R>> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    ledger.open(&access).await.map_err(E::Storage)
}

async fn open_year<B: Books, R>(books: &B, id: FiscalYearId) -> Result<OpenFiscalYear, E<R>> {
    let year = books.fiscal_year(id).await.map_err(E::Storage)?;
    year.ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id }))?
        .into_open()
        .map_err(E::FiscalYearClosed)
}

async fn save<B: Books, R>(books: &B, year: OpenFiscalYear) -> Result<(), E<R>> {
    let entry = entry(books, &year, &BTreeMap::new())
        .await
        .map_err(|error| match error {
            EntryError::NotBookable(error) => E::NotBookable(error),
            EntryError::Storage(error) => E::Storage(error),
        })?;
    books
        .update_household_apportionment(&FiscalYear::from(year), &entry)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => E::Conflict(ConflictError),
            UpdateError::Storage(error) => E::Storage(error),
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::NaiveDate;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::{AccountTitleIdSuffix, RevisionNumber};
    use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals};
    use domain::transaction::{SystemTransactionSource, TransactionContent};

    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::change_fiscal_year::close_fiscal_year;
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
    ) -> Result<HouseholdApportionment, E<SetHouseholdApportionmentError>> {
        let year = FiscalYearId::new(2026);
        let share = BusinessShare::new(percent).unwrap();
        set_household_apportionment(ledger, &alice(), &tenant(TENANT_A), year, id, share).await
    }

    async fn delete_apportionment(
        ledger: &InMemoryLedger,
        id: &ExpenseAccountTitleId,
    ) -> Result<(), E<HouseholdApportionmentNotFoundError>> {
        let year = FiscalYearId::new(2026);
        delete_household_apportionment(ledger, &alice(), &tenant(TENANT_A), year, id).await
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
            .map(|booked| booked.content)
    }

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

    pub(crate) async fn close_2026(ledger: &InMemoryLedger) {
        let year = FiscalYearId::new(2026);
        close_fiscal_year(ledger, &alice(), &tenant(TENANT_A), year, at(5))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn returns_the_one_it_set() {
        let rent = expense_id("地代家賃");

        let set = set_share(&ledger(), &rent, 60).await.unwrap();

        assert_eq!(set.expense_id(), &rent);
        assert_eq!(set.business_share().percent(), 60);
    }

    #[tokio::test]
    async fn moves_the_household_part_to_drawings_in_december() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;

        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        let december = Month::of(day(2026, 12, 1));
        let totals = ledger.monthly_summary(&tenant(TENANT_A), december);
        assert_eq!(totals[&id_of("地代家賃")].credit, 4_000);
        assert_eq!(totals[&id_of("事業主貸")].debit, 4_000);
    }

    #[tokio::test]
    async fn moves_another_part_when_the_share_changes() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        set_share(&ledger, &expense_id("地代家賃"), 30)
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(7_000));
    }

    #[tokio::test]
    async fn moves_nothing_once_the_last_one_is_deleted() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        delete_apportionment(&ledger, &expense_id("地代家賃"))
            .await
            .unwrap();

        assert_eq!(booked(&ledger, 2026).await, None);
    }

    async fn ledger_apportioning_rent_and_supplies() -> InMemoryLedger {
        let ledger = ledger();
        for name in ["地代家賃", "消耗品費"] {
            set_share(&ledger, &expense_id(name), 60).await.unwrap();
        }
        let bought = supplies(day(2026, 1, 15), 1_000);
        record_as(&ledger, transaction_id(9), bought).await.unwrap();
        ledger
    }

    #[tokio::test]
    async fn still_moves_the_other_expenses_when_one_is_deleted() {
        let ledger = ledger_apportioning_rent_and_supplies().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        delete_apportionment(&ledger, &expense_id("消耗品費"))
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn deletes_one_of_an_own_expense_deleted_before_it() {
        let (ledger, books) = ledger_apportioning_books().await;
        delete(&ledger, 1).await;
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books.clone())
            .await
            .unwrap();

        assert_eq!(
            delete_apportionment(&ledger, &as_expense(books)).await,
            Ok(())
        );
    }

    async fn ledger_apportioning_rent() -> InMemoryLedger {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        ledger
    }

    #[tokio::test]
    async fn follows_each_recording_of_an_apportioned_expense() {
        let ledger = ledger_apportioning_rent().await;

        pay_rent(&ledger, 1, 1, 10_000).await;
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
        pay_rent(&ledger, 2, 12, 5_000).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
    }

    #[tokio::test]
    async fn counts_a_recording_sent_twice_once() {
        let ledger = ledger_apportioning_rent().await;

        pay_rent(&ledger, 1, 1, 10_000).await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn follows_a_corrected_amount_of_an_apportioned_expense() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, rent(3, 20_000)).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(8_000));
    }

    #[tokio::test]
    async fn follows_refunds_that_exceed_the_payments() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        let refund = journal(id_of("現金"), id_of("地代家賃"), 15_000);

        record_as(
            &ledger,
            transaction_id(2),
            input(day(2026, 2, 1), vec![refund]),
        )
        .await
        .unwrap();

        let december = Month::of(day(2026, 12, 1));
        let totals = ledger.monthly_summary(&tenant(TENANT_A), december);
        let side = |debit, credit| SideTotals { debit, credit };
        assert_eq!(
            totals,
            AccountTitleTotals::from([
                (id_of("地代家賃"), side(2_000, 0)),
                (id_of("事業主貸"), side(0, 2_000)),
            ])
        );
    }

    #[tokio::test]
    async fn follows_a_correction_to_an_expense_that_is_not_apportioned() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, supplies(day(2026, 1, 25), 10_000)).await;

        assert_eq!(booked(&ledger, 2026).await, None);
    }

    #[tokio::test]
    async fn follows_the_deletion_of_an_apportioned_expense() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        pay_rent(&ledger, 2, 2, 5_000).await;

        delete(&ledger, 1).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(2_000));
    }

    #[tokio::test]
    async fn apportions_each_year_by_its_own_shares_when_a_transaction_moves_between_them() {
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

    async fn ledger_apportioning_books() -> (InMemoryLedger, AccountTitleId) {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        set_share(&ledger, &as_expense(books.clone()), 50)
            .await
            .unwrap();
        let line = journal(books.clone(), id_of("現金"), 1_000);
        let bought = input(day(2026, 2, 1), vec![line]);
        record_as(&ledger, transaction_id(1), bought).await.unwrap();
        (ledger, books)
    }

    #[tokio::test]
    async fn apportions_an_own_expense() {
        let (ledger, books) = ledger_apportioning_books().await;

        assert_eq!(household(&ledger, 2026).await, [(books, 500)]);
    }

    #[tokio::test]
    async fn lets_an_own_expense_go_once_its_last_transaction_is_deleted() {
        let (ledger, books) = ledger_apportioning_books().await;
        delete(&ledger, 1).await;

        let deleted = delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books).await;

        assert!(deleted.is_ok(), "{deleted:?}");
    }

    #[tokio::test]
    async fn sets_another_after_an_own_expense_that_had_one_is_deleted() {
        let (ledger, books) = ledger_apportioning_books().await;
        delete(&ledger, 1).await;
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books)
            .await
            .unwrap();

        let set = set_share(&ledger, &expense_id("地代家賃"), 60).await;

        assert!(set.is_ok(), "{set:?}");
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
    async fn counts_a_transaction_recorded_while_one_was_being_deleted() {
        let ledger = ledger_apportioning_rent_and_supplies().await;
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 1, 1, 10_000).await });

        delete_apportionment(&ledger, &expense_id("消耗品費"))
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn refuses_to_change_a_share_of_a_closed_year() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        close_2026(&ledger).await;

        let refused = set_share(&ledger, &expense_id("地代家賃"), 50).await;

        assert!(
            matches!(refused, Err(E::FiscalYearClosed(_))),
            "{refused:?}"
        );
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn refuses_to_delete_one_of_a_closed_year() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        close_2026(&ledger).await;

        let refused = delete_apportionment(&ledger, &expense_id("地代家賃")).await;

        assert!(
            matches!(refused, Err(E::FiscalYearClosed(_))),
            "{refused:?}"
        );
        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn refuses_to_delete_one_the_year_does_not_have() {
        let expense_id = expense_id("地代家賃");

        let refused = delete_apportionment(&ledger(), &expense_id).await;

        assert_eq!(
            refused,
            Err(E::Refused(HouseholdApportionmentNotFoundError {
                expense_id
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_does_not_have() {
        let (year, share) = (FiscalYearId::new(2030), BusinessShare::new(50).unwrap());
        let rent = expense_id("地代家賃");

        let refused =
            set_household_apportionment(&ledger(), &alice(), &tenant(TENANT_A), year, &rent, share)
                .await;

        assert_eq!(
            refused,
            Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_the_tenant_does_not_have() {
        let unknown = ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own-9").unwrap());

        let refused = set_share(&ledger(), &unknown, 50).await;

        assert_eq!(
            refused,
            Err(E::Refused(
                SetHouseholdApportionmentError::AccountTitleNotFound(AccountTitleNotFoundError {
                    id: AccountTitleId::Expense(unknown)
                })
            ))
        );
    }

    #[tokio::test]
    async fn refuses_depreciation() {
        let id = expense_id("減価償却費");

        let refused = set_share(&ledger(), &id, 50).await;

        assert_eq!(
            refused,
            Err(E::Refused(SetHouseholdApportionmentError::Invalid(
                HouseholdApportionmentError::DepreciationExpense { id }
            )))
        );
    }

    #[tokio::test]
    async fn refuses_a_share_of_100_percent() {
        let id = expense_id("地代家賃");

        let refused = set_share(&ledger(), &id, 100).await;

        assert_eq!(
            refused,
            Err(E::Refused(SetHouseholdApportionmentError::Invalid(
                HouseholdApportionmentError::NoHouseholdPart { id }
            )))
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

    #[tokio::test]
    async fn refuses_to_delete_one_for_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_id, year) = (tenant(TENANT_B), FiscalYearId::new(2026));
        let id = expense_id("地代家賃");

        let refused =
            delete_household_apportionment(&ledger, &alice(), &tenant_id, year, &id).await;

        assert_eq!(refused, Err(E::NotAMember(NotAMemberError { tenant_id })));
        assert!(ledger.opened().is_empty());
    }
}
