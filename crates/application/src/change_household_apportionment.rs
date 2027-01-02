use std::collections::BTreeMap;

use domain::account_title::AccountTitle;
use domain::business_share::BusinessShare;
use domain::fiscal_year::{FiscalYearClosedError, OpenFiscalYear};
use domain::household_apportionment::{
    HouseholdApportionment, HouseholdApportionmentError, HouseholdApportionmentNotFoundError,
    HouseholdPartOutOfRangeError, TooManyHouseholdApportionmentsError,
};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::household_apportionment::{
    HouseholdApportionmentWriteError, household_apportionment_write,
};
use crate::ports::{Books, ConflictError, Ledger, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};
use crate::retry::retry_conflicts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeHouseholdApportionmentError<R> {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    FiscalYearClosed(FiscalYearClosedError),
    Refused(R),
    HouseholdPartOutOfRange(HouseholdPartOutOfRangeError),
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

impl<R> From<HouseholdApportionmentWriteError> for ChangeHouseholdApportionmentError<R> {
    fn from(error: HouseholdApportionmentWriteError) -> Self {
        match error {
            HouseholdApportionmentWriteError::HouseholdPartOutOfRange(error) => {
                Self::HouseholdPartOutOfRange(error)
            }
            HouseholdApportionmentWriteError::Storage(error) => Self::Storage(error),
        }
    }
}

pub async fn set_household_apportionment<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    account_title_id: &ExpenseAccountTitleId,
    business_share: BusinessShare,
) -> Result<HouseholdApportionment, E<SetHouseholdApportionmentError>> {
    use SetHouseholdApportionmentError as Refusal;
    let books = open(ledger, principal, tenant_id).await?;
    retry_conflicts(is_conflict, || async {
        let mut year = open_year(&books, &year).await?;
        let own = books.account_titles().await.map_err(E::Storage)?;
        let expense = standard_account_titles()
            .into_iter()
            .chain(own)
            .find_map(|title| match title {
                AccountTitle::Expense(expense) if expense.id() == account_title_id => Some(expense),
                _ => None,
            })
            .ok_or_else(|| {
                let id = AccountTitleId::Expense(account_title_id.clone());
                E::Refused(Refusal::AccountTitleNotFound(AccountTitleNotFoundError {
                    id,
                }))
            })?;
        let apportionment = HouseholdApportionment::new(&expense, business_share)
            .map_err(|error| E::Refused(Refusal::Invalid(error)))?;
        year.household_apportionments_mut()
            .set(apportionment.clone())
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
    account_title_id: &ExpenseAccountTitleId,
) -> Result<(), E<HouseholdApportionmentNotFoundError>> {
    let books = open(ledger, principal, tenant_id).await?;
    retry_conflicts(is_conflict, || async {
        let mut year = open_year(&books, &year).await?;
        year.household_apportionments_mut()
            .delete(account_title_id)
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

async fn open_year<B: Books, R>(books: &B, id: &FiscalYearId) -> Result<OpenFiscalYear, E<R>> {
    let year = books.fiscal_year(id).await.map_err(E::Storage)?;
    year.ok_or_else(|| E::FiscalYearNotFound(FiscalYearNotFoundError { id: id.clone() }))?
        .into_open()
        .map_err(E::FiscalYearClosed)
}

async fn save<B: Books, R>(books: &B, year: OpenFiscalYear) -> Result<(), E<R>> {
    let write = household_apportionment_write(books, &year, &BTreeMap::new()).await?;
    books
        .update_household_apportionments(&year, &write)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => E::Conflict(ConflictError),
            UpdateError::Storage(error) => E::Storage(error),
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::NaiveDate;
    use domain::fiscal_year::{ConsumptionTaxMethod, Period};
    use domain::household_apportionment::HouseholdApportionments;
    use domain::ids::{AccountTitleIdSuffix, RevisionNumber};
    use domain::transaction::{SystemTransactionSource, TransactionContent};

    use super::*;
    use crate::change_fiscal_year::close_fiscal_year;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant, year_id};
    use crate::list_household_apportionments::list_household_apportionments;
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
        let year = year_id(2026);
        let share = BusinessShare::new(percent).unwrap();
        set_household_apportionment(ledger, &alice(), &tenant(TENANT_A), year, id, share).await
    }

    pub(crate) async fn delete_apportionment(
        ledger: &InMemoryLedger,
        id: &ExpenseAccountTitleId,
    ) -> Result<(), E<HouseholdApportionmentNotFoundError>> {
        let year = year_id(2026);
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
            .system_transaction(&year_id(year), &source)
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
        let year = crate::fixtures::open_year(year);
        ledger.put_fiscal_year(&tenant(TENANT_A), year.into());
    }

    pub(crate) async fn close_2026(ledger: &InMemoryLedger) {
        let year = year_id(2026);
        close_fiscal_year(ledger, &alice(), &tenant(TENANT_A), year, at(5))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn sets_a_household_apportionment() {
        let ledger = ledger();
        let id = expense_id("地代家賃");

        set_share(&ledger, &id, 60).await.unwrap();

        let year = year_id(2026);
        let set = list_household_apportionments(&ledger, &alice(), &tenant(TENANT_A), year)
            .await
            .unwrap();
        let share = BusinessShare::new(60).unwrap();
        let rent = HouseholdApportionment::restore(id, share).unwrap();
        assert_eq!(set.iter().collect::<Vec<_>>(), [&rent]);
    }

    #[tokio::test]
    async fn creates_the_system_transaction_when_a_household_apportionment_is_set() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 1, 10_000).await;

        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn changes_the_household_part_when_the_business_share_changes() {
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
    async fn deletes_a_household_apportionment() {
        let ledger = ledger_apportioning_rent().await;

        delete_apportionment(&ledger, &expense_id("地代家賃"))
            .await
            .unwrap();

        let year = year_id(2026);
        let left = list_household_apportionments(&ledger, &alice(), &tenant(TENANT_A), year).await;
        assert_eq!(left, Ok(HouseholdApportionments::default()));
    }

    #[tokio::test]
    async fn keeps_the_household_part_of_other_expenses_when_a_household_apportionment_is_deleted()
    {
        let ledger = ledger();
        for name in ["地代家賃", "消耗品費"] {
            set_share(&ledger, &expense_id(name), 60).await.unwrap();
        }
        pay_rent(&ledger, 1, 1, 10_000).await;
        let bought = supplies(day(2026, 1, 15), 1_000);
        record_as(&ledger, transaction_id(2), bought).await.unwrap();

        delete_apportionment(&ledger, &expense_id("地代家賃"))
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, [(id_of("消耗品費"), 400)]);
    }

    #[tokio::test]
    async fn deletes_the_system_transaction_when_the_last_household_apportionment_is_deleted() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        delete_apportionment(&ledger, &expense_id("地代家賃"))
            .await
            .unwrap();

        assert_eq!(booked(&ledger, 2026).await, None);
    }

    async fn ledger_apportioning_rent() -> InMemoryLedger {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        ledger
    }

    #[tokio::test]
    async fn raises_the_household_part_when_a_transaction_of_the_expense_is_recorded() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        pay_rent(&ledger, 2, 2, 5_000).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(6_000));
    }

    #[tokio::test]
    async fn changes_the_household_part_when_a_transaction_of_the_expense_is_corrected() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, rent(1, 20_000)).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(8_000));
    }

    #[tokio::test]
    async fn deletes_the_system_transaction_when_the_only_transaction_of_the_expense_is_corrected_to_another_expense()
     {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, supplies(day(2026, 1, 25), 10_000)).await;

        assert_eq!(booked(&ledger, 2026).await, None);
    }

    #[tokio::test]
    async fn lowers_the_household_part_when_a_transaction_of_the_expense_is_deleted() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        pay_rent(&ledger, 2, 2, 5_000).await;

        delete(&ledger, 1).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(2_000));
    }

    #[tokio::test]
    async fn books_the_household_part_of_a_short_year_on_its_last_day() {
        let ledger = ledger();
        let period = Period::new(day(2025, 4, 1), day(2025, 9, 30)).unwrap();
        let short = OpenFiscalYear::new(year_id(2025), period, ConsumptionTaxMethod::Exempt);
        ledger.put_fiscal_year(&tenant(TENANT_A), short.into());
        let (year, share) = (year_id(2025), BusinessShare::new(60).unwrap());
        let id = expense_id("地代家賃");
        set_household_apportionment(&ledger, &alice(), &tenant(TENANT_A), year, &id, share)
            .await
            .unwrap();

        for (n, month, amount) in [(1, 4, 1_000), (2, 9, 100)] {
            record_as(
                &ledger,
                transaction_id(n),
                rent_on(day(2025, month, 25), amount),
            )
            .await
            .unwrap();
        }

        assert_eq!(household(&ledger, 2025).await, rent_only(440));
        assert_eq!(
            booked(&ledger, 2025).await.unwrap().date(),
            day(2025, 9, 30)
        );
        assert_eq!(household(&ledger, 2026).await, []);
    }

    #[tokio::test]
    async fn apportions_a_transaction_moved_to_another_year_by_the_business_share_of_that_year() {
        let ledger = ledger();
        put_year(&ledger, 2025);
        let id = expense_id("地代家賃");
        set_share(&ledger, &id, 60).await.unwrap();
        let (year, share) = (year_id(2025), BusinessShare::new(10).unwrap());
        set_household_apportionment(&ledger, &alice(), &tenant(TENANT_A), year, &id, share)
            .await
            .unwrap();
        pay_rent(&ledger, 1, 1, 10_000).await;

        update(&ledger, 1, rent_on(day(2025, 12, 25), 10_000)).await;

        assert_eq!(household(&ledger, 2026).await, []);
        assert_eq!(household(&ledger, 2025).await, rent_only(9_000));
    }

    #[tokio::test]
    async fn apportions_an_own_expense_account_title() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        let line = journal(books.clone(), id_of("現金"), 1_000);
        let bought = input(day(2026, 2, 1), vec![line]);
        record_as(&ledger, transaction_id(1), bought).await.unwrap();

        set_share(&ledger, &as_expense(books.clone()), 50)
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, [(books, 500)]);
    }

    #[tokio::test]
    async fn apportions_a_transaction_being_recorded_when_the_household_apportionment_is_set() {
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
    async fn apportions_a_transaction_recorded_while_the_household_apportionment_is_being_set() {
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
    async fn keeps_both_household_apportionments_set_concurrently() {
        let ledger = ledger();
        let other = ledger.clone();
        ledger.before_next_write(async move {
            set_share(&other, &expense_id("消耗品費"), 50)
                .await
                .unwrap();
        });

        let rent = set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();

        let year = year_id(2026);
        let set = list_household_apportionments(&ledger, &alice(), &tenant(TENANT_A), year)
            .await
            .unwrap();
        assert_eq!(set.iter().count(), 2);
        assert!(set.iter().any(|apportionment| *apportionment == rent));
    }

    #[tokio::test]
    async fn apportions_both_transactions_recorded_concurrently() {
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
    async fn apportions_a_transaction_recorded_while_another_is_being_corrected() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 2, 2, 5_000).await });

        update(&ledger, 1, rent(1, 20_000)).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(10_000));
    }

    #[tokio::test]
    async fn apportions_a_transaction_recorded_while_another_is_being_deleted() {
        let ledger = ledger_apportioning_rent().await;
        pay_rent(&ledger, 1, 1, 10_000).await;
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 2, 2, 5_000).await });

        delete(&ledger, 1).await;

        assert_eq!(household(&ledger, 2026).await, rent_only(2_000));
    }

    #[tokio::test]
    async fn apportions_a_transaction_recorded_while_another_household_apportionment_is_being_deleted()
     {
        let ledger = ledger_apportioning_rent().await;
        set_share(&ledger, &expense_id("消耗品費"), 50)
            .await
            .unwrap();
        let other = ledger.clone();
        ledger.before_next_write(async move { pay_rent(&other, 1, 1, 10_000).await });

        delete_apportionment(&ledger, &expense_id("消耗品費"))
            .await
            .unwrap();

        assert_eq!(household(&ledger, 2026).await, rent_only(4_000));
    }

    #[tokio::test]
    async fn refuses_to_set_a_household_apportionment_of_a_closed_year() {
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
    async fn refuses_to_delete_a_household_apportionment_of_a_closed_year() {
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
    async fn refuses_a_year_the_tenant_does_not_have() {
        let refused = set_share(&InMemoryLedger::default(), &expense_id("地代家賃"), 60).await;

        let id = year_id(2026);
        assert_eq!(
            refused,
            Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id }))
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
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_id, year) = (tenant(TENANT_B), year_id(2026));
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
