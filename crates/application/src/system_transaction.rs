use domain::ids::FiscalYearId;
use domain::transaction::{SystemTransactionSource, TransactionContent};

use crate::ports::Books;
use crate::record_transaction::{WriteTransactionError, open_year, shared_refusal};

/// Makes `content` the content of the one system transaction `source` has in
/// `year`, or leaves the source without one when there is nothing to book.
///
/// # Panics
///
/// If `content` is not dated in `year`.
pub(crate) async fn set_system_transaction<B: Books>(
    books: &B,
    year: FiscalYearId,
    source: &SystemTransactionSource,
    content: Option<&TransactionContent>,
) -> Result<(), WriteTransactionError> {
    if let Some(content) = content {
        assert_eq!(FiscalYearId::of(content.date()), year);
    }
    let open = open_year(books, year).await?;
    match books.set_system_transaction(&open, source, content).await {
        Ok(()) => Ok(()),
        Err(error) => Err(shared_refusal(books, error).await),
    }
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::{RevisionNumber, UserId};
    use domain::monthly_summary::Month;
    use domain::transaction::{LiveTransaction, SystemTransaction, Transaction};

    use super::*;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::{InMemoryBooks, InMemoryLedger};
    use crate::fixtures::{TENANT_A, tenant};
    use crate::general_ledger::get_general_ledger;
    use crate::get_transaction::get_transaction;
    use crate::list_transactions::{Limit, TransactionFilter, list_transactions};
    use crate::ports::{Ledger, TransactionQuery};
    use crate::record_transaction::tests::{
        add_partner, alice, at, day, id_of, ledger, record_as, supplies, transaction_id,
    };
    use crate::record_transaction::{
        ContentInput, SystemTransactionError, TransactionIdTakenError, content,
    };
    use WriteTransactionError as E;

    async fn books(ledger: &InMemoryLedger) -> InMemoryBooks {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        ledger.open(&access).await.unwrap()
    }

    const SOURCE: SystemTransactionSource = SystemTransactionSource::HouseholdApportionment;

    fn year() -> FiscalYearId {
        FiscalYearId::new(2026)
    }

    async fn supplies_content(
        books: &InMemoryBooks,
        month: u32,
        amount: i64,
    ) -> TransactionContent {
        let own = books.own_items().await.unwrap();
        content(supplies(day(2026, month, 15), amount), &own).unwrap()
    }

    async fn save(books: &InMemoryBooks, month: u32, amount: i64) -> Result<SystemTransaction, E> {
        let content = supplies_content(books, month, amount).await;
        set_system_transaction(books, year(), &SOURCE, Some(&content)).await?;
        Ok(stored(books).await.remove(0))
    }

    async fn clear(books: &InMemoryBooks) -> Result<(), E> {
        set_system_transaction(books, year(), &SOURCE, None).await
    }

    /// Every live system transaction, by date.
    async fn stored(books: &InMemoryBooks) -> Vec<SystemTransaction> {
        let query = TransactionQuery {
            from: None,
            to: None,
            account_title_id: None,
            partner_id: None,
            tag_id: None,
            after: None,
            limit: Limit::MAX,
        };
        let page = books.live_transactions(&query).await.unwrap();
        let system = page.transactions.into_iter().filter_map(|live| match live {
            LiveTransaction::System(system) => Some(system),
            LiveTransaction::User(_) => None,
        });
        system.collect()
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
            saved.id.clone(),
            base,
            with_partner,
            at(2),
        )
        .await;
        let deleted = delete_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            saved.id.clone(),
            base,
            at(2),
        )
        .await;

        let refused = Err(E::SystemTransaction(SystemTransactionError {
            id: saved.id.clone(),
        }));
        assert_eq!(updated, refused);
        assert_eq!(deleted, refused);
        assert_eq!(
            books.transaction(&saved.id).await.unwrap(),
            Some(Transaction::System(saved))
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
            clear(&books).await.unwrap();
            assert_eq!(totals(), (0, 0));
        }
        save(&books, 1, 500).await.unwrap();
        assert_eq!(totals(), (500, 0));
    }

    #[tokio::test]
    async fn keeps_one_transaction_of_a_source_in_each_fiscal_year() {
        let ledger = ledger();
        let last_year = FiscalYearId::new(2025);
        let open = OpenFiscalYear::new(last_year, ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&tenant(TENANT_A), open.into());
        let books = books(&ledger).await;
        let own = books.own_items().await.unwrap();
        let in_2025 = content(supplies(day(2025, 12, 31), 700), &own).unwrap();

        let in_2026 = save(&books, 1, 1_000).await.unwrap();
        set_system_transaction(&books, last_year, &SOURCE, Some(&in_2025))
            .await
            .unwrap();
        let both = stored(&books).await;
        clear(&books).await.unwrap();
        let left = stored(&books).await;

        assert_eq!(both[0].content, in_2025);
        assert_eq!(both[1], in_2026);
        assert_eq!(left, both[..1]);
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

        let found = get_transaction(&ledger, &alice(), &tenant_id, system.id.clone())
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

        assert_eq!(found.transaction, Transaction::System(system.clone()));
        assert!(found.revisions.is_empty());
        assert_eq!(listed[0], LiveTransaction::System(system));
        assert!(matches!(listed[1], LiveTransaction::User(_)));
        let debits: Vec<_> = entered.entries.iter().map(|entry| entry.debit).collect();
        assert_eq!(debits, [1_000, 300]);
    }

    #[tokio::test]
    async fn refuses_a_user_recording_under_the_id_of_a_system_transaction() {
        let ledger = ledger();
        let books = books(&ledger).await;
        let id = save(&books, 1, 1_000).await.unwrap().id;
        let taken = Err(E::IdTaken(TransactionIdTakenError { id: id.clone() }));

        let while_live = record_as(&ledger, id.clone(), supplies(day(2026, 1, 15), 1_000)).await;
        clear(&books).await.unwrap();
        let once_deleted = record_as(&ledger, id, supplies(day(2026, 1, 15), 1_000)).await;

        assert_eq!(while_live, taken);
        assert_eq!(once_deleted, taken);
    }

    #[tokio::test]
    async fn refuses_to_change_a_system_transaction_in_a_closed_year() {
        let ledger = ledger();
        let books = books(&ledger).await;
        save(&books, 1, 1_000).await.unwrap();
        let closed = OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt)
            .unwrap()
            .close(UserId::new("bob").unwrap(), at(2));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());

        let saved = save(&books, 1, 1_200).await;
        let deleted = clear(&books).await;

        assert!(matches!(saved, Err(E::FiscalYearClosed(_))), "{saved:?}");
        assert!(
            matches!(deleted, Err(E::FiscalYearClosed(_))),
            "{deleted:?}"
        );
        assert_eq!(debited(&ledger, 1), 1_000);
    }
}
