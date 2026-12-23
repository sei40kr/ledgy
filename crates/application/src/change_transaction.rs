//! Correcting and deleting a transaction. Each is based on the revision the
//! client last read, and appends the next one.

use chrono::{DateTime, Utc};
use domain::ids::{RevisionNumber, TenantId, TransactionId};
use domain::transaction::{LiveTransaction, TransactionOrigin};

use crate::names::Names;
use crate::ports::{Books, Ledger};
use crate::principal::Principal;
use crate::record_transaction::{
    ContentInput, NamedTransaction, TransactionNotManualError, WriteTransactionError, change,
    commit, content, current, open, open_years,
};

/// Replaces the content of manual transaction `id`, whose current revision
/// must be `base`. Both the date it had and the date it gets must fall in open
/// fiscal years.
pub async fn update_transaction<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TransactionId,
    base: RevisionNumber,
    input: ContentInput,
    at: DateTime<Utc>,
) -> Result<NamedTransaction, WriteTransactionError> {
    let books = open(ledger, principal, tenant_id).await?;
    let read = manual(current(&books, &id, base).await?)?;
    let own = books
        .own_items()
        .await
        .map_err(WriteTransactionError::Storage)?;
    let content = content(input, &own)?;
    let years = open_years(&books, [read.current.content.date(), content.date()]).await?;
    let updated = read.update(content, principal.user_id().clone(), at);
    commit(
        &books,
        change(Some(&read), updated.into(), years),
        Names::new(&own),
    )
    .await
}

/// Soft-deletes manual transaction `id`, whose current revision must be
/// `base` and whose date must fall in an open fiscal year.
pub async fn delete_transaction<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TransactionId,
    base: RevisionNumber,
    at: DateTime<Utc>,
) -> Result<NamedTransaction, WriteTransactionError> {
    let books = open(ledger, principal, tenant_id).await?;
    let read = manual(current(&books, &id, base).await?)?;
    let years = open_years(&books, [read.current.content.date()]).await?;
    let own = books
        .own_items()
        .await
        .map_err(WriteTransactionError::Storage)?;
    let deleted = read.delete(principal.user_id().clone(), at);
    commit(
        &books,
        change(Some(&read), deleted.into(), years),
        Names::new(&own),
    )
    .await
}

/// `read`, if a member recorded it. Its origin never changes, so the write
/// based on this read needs no condition on it.
fn manual(read: LiveTransaction) -> Result<LiveTransaction, WriteTransactionError> {
    match read.origin {
        TransactionOrigin::Manual => Ok(read),
        origin => Err(WriteTransactionError::NotManual(
            TransactionNotManualError {
                id: read.id,
                origin,
            },
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::num::NonZeroU64;

    use domain::fiscal_year::FiscalYearClosedError;
    use domain::ids::{SupportingDocumentId, UserId};
    use domain::monthly_summary::{Month, SideTotals};
    use domain::transaction::{RevisionAction, Transaction};

    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, open_year, tenant, year_id};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{
        add_books, alice, at, day, id_of, input, journal, ledger, record, stored, supplies,
        transaction_id,
    };
    use crate::record_transaction::{
        DateOutsideFiscalYearsError, StaleRevisionError, TransactionDeletedError,
        TransactionNotFoundError,
    };
    use crate::upload_supporting_document::tests::add_document;

    use WriteTransactionError as E;

    fn revision(number: u64) -> RevisionNumber {
        RevisionNumber::new(NonZeroU64::new(number).unwrap())
    }

    async fn update(
        ledger: &InMemoryLedger,
        base: u64,
        input: ContentInput,
    ) -> Result<NamedTransaction, E> {
        let id = transaction_id(1);
        update_transaction(
            ledger,
            &alice(),
            &tenant(TENANT_A),
            id,
            revision(base),
            input,
            at(2),
        )
        .await
    }

    async fn delete(ledger: &InMemoryLedger, base: u64) -> Result<NamedTransaction, E> {
        let id = transaction_id(1);
        delete_transaction(
            ledger,
            &alice(),
            &tenant(TENANT_A),
            id,
            revision(base),
            at(3),
        )
        .await
    }

    fn month(month: u32) -> Month {
        Month::of(day(2026, month, 1))
    }

    fn totals(amount: i64) -> BTreeMap<domain::ids::AccountTitleId, SideTotals> {
        BTreeMap::from([
            (
                id_of("消耗品費"),
                SideTotals {
                    debit: amount,
                    credit: 0,
                },
            ),
            (
                id_of("現金"),
                SideTotals {
                    debit: 0,
                    credit: amount,
                },
            ),
        ])
    }

    /// Whether a live transaction references supporting document `id`.
    async fn in_use(ledger: &InMemoryLedger, id: &SupportingDocumentId) -> bool {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        books.supporting_document(id).await.unwrap().unwrap().in_use
    }

    #[tokio::test]
    async fn keeps_a_supporting_document_in_use_while_a_live_transaction_references_it() {
        let ledger = ledger();
        let (d1, d2) = (
            add_document(&ledger, "d-1").await,
            add_document(&ledger, "d-2").await,
        );
        let evidenced = |ids: &[&SupportingDocumentId]| ContentInput {
            supporting_documents: ids.iter().map(|id| (*id).clone()).collect(),
            ..supplies(day(2026, 1, 15), 1_000)
        };
        let mut uses = Vec::new();

        record(&ledger, evidenced(&[&d1])).await.unwrap();
        uses.push((in_use(&ledger, &d1).await, in_use(&ledger, &d2).await));
        update(&ledger, 1, evidenced(&[&d2])).await.unwrap();
        uses.push((in_use(&ledger, &d1).await, in_use(&ledger, &d2).await));
        update(&ledger, 2, evidenced(&[])).await.unwrap();
        uses.push((in_use(&ledger, &d1).await, in_use(&ledger, &d2).await));
        update(&ledger, 3, evidenced(&[&d1, &d2])).await.unwrap();
        uses.push((in_use(&ledger, &d1).await, in_use(&ledger, &d2).await));
        delete(&ledger, 4).await.unwrap();
        uses.push((in_use(&ledger, &d1).await, in_use(&ledger, &d2).await));

        assert_eq!(
            uses,
            [
                (true, false),
                (false, true),
                (false, false),
                (true, true),
                (false, false)
            ]
        );
    }

    fn close(ledger: &InMemoryLedger, year: i32) {
        let closed = open_year(year).close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
    }

    #[tokio::test]
    async fn records_the_new_content_as_the_next_revision_and_moves_the_totals() {
        let ledger = ledger();
        record(&ledger, supplies(day(2026, 1, 31), 1_000))
            .await
            .unwrap();

        let updated = update(&ledger, 1, supplies(day(2026, 2, 1), 1_200))
            .await
            .unwrap();

        let current = updated.transaction.current();
        assert_eq!(current.number, revision(2));
        assert_eq!(current.content.date(), day(2026, 2, 1));
        assert_eq!(current.recorded_at, at(2));
        assert_eq!(
            updated.transaction.action(revision(2)),
            RevisionAction::Update
        );
        assert_eq!(
            stored(&ledger, &transaction_id(1)).await,
            Some(updated.transaction)
        );
        assert!(
            ledger
                .monthly_summary(&tenant(TENANT_A), month(1))
                .is_empty()
        );
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), month(2)),
            totals(1_200)
        );
    }

    #[tokio::test]
    async fn deletes_by_a_revision_that_keeps_the_content_and_leaves_the_summaries() {
        let ledger = ledger();
        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        let deleted = delete(&ledger, 1).await.unwrap();

        let Transaction::Deleted(deleted) = deleted.transaction else {
            panic!("{deleted:?}");
        };
        assert_eq!(deleted.current.number, revision(2));
        assert_eq!(
            deleted.current.content,
            recorded.transaction.current().content
        );
        assert_eq!(deleted.current.recorded_by, UserId::new("alice").unwrap());
        assert!(
            ledger
                .monthly_summary(&tenant(TENANT_A), month(1))
                .is_empty()
        );
    }

    #[tokio::test]
    async fn refuses_a_base_revision_that_is_not_current_naming_the_current_one() {
        let ledger = ledger();
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();
        update(&ledger, 1, supplies(day(2026, 1, 15), 1_200))
            .await
            .unwrap();

        let updated = update(&ledger, 1, supplies(day(2026, 1, 15), 1_500)).await;
        let deleted = delete(&ledger, 1).await;

        let stale = Err(E::StaleRevision(StaleRevisionError {
            id: transaction_id(1),
            base: revision(1),
            current: revision(2),
        }));
        assert_eq!(updated, stale);
        assert_eq!(deleted, stale);
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), month(1)),
            totals(1_200)
        );
    }

    #[tokio::test]
    async fn refuses_a_transaction_that_is_missing_or_deleted() {
        let ledger = ledger();

        let missing = delete(&ledger, 1).await;
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();
        delete(&ledger, 1).await.unwrap();
        let updated = update(&ledger, 2, supplies(day(2026, 1, 15), 1_000)).await;
        let deleted_again = delete(&ledger, 2).await;

        assert_eq!(
            missing,
            Err(E::NotFound(TransactionNotFoundError {
                id: transaction_id(1)
            }))
        );
        let deleted = Err(E::Deleted(TransactionDeletedError {
            id: transaction_id(1),
        }));
        assert_eq!(updated, deleted);
        assert_eq!(deleted_again, deleted);
    }

    #[tokio::test]
    async fn refuses_to_touch_a_closed_year_or_to_move_into_one_or_a_missing_one() {
        let ledger = ledger();
        record(&ledger, supplies(day(2026, 12, 31), 1_000))
            .await
            .unwrap();
        close(&ledger, 2027);

        let into_closed = update(&ledger, 1, supplies(day(2027, 1, 1), 1_000)).await;
        let into_missing = update(&ledger, 1, supplies(day(2025, 12, 31), 1_000)).await;
        close(&ledger, 2026);
        let within_closed = update(&ledger, 1, supplies(day(2026, 12, 1), 1_000)).await;
        let deleted = delete(&ledger, 1).await;

        let closed = |year| {
            Err(E::FiscalYearClosed(FiscalYearClosedError {
                id: year_id(year),
            }))
        };
        assert_eq!(into_closed, closed(2027));
        assert_eq!(
            into_missing,
            Err(E::DateOutsideFiscalYears(DateOutsideFiscalYearsError {
                date: day(2025, 12, 31)
            }))
        );
        assert_eq!(within_closed, closed(2026));
        assert_eq!(deleted, closed(2026));
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 12, 1))),
            totals(1_000)
        );
    }

    #[tokio::test]
    async fn counts_a_reference_once_while_a_live_revision_keeps_it() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        let with_books = |amount| {
            input(
                day(2026, 1, 15),
                vec![journal(books.clone(), id_of("現金"), amount)],
            )
        };
        record(&ledger, with_books(1_000)).await.unwrap();
        update(&ledger, 1, with_books(1_200)).await.unwrap();
        update(&ledger, 2, with_books(1_300)).await.unwrap();

        delete(&ledger, 3).await.unwrap();
        let freed = delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books).await;

        assert!(freed.is_ok(), "{freed:?}");
    }

    #[tokio::test]
    async fn frees_a_reference_the_update_drops() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        record(
            &ledger,
            input(
                day(2026, 1, 15),
                vec![journal(books.clone(), id_of("現金"), 1)],
            ),
        )
        .await
        .unwrap();

        update(&ledger, 1, supplies(day(2026, 1, 15), 1))
            .await
            .unwrap();
        let freed = delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books).await;

        assert!(freed.is_ok(), "{freed:?}");
    }

    #[tokio::test]
    async fn finds_no_transaction_of_another_tenant() {
        let ledger = ledger();
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();
        let bob = member_of(&[TENANT_B]);

        let deleted = delete_transaction(
            &ledger,
            &bob,
            &tenant(TENANT_B),
            transaction_id(1),
            revision(1),
            at(2),
        )
        .await;

        assert_eq!(
            deleted,
            Err(E::NotFound(TransactionNotFoundError {
                id: transaction_id(1)
            }))
        );
        assert!(stored(&ledger, &transaction_id(1)).await.is_some());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();

        let deleted = delete_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_B),
            transaction_id(1),
            revision(1),
            at(2),
        )
        .await;

        assert_eq!(
            deleted,
            Err(E::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
