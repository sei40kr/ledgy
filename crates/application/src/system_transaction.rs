use domain::ids::TransactionId;
use domain::monthly_summary::summary_deltas;
use domain::transaction::{
    AnyTransaction, LiveSystemTransaction, SystemTransaction, TransactionContent, reference_changes,
};

use crate::change_transaction::years;
use crate::ports::{Books, ConflictError, SystemTransactionWrite};
use crate::record_transaction::{TransactionIdTakenError, WriteTransactionError, refusal};

use WriteTransactionError as E;

pub(crate) async fn save_system_transaction<B: Books>(
    books: &B,
    id: TransactionId,
    content: TransactionContent,
) -> Result<LiveSystemTransaction, E> {
    let read = system_transaction(books, &id).await?;
    let saved = LiveSystemTransaction { id, content };
    let next = SystemTransaction::Live(saved.clone());
    if read.as_ref() != Some(&next) {
        write(books, read, next).await?;
    }
    Ok(saved)
}

pub(crate) async fn delete_system_transaction<B: Books>(
    books: &B,
    id: &TransactionId,
) -> Result<(), E> {
    match system_transaction(books, id).await? {
        Some(SystemTransaction::Live(live)) => {
            let deleted = SystemTransaction::Deleted(live.clone().delete());
            write(books, Some(SystemTransaction::Live(live)), deleted).await
        }
        Some(SystemTransaction::Deleted(_)) | None => Ok(()),
    }
}

async fn system_transaction<B: Books>(
    books: &B,
    id: &TransactionId,
) -> Result<Option<SystemTransaction>, E> {
    match books.transaction(id).await.map_err(E::Storage)? {
        None => Ok(None),
        Some(AnyTransaction::System(system)) => Ok(Some(system)),
        Some(AnyTransaction::User(_)) => {
            Err(E::IdTaken(TransactionIdTakenError { id: id.clone() }))
        }
    }
}

async fn write<B: Books>(
    books: &B,
    read: Option<SystemTransaction>,
    transaction: SystemTransaction,
) -> Result<(), E> {
    let previous = read.as_ref().and_then(live_content);
    let next = live_content(&transaction);
    let dates = [previous, next].into_iter().flatten().map(|c| c.date());
    let write = SystemTransactionWrite {
        years: years(books, dates).await?,
        summary_deltas: summary_deltas(previous, next),
        references: reference_changes(previous, next),
        read,
        transaction,
    };
    match books.write_system_transaction(&write).await {
        Ok(()) => Ok(()),
        Err(error) => Err(
            match refusal(books, write.transaction.id(), None, error).await {
                E::IdTaken(_) => E::Conflict(ConflictError),
                error => error,
            },
        ),
    }
}

fn live_content(transaction: &SystemTransaction) -> Option<&TransactionContent> {
    match transaction {
        SystemTransaction::Live(live) => Some(&live.content),
        SystemTransaction::Deleted(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::{FiscalYearId, RevisionNumber, UserId};
    use domain::monthly_summary::Month;
    use domain::transaction::AnyLiveTransaction;

    use super::*;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::{InMemoryBooks, InMemoryLedger};
    use crate::fixtures::{TENANT_A, tenant};
    use crate::general_ledger::get_general_ledger;
    use crate::get_transaction::{FoundTransaction, get_transaction};
    use crate::list_transactions::{Limit, TransactionFilter, list_transactions};
    use crate::ports::Ledger;
    use crate::record_transaction::tests::{
        add_partner, alice, at, day, id_of, ledger, record, record_as, stored, supplies,
        transaction_id,
    };
    use crate::record_transaction::{ContentInput, SystemTransactionError, content};

    async fn books(ledger: &InMemoryLedger) -> InMemoryBooks {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        ledger.open(&access).await.unwrap()
    }

    async fn supplies_content(
        books: &InMemoryBooks,
        month: u32,
        amount: i64,
    ) -> TransactionContent {
        let own = books.own_items().await.unwrap();
        content(supplies(day(2026, month, 15), amount), &own).unwrap()
    }

    async fn save(
        books: &InMemoryBooks,
        month: u32,
        amount: i64,
    ) -> Result<LiveSystemTransaction, E> {
        let content = supplies_content(books, month, amount).await;
        save_system_transaction(books, transaction_id(1), content).await
    }

    fn debited(ledger: &InMemoryLedger, month: u32) -> i64 {
        let summary = ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, month, 1)));
        summary
            .get(&id_of("消耗品費"))
            .map_or(0, |totals| totals.debit)
    }

    #[tokio::test]
    async fn lets_no_user_update_or_delete_a_system_transaction() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let saved = save(&books, 1, 1_000).await.unwrap();
        let with_partner = ContentInput {
            partners: [add_partner(&ledger, "p-1").await].into(),
            ..supplies(day(2026, 1, 15), 1_000)
        };
        let base = RevisionNumber::FIRST;

        let updated = update_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            transaction_id(1),
            base,
            with_partner,
            at(2),
        )
        .await;
        let deleted = delete_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            transaction_id(1),
            base,
            at(2),
        )
        .await;

        let refused = Err(E::SystemTransaction(SystemTransactionError {
            id: transaction_id(1),
        }));
        assert_eq!(updated, refused);
        assert_eq!(deleted, refused);
        assert_eq!(
            books.transaction(&transaction_id(1)).await.unwrap(),
            Some(AnyTransaction::System(SystemTransaction::Live(saved)))
        );
    }

    #[tokio::test]
    async fn moves_the_totals_as_it_is_saved_replaced_deleted_and_saved_again() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let totals = || (debited(&ledger, 1), debited(&ledger, 2));

        save(&books, 1, 1_000).await.unwrap();
        save(&books, 1, 1_000).await.unwrap();
        assert_eq!(totals(), (1_000, 0));
        save(&books, 2, 1_200).await.unwrap();
        assert_eq!(totals(), (0, 1_200));
        for _ in 0..2 {
            delete_system_transaction(&books, &transaction_id(1))
                .await
                .unwrap();
            assert_eq!(totals(), (0, 0));
        }
        save(&books, 1, 500).await.unwrap();
        assert_eq!(totals(), (500, 0));
    }

    #[tokio::test]
    async fn gets_lists_and_enters_in_the_ledger_a_system_transaction_beside_a_users() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let tenant_id = tenant(TENANT_A);
        let system = save(&books, 1, 1_000).await.unwrap();
        record_as(&ledger, transaction_id(2), supplies(day(2026, 1, 20), 300))
            .await
            .unwrap();

        let found = get_transaction(&ledger, &alice(), &tenant_id, transaction_id(1))
            .await
            .unwrap();
        let filter = TransactionFilter {
            from: None,
            to: None,
            account_title_id: None,
            partner_id: None,
            tag_id: None,
            after: None,
            limit: Limit::DEFAULT,
        };
        let listed = list_transactions(&ledger, &alice(), &tenant_id, filter)
            .await
            .unwrap()
            .transactions;
        let year = FiscalYearId::new(2026);
        let entered = get_general_ledger(&ledger, &alice(), &tenant_id, year, id_of("消耗品費"))
            .await
            .unwrap();

        assert!(
            matches!(found, FoundTransaction::System(found) if found.transaction == SystemTransaction::Live(system.clone()))
        );
        assert_eq!(listed[0], AnyLiveTransaction::System(system));
        assert!(matches!(listed[1], AnyLiveTransaction::User(_)));
        let debits: Vec<_> = entered.entries.iter().map(|entry| entry.debit).collect();
        assert_eq!(debits, [1_000, 300]);
    }

    #[tokio::test]
    async fn never_replaces_or_deletes_a_users_transaction() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        let saved = save(&books, 1, 1_000).await;
        let deleted = delete_system_transaction(&books, &transaction_id(1)).await;

        let taken = E::IdTaken(TransactionIdTakenError {
            id: transaction_id(1),
        });
        assert_eq!(saved, Err(taken.clone()));
        assert_eq!(deleted, Err(taken));
        assert_eq!(
            stored(&ledger, &transaction_id(1)).await,
            Some(recorded.transaction)
        );
    }

    #[tokio::test]
    async fn refuses_a_user_recording_under_the_id_of_a_system_transaction() {
        let ledger = ledger();
        save(&books(&ledger).await, 1, 1_000).await.unwrap();

        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1_000)).await;

        assert_eq!(
            recorded,
            Err(E::IdTaken(TransactionIdTakenError {
                id: transaction_id(1)
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_write_based_on_content_that_was_replaced_since() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let read = SystemTransaction::Live(save(&books, 1, 1_000).await.unwrap());
        save(&books, 1, 1_200).await.unwrap();

        let next = SystemTransaction::Live(LiveSystemTransaction {
            id: transaction_id(1),
            content: supplies_content(&books, 1, 1_500).await,
        });
        let replaced = write(&books, Some(read), next.clone()).await;
        let created = write(&books, None, next).await;

        assert_eq!(replaced, Err(E::Conflict(ConflictError)));
        assert_eq!(created, Err(E::Conflict(ConflictError)));
        assert_eq!(debited(&ledger, 1), 1_200);
    }

    #[tokio::test]
    async fn refuses_to_change_a_system_transaction_in_a_closed_year() {
        let ledger = ledger();
        let books = books(&ledger).await;
        save(&books, 1, 1_000).await.unwrap();
        let closed = OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt)
            .close(UserId::new("bob").unwrap(), at(2));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());

        let saved = save(&books, 1, 1_200).await;
        let deleted = delete_system_transaction(&books, &transaction_id(1)).await;

        assert!(matches!(saved, Err(E::FiscalYearClosed(_))), "{saved:?}");
        assert!(
            matches!(deleted, Err(E::FiscalYearClosed(_))),
            "{deleted:?}"
        );
        assert_eq!(debited(&ledger, 1), 1_000);
    }
}
