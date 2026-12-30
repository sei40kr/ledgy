//! Transactions a feature of Ledgy makes on its own. No user updates or
//! deletes one, and a feature reads, updates, and deletes only those of its own
//! [`SystemOrigin`]. The usecases of this crate write them; no adapter can.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "no feature makes system transactions yet"),
    allow(
        unused_variables,
        reason = "SystemOrigin has no variant outside tests yet"
    )
)]

use chrono::{DateTime, Utc};
use domain::ids::TransactionId;
use domain::transaction::{LiveTransaction, SystemOrigin, Transaction, TransactionContent};

use crate::change_transaction::years;
use crate::ports::{Books, ConflictError, StorageError};
use crate::principal::Principal;
use crate::record_transaction::{WriteTransactionError, change, commit, create};

/// What a feature finds under a transaction ID it derived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SystemTransactionLookup {
    /// Nothing is stored under the ID, so the feature may record there.
    Vacant,
    /// The feature's own transaction.
    Live(LiveTransaction<SystemOrigin>),
    /// The ID holds a deleted transaction, or one a user or another feature
    /// made, so the feature has to derive another.
    Unavailable,
}

pub(crate) async fn find_system_transaction<B: Books>(
    books: &B,
    id: &TransactionId,
    origin: SystemOrigin,
) -> Result<SystemTransactionLookup, StorageError> {
    Ok(match books.transaction(id).await? {
        None => SystemTransactionLookup::Vacant,
        Some(Transaction::Deleted(_)) => SystemTransactionLookup::Unavailable,
        Some(Transaction::Live(live)) => live.by_system(origin).map_or(
            SystemTransactionLookup::Unavailable,
            SystemTransactionLookup::Live,
        ),
    })
}

/// Records a transaction under `id`, found vacant, at the request of
/// `principal`. Refuses with a conflict if something else took the ID since.
pub(crate) async fn record_system_transaction<B: Books>(
    books: &B,
    principal: &Principal,
    id: TransactionId,
    origin: SystemOrigin,
    content: TransactionContent,
    at: DateTime<Utc>,
) -> Result<Transaction, WriteTransactionError> {
    let recorded = LiveTransaction::create(id, origin, content, principal.user_id().clone(), at);
    create(books, recorded.into())
        .await
        .map_err(|error| match error {
            WriteTransactionError::IdTaken(_) => WriteTransactionError::Conflict(ConflictError),
            error => error,
        })
}

/// Replaces the content of `read`. Both the date it had and the date it gets
/// must fall in open fiscal years.
pub(crate) async fn update_system_transaction<B: Books>(
    books: &B,
    principal: &Principal,
    read: &LiveTransaction<SystemOrigin>,
    content: TransactionContent,
    at: DateTime<Utc>,
) -> Result<Transaction, WriteTransactionError> {
    let years = years(books, [read.current.content.date(), content.date()]).await?;
    let updated = read.update(content, principal.user_id().clone(), at);
    commit(books, change(Some(&read.current), updated.into(), years)).await
}

/// Soft-deletes `read`, whose date must fall in an open fiscal year.
pub(crate) async fn delete_system_transaction<B: Books>(
    books: &B,
    principal: &Principal,
    read: &LiveTransaction<SystemOrigin>,
    at: DateTime<Utc>,
) -> Result<Transaction, WriteTransactionError> {
    let years = years(books, [read.current.content.date()]).await?;
    let deleted = read.delete(principal.user_id().clone(), at);
    commit(books, change(Some(&read.current), deleted.into(), years)).await
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::{FiscalYearId, RevisionNumber, UserId};
    use domain::monthly_summary::Month;
    use domain::transaction::Origin;

    use super::*;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::{InMemoryBooks, InMemoryLedger};
    use crate::fixtures::{TENANT_A, tenant};
    use crate::ports::Ledger;
    use crate::record_transaction::tests::{
        add_partner, alice, at, day, id_of, ledger, record, stored, supplies, transaction_id,
    };
    use crate::record_transaction::{
        ContentInput, StaleRevisionError, SystemTransactionError, TransactionIdTakenError, content,
    };

    use SystemTransactionLookup::{Live, Unavailable, Vacant};
    use WriteTransactionError as E;

    async fn books(ledger: &InMemoryLedger) -> InMemoryBooks {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        ledger.open(&access).await.unwrap()
    }

    async fn parsed(books: &InMemoryBooks, input: ContentInput) -> TransactionContent {
        content(input, &books.own_items().await.unwrap()).unwrap()
    }

    async fn record_by_system(books: &InMemoryBooks, amount: i64) -> Result<Transaction, E> {
        let content = parsed(books, supplies(day(2026, 1, 15), amount)).await;
        record_system_transaction(
            books,
            &alice(),
            transaction_id(1),
            SystemOrigin::Test,
            content,
            at(1),
        )
        .await
    }

    async fn find(books: &InMemoryBooks) -> SystemTransactionLookup {
        find_system_transaction(books, &transaction_id(1), SystemOrigin::Test)
            .await
            .unwrap()
    }

    async fn found(books: &InMemoryBooks) -> LiveTransaction<SystemOrigin> {
        match find(books).await {
            Live(live) => live,
            lookup => panic!("{lookup:?}"),
        }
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
        let recorded = record_by_system(&books(&ledger).await, 1_000)
            .await
            .unwrap();
        let named = ContentInput {
            partners: [add_partner(&ledger, "p-1").await].into(),
            ..supplies(day(2026, 1, 15), 1_000)
        };
        let refused = Err(E::SystemTransaction(SystemTransactionError {
            id: transaction_id(1),
        }));

        for base in [RevisionNumber::FIRST, RevisionNumber::FIRST.next()] {
            for input in [supplies(day(2026, 1, 15), 1_200), named.clone()] {
                let updated = update_transaction(
                    &ledger,
                    &alice(),
                    &tenant(TENANT_A),
                    transaction_id(1),
                    base,
                    input,
                    at(2),
                )
                .await;
                assert_eq!(updated, refused);
            }
            let deleted = delete_transaction(
                &ledger,
                &alice(),
                &tenant(TENANT_A),
                transaction_id(1),
                base,
                at(2),
            )
            .await;
            assert_eq!(deleted, refused);
        }

        assert_eq!(stored(&ledger, &transaction_id(1)).await, Some(recorded));
        assert_eq!(debited(&ledger, 1), 1_000);
    }

    #[tokio::test]
    async fn updates_and_deletes_the_features_own_transaction_and_moves_the_totals() {
        let ledger = ledger();
        let books = books(&ledger).await;
        assert_eq!(find(&books).await, Vacant);
        record_by_system(&books, 1_000).await.unwrap();
        assert_eq!(debited(&ledger, 1), 1_000);

        let moved = parsed(&books, supplies(day(2026, 2, 1), 1_200)).await;
        let updated =
            update_system_transaction(&books, &alice(), &found(&books).await, moved, at(2))
                .await
                .unwrap();
        assert_eq!(updated.origin(), Origin::System(SystemOrigin::Test));
        assert_eq!((debited(&ledger, 1), debited(&ledger, 2)), (0, 1_200));

        let deleted = delete_system_transaction(&books, &alice(), &found(&books).await, at(3))
            .await
            .unwrap();
        assert_eq!(deleted.origin(), Origin::System(SystemOrigin::Test));
        assert_eq!(debited(&ledger, 2), 0);
        assert_eq!(find(&books).await, Unavailable);
        assert_eq!(books.revisions(&transaction_id(1)).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn never_takes_a_users_transaction_for_the_features_own() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let by_user = record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        assert_eq!(find(&books).await, Unavailable);
        assert_eq!(
            record_by_system(&books, 1_000).await,
            Err(E::Conflict(ConflictError))
        );
        assert_eq!(
            stored(&ledger, &transaction_id(1)).await,
            Some(by_user.transaction)
        );
    }

    #[tokio::test]
    async fn refuses_a_user_recording_under_the_id_of_a_system_transaction() {
        let ledger = ledger();
        record_by_system(&books(&ledger).await, 1_000)
            .await
            .unwrap();

        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1_000)).await;

        assert_eq!(
            recorded,
            Err(E::IdTaken(TransactionIdTakenError {
                id: transaction_id(1)
            }))
        );
    }

    #[tokio::test]
    async fn returns_the_stored_transaction_when_the_feature_retries_the_same_content() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let first = record_by_system(&books, 1_000).await;

        assert_eq!(record_by_system(&books, 1_000).await, first);
        assert_eq!(
            record_by_system(&books, 1_200).await,
            Err(E::Conflict(ConflictError))
        );
        assert_eq!(debited(&ledger, 1), 1_000);
    }

    #[tokio::test]
    async fn names_the_current_revision_when_another_run_changed_the_transaction_first() {
        let ledger = ledger();
        let books = books(&ledger).await;
        record_by_system(&books, 1_000).await.unwrap();
        let read = found(&books).await;
        let content = parsed(&books, supplies(day(2026, 1, 15), 1_200)).await;
        update_system_transaction(&books, &alice(), &read, content.clone(), at(2))
            .await
            .unwrap();

        let stale = Err(E::StaleRevision(StaleRevisionError {
            id: transaction_id(1),
            base: RevisionNumber::FIRST,
            current: RevisionNumber::FIRST.next(),
        }));
        assert_eq!(
            update_system_transaction(&books, &alice(), &read, content, at(3)).await,
            stale
        );
        assert_eq!(
            delete_system_transaction(&books, &alice(), &read, at(3)).await,
            stale
        );
    }

    #[tokio::test]
    async fn refuses_every_system_write_in_a_closed_year() {
        let ledger = ledger();
        let books = books(&ledger).await;
        record_by_system(&books, 1_000).await.unwrap();
        let read = found(&books).await;
        let content = parsed(&books, supplies(day(2026, 1, 15), 1_200)).await;
        let closed = OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt)
            .close(UserId::new("bob").unwrap(), at(2));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());

        let results = [
            record_by_system(&books, 1_000).await,
            update_system_transaction(&books, &alice(), &read, content, at(3)).await,
            delete_system_transaction(&books, &alice(), &read, at(3)).await,
        ];

        for result in results {
            assert!(matches!(result, Err(E::FiscalYearClosed(_))), "{result:?}");
        }
        assert_eq!(debited(&ledger, 1), 1_000);
    }
}
