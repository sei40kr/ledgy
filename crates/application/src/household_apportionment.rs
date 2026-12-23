//! 家事按分: setting the business shares of a fiscal year's expense account
//! titles, and booking the household share of their balances as the year's
//! transfer. Only the apportionment writes the transfer.

use chrono::{DateTime, Utc};
use domain::account_title::{AccountTitle, Expense};
use domain::fiscal_year::FiscalYearClosedError;
use domain::household_apportionment::{
    Apportionment, BusinessShare, BusinessShares, HouseholdTransferError, apportion,
    household_transfer, household_transfer_id,
};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId, TenantId, TransactionId};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::{LiveTransaction, Transaction, TransactionOrigin};

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::names::Names;
use crate::ports::{Books, ConflictError, Ledger, OwnItems, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};
use crate::record_transaction::{
    TransactionIdTakenError, WriteTransactionError, change, commit, open,
};

/// A fiscal year's business shares, with the names of their account titles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedBusinessShares {
    pub shares: BusinessShares,
    pub names: Names,
}

/// Why reading or setting business shares was refused. Only setting refuses
/// with `FiscalYearClosed`, `AccountTitleNotFound`, and `Conflict`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusinessSharesError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    FiscalYearClosed(FiscalYearClosedError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// The business shares fiscal year `year` sets.
pub async fn list_business_shares<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<NamedBusinessShares, BusinessSharesError> {
    use BusinessSharesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    if books
        .fiscal_year(&year)
        .await
        .map_err(E::Storage)?
        .is_none()
    {
        return Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }));
    }
    let own = books.own_items().await.map_err(E::Storage)?;
    named(&books, &year, &own).await
}

/// Sets the business share of expense account title `account_title_id`,
/// standard or the tenant's own, in open fiscal year `year`, and returns every
/// share the year sets.
pub async fn set_business_share<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    account_title_id: ExpenseAccountTitleId,
    share: BusinessShare,
) -> Result<NamedBusinessShares, BusinessSharesError> {
    use BusinessSharesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let year = books
        .fiscal_year(&year)
        .await
        .map_err(E::Storage)?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))?
        .into_open()
        .map_err(E::FiscalYearClosed)?;
    let own = books.own_items().await.map_err(E::Storage)?;
    if expense(&own, &account_title_id, false).is_none() {
        let id = AccountTitleId::Expense(account_title_id);
        return Err(E::AccountTitleNotFound(AccountTitleNotFoundError { id }));
    }
    books
        .set_business_share(&year, &account_title_id, share)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => E::Conflict(ConflictError),
            UpdateError::Storage(error) => E::Storage(error),
        })?;
    named(&books, year.id(), &own).await
}

async fn named<B: Books>(
    books: &B,
    year: &FiscalYearId,
    own: &OwnItems,
) -> Result<NamedBusinessShares, BusinessSharesError> {
    Ok(NamedBusinessShares {
        shares: books
            .business_shares(year)
            .await
            .map_err(BusinessSharesError::Storage)?,
        names: Names::new(own),
    })
}

/// What apportioning a fiscal year found and left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionment {
    /// Each expense account title the year sets a business share for, split
    /// by it.
    pub apportionments: Vec<Apportionment>,
    /// The year's transfer as the run left it, or `None` when there is nothing
    /// to transfer and no transfer was live.
    pub transfer: Option<Transaction>,
    pub names: Names,
}

/// Books the household share of open fiscal year `year`'s expenses as its
/// transfer: creates the transfer, revises it to match the year's balances
/// without it, or deletes it once nothing is left to transfer. A run that
/// finds the transfer matching writes nothing.
pub async fn apportion_household_share<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    at: DateTime<Utc>,
) -> Result<HouseholdApportionment, WriteTransactionError> {
    use WriteTransactionError as E;
    let books = open(ledger, principal, tenant_id).await?;
    let year = books
        .fiscal_year(&year)
        .await
        .map_err(E::Storage)?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))?
        .into_open()
        .map_err(E::FiscalYearClosed)?;
    // Read before the summaries: a write that moves the transfer after this
    // read makes this run's write stale instead of wrong.
    let transfer = transfer(&books, year.id()).await?;
    let own = books.own_items().await.map_err(E::Storage)?;
    let expenses = books
        .business_shares(year.id())
        .await
        .map_err(E::Storage)?
        .into_iter()
        .map(|(id, share)| {
            let expense = expense(&own, &id, true).ok_or_else(|| {
                let message = format!("a business share names no account title expense_{id}");
                E::Storage(StorageError { message })
            })?;
            Ok((expense, share))
        })
        .collect::<Result<Vec<_>, E>>()?;
    let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
    let live = match &transfer {
        Slot::Live(live) => Some(&live.current.content),
        Slot::Free(_) => None,
    };
    let apportionments = apportion(year.period(), expenses, &summaries, live);
    let content =
        household_transfer(year.period(), &apportionments).map_err(|error| match error {
            HouseholdTransferError::AmountOutOfRange(error) => E::AmountOutOfRange(error),
            HouseholdTransferError::Invalid(error) => E::Invalid(error),
        })?;
    let (by, names) = (principal.user_id().clone(), Names::new(&own));
    let write = match (transfer, content) {
        (Slot::Live(live), Some(content)) if live.current.content == content => {
            let transfer = Some(live.into());
            return Ok(HouseholdApportionment {
                apportionments,
                transfer,
                names,
            });
        }
        (Slot::Live(live), Some(content)) => {
            change(Some(&live), live.update(content, by, at).into(), vec![year])
        }
        (Slot::Live(live), None) => change(Some(&live), live.delete(by, at).into(), vec![year]),
        (Slot::Free(id), Some(content)) => {
            let created = LiveTransaction {
                origin: TransactionOrigin::HouseholdApportionment,
                ..LiveTransaction::create(id, content, by, at)
            };
            change(None, created.into(), vec![year])
        }
        (Slot::Free(_), None) => {
            return Ok(HouseholdApportionment {
                apportionments,
                transfer: None,
                names,
            });
        }
    };
    let written = commit(&books, write, names)
        .await
        .map_err(|error| match error {
            // Another run wrote the transfer after this one read it.
            E::IdTaken(_) | E::StaleRevision(_) | E::Deleted(_) => E::Conflict(ConflictError),
            error => error,
        })?;
    Ok(HouseholdApportionment {
        apportionments,
        transfer: Some(written.transaction),
        names: written.names,
    })
}

/// Where a fiscal year's transfer stands: live, or not yet created under the
/// ID the next one takes.
enum Slot {
    Live(LiveTransaction),
    Free(TransactionId),
}

/// The live transfer of `year`, else the ID of the first generation that has
/// no transfer: a deleted one stays deleted, so the next takes a new ID.
async fn transfer<B: Books>(books: &B, year: &FiscalYearId) -> Result<Slot, WriteTransactionError> {
    let mut generation = 0;
    loop {
        let id = household_transfer_id(year, generation);
        match books
            .transaction(&id)
            .await
            .map_err(WriteTransactionError::Storage)?
        {
            None => return Ok(Slot::Free(id)),
            Some(stored) if stored.origin() != TransactionOrigin::HouseholdApportionment => {
                return Err(WriteTransactionError::IdTaken(TransactionIdTakenError {
                    id,
                }));
            }
            Some(Transaction::Live(live)) => return Ok(Slot::Live(live)),
            Some(Transaction::Deleted(_)) => generation += 1,
        }
    }
}

/// Expense account title `id`, standard or the tenant's own, a deleted one
/// only if `deleted`.
fn expense(own: &OwnItems, id: &ExpenseAccountTitleId, deleted: bool) -> Option<Expense> {
    let own = own
        .account_titles
        .iter()
        .filter(|title| deleted || !title.deleted)
        .map(|title| title.value.clone());
    standard_account_titles()
        .into_iter()
        .chain(own)
        .find_map(|title| match title {
            AccountTitle::Expense(expense) if expense.id() == id => Some(expense),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use domain::ids::{AccountTitleIdSuffix, RevisionNumber, UserId};
    use domain::monthly_summary::{Month, SideTotals};

    use super::*;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, open_year, tenant, year_id};
    use crate::record_transaction::TransactionNotManualError;
    use crate::record_transaction::tests::{
        alice, at, day, id_of, input, journal, ledger, record_as, stored, supplies, transaction_id,
    };

    use BusinessSharesError as S;
    use WriteTransactionError as W;

    fn rent() -> ExpenseAccountTitleId {
        let AccountTitleId::Expense(id) = id_of("地代家賃") else {
            unreachable!("地代家賃 is an expense")
        };
        id
    }

    fn share(percent: u64) -> BusinessShare {
        BusinessShare::new(percent).unwrap()
    }

    async fn set(
        ledger: &InMemoryLedger,
        id: ExpenseAccountTitleId,
        percent: u64,
    ) -> Result<NamedBusinessShares, BusinessSharesError> {
        let tenant_id = tenant(TENANT_A);
        set_business_share(
            ledger,
            &alice(),
            &tenant_id,
            year_id(2026),
            id,
            share(percent),
        )
        .await
    }

    async fn apportion(ledger: &InMemoryLedger) -> Result<HouseholdApportionment, W> {
        let tenant_id = tenant(TENANT_A);
        apportion_household_share(ledger, &alice(), &tenant_id, year_id(2026), at(9)).await
    }

    /// Records 地代家賃 paid from 普通預金, `amount` yen in January, as
    /// transaction `n`.
    async fn pay_rent(ledger: &InMemoryLedger, n: u8, amount: i64) {
        let lines = vec![journal(id_of("地代家賃"), id_of("普通預金"), amount)];
        record_as(ledger, transaction_id(n), input(day(2026, 1, 25), lines))
            .await
            .unwrap();
    }

    fn close(ledger: &InMemoryLedger) {
        let closed = open_year(2026).close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
    }

    /// The transfer's ID, revision, whether it is deleted, and the household
    /// amount of each line.
    fn shape(transfer: &Transaction) -> (TransactionId, u64, bool, Vec<i64>) {
        let amounts = transfer
            .current()
            .content
            .lines()
            .iter()
            .map(|line| line.sides.credit().unwrap().amount().value())
            .collect();
        let deleted = matches!(transfer, Transaction::Deleted(_));
        (
            transfer.id().clone(),
            transfer.current().number.get(),
            deleted,
            amounts,
        )
    }

    fn december(ledger: &InMemoryLedger, name: &str) -> SideTotals {
        let totals = ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 12, 1)));
        totals.get(&id_of(name)).copied().unwrap_or_default()
    }

    #[tokio::test]
    async fn sets_a_share_of_an_expense_the_tenant_has_and_lists_every_share() {
        let ledger = ledger();
        let missing = ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own-9").unwrap());

        let set = set(&ledger, rent(), 60).await.unwrap();
        let unknown = set_business_share(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            year_id(2026),
            missing.clone(),
            share(50),
        )
        .await;
        let listed =
            list_business_shares(&ledger, &alice(), &tenant(TENANT_A), year_id(2026)).await;

        assert_eq!(set.shares, BusinessShares::from([(rent(), share(60))]));
        assert_eq!(set.names.account_titles[&id_of("地代家賃")], "地代家賃");
        assert_eq!(
            unknown,
            Err(S::AccountTitleNotFound(AccountTitleNotFoundError {
                id: AccountTitleId::Expense(missing)
            }))
        );
        assert_eq!(listed, Ok(set));
    }

    #[tokio::test]
    async fn refuses_to_set_a_share_in_a_closed_or_missing_year() {
        let ledger = ledger();
        set(&ledger, rent(), 60).await.unwrap();
        close(&ledger);

        let closed = set(&ledger, rent(), 50).await;
        let missing = set_business_share(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            year_id(2025),
            rent(),
            share(50),
        )
        .await;

        assert_eq!(
            closed,
            Err(S::FiscalYearClosed(FiscalYearClosedError {
                id: year_id(2026)
            }))
        );
        assert_eq!(
            missing,
            Err(S::FiscalYearNotFound(FiscalYearNotFoundError {
                id: year_id(2025)
            }))
        );
        let listed =
            list_business_shares(&ledger, &alice(), &tenant(TENANT_A), year_id(2026)).await;
        assert_eq!(
            listed.unwrap().shares,
            BusinessShares::from([(rent(), share(60))])
        );
    }

    #[tokio::test]
    async fn books_the_household_share_once_and_writes_nothing_when_run_again() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 120_000).await;
        record_as(&ledger, transaction_id(2), supplies(day(2026, 3, 1), 5_000))
            .await
            .unwrap();
        set(&ledger, rent(), 60).await.unwrap();

        let first = apportion(&ledger).await.unwrap();
        let again = apportion(&ledger).await.unwrap();

        let transfer = first.transfer.unwrap();
        let id = household_transfer_id(&year_id(2026), 0);
        assert_eq!(shape(&transfer), (id.clone(), 1, false, vec![48_000]));
        assert_eq!(transfer.origin(), TransactionOrigin::HouseholdApportionment);
        let content = &transfer.current().content;
        assert_eq!(content.date(), day(2026, 12, 31));
        assert_eq!(
            content.lines()[0].sides.debit().unwrap().account_title_id(),
            id_of("事業主貸")
        );
        let split: Vec<_> = first
            .apportionments
            .iter()
            .map(|a| (a.balance.value(), a.business(), a.household()))
            .collect();
        assert_eq!(split, [(120_000, 72_000, 48_000)]);
        assert_eq!(again.transfer, Some(transfer.clone()));
        assert_eq!(again.apportionments, first.apportionments);
        assert_eq!(stored(&ledger, &id).await, Some(transfer));
        assert_eq!(
            december(&ledger, "地代家賃"),
            SideTotals {
                debit: 0,
                credit: 48_000
            }
        );
        assert_eq!(december(&ledger, "事業主貸").debit, 48_000);
    }

    #[tokio::test]
    async fn revises_the_transfer_after_a_correction_and_deletes_it_once_nothing_is_left() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 100_000).await;
        set(&ledger, rent(), 50).await.unwrap();
        let first = household_transfer_id(&year_id(2026), 0);

        let created = apportion(&ledger).await.unwrap().transfer.unwrap();
        pay_rent(&ledger, 2, 20_000).await;
        let revised = apportion(&ledger).await.unwrap().transfer.unwrap();
        set(&ledger, rent(), 100).await.unwrap();
        let deleted = apportion(&ledger).await.unwrap().transfer.unwrap();
        let nothing = apportion(&ledger).await.unwrap().transfer;
        set(&ledger, rent(), 0).await.unwrap();
        let next = apportion(&ledger).await.unwrap().transfer.unwrap();

        assert_eq!(shape(&created), (first.clone(), 1, false, vec![50_000]));
        assert_eq!(shape(&revised), (first.clone(), 2, false, vec![60_000]));
        assert_eq!(shape(&deleted), (first.clone(), 3, true, vec![60_000]));
        assert_eq!(nothing, None);
        let second = household_transfer_id(&year_id(2026), 1);
        assert_eq!(shape(&next), (second, 1, false, vec![120_000]));
        assert_eq!(stored(&ledger, &first).await, Some(deleted));
        assert_eq!(december(&ledger, "地代家賃").credit, 120_000);
    }

    #[tokio::test]
    async fn refuses_to_apportion_a_closed_or_missing_year() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 100_000).await;
        set(&ledger, rent(), 50).await.unwrap();
        close(&ledger);

        let closed = apportion(&ledger).await;
        let missing =
            apportion_household_share(&ledger, &alice(), &tenant(TENANT_A), year_id(2025), at(9))
                .await;

        assert_eq!(
            closed,
            Err(W::FiscalYearClosed(FiscalYearClosedError {
                id: year_id(2026)
            }))
        );
        assert_eq!(
            missing,
            Err(W::FiscalYearNotFound(FiscalYearNotFoundError {
                id: year_id(2025)
            }))
        );
        let id = household_transfer_id(&year_id(2026), 0);
        assert_eq!(stored(&ledger, &id).await, None);
    }

    #[tokio::test]
    async fn refuses_a_member_to_update_or_delete_the_transfer() {
        let ledger = ledger();
        pay_rent(&ledger, 1, 100_000).await;
        set(&ledger, rent(), 50).await.unwrap();
        let transfer = apportion(&ledger).await.unwrap().transfer.unwrap();
        let (tenant_id, id) = (tenant(TENANT_A), transfer.id().clone());
        let base = RevisionNumber::FIRST;

        let updated = update_transaction(
            &ledger,
            &alice(),
            &tenant_id,
            id.clone(),
            base,
            supplies(day(2026, 12, 31), 1),
            at(10),
        )
        .await;
        let deleted =
            delete_transaction(&ledger, &alice(), &tenant_id, id.clone(), base, at(10)).await;
        let recorded = record_as(&ledger, id.clone(), supplies(day(2026, 12, 31), 1)).await;

        let not_manual = Err(W::NotManual(TransactionNotManualError {
            id: id.clone(),
            origin: TransactionOrigin::HouseholdApportionment,
        }));
        assert_eq!(updated, not_manual);
        assert_eq!(deleted, not_manual);
        assert_eq!(
            recorded,
            Err(W::IdTaken(TransactionIdTakenError { id: id.clone() }))
        );
        assert_eq!(stored(&ledger, &id).await, Some(transfer));
    }

    #[tokio::test]
    async fn refuses_a_transaction_of_another_origin_under_the_transfers_id() {
        let ledger = ledger();
        let id = household_transfer_id(&year_id(2026), 0);
        record_as(&ledger, id.clone(), supplies(day(2026, 1, 15), 1))
            .await
            .unwrap();

        let result = apportion(&ledger).await;

        assert_eq!(result, Err(W::IdTaken(TransactionIdTakenError { id })));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        ledger.put_fiscal_year(&tenant(TENANT_B), open_year(2026).into());
        let tenant_b = tenant(TENANT_B);

        let set = set_business_share(
            &ledger,
            &alice(),
            &tenant_b,
            year_id(2026),
            rent(),
            share(50),
        )
        .await;
        let listed = list_business_shares(&ledger, &alice(), &tenant_b, year_id(2026)).await;
        let apportioned =
            apportion_household_share(&ledger, &alice(), &tenant_b, year_id(2026), at(9)).await;

        let not_a_member = NotAMemberError {
            tenant_id: tenant_b,
        };
        assert_eq!(set, Err(S::NotAMember(not_a_member.clone())));
        assert_eq!(listed, Err(S::NotAMember(not_a_member.clone())));
        assert_eq!(apportioned, Err(W::NotAMember(not_a_member)));
        assert!(ledger.opened().is_empty());
    }
}
