use domain::ids::{TenantId, TransactionId};
use domain::transaction::{Revision, SystemTransaction, Transaction, UserTransaction};

use crate::names::Names;
use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};
use crate::record_transaction::TransactionNotFoundError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetTransactionError {
    NotAMember(NotAMemberError),
    NotFound(TransactionNotFoundError),
    Storage(StorageError),
}

/// A transaction with every revision up to its current one, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionHistory {
    pub transaction: UserTransaction,
    pub revisions: Vec<Revision>,
    pub names: Names,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedSystemTransaction {
    pub transaction: SystemTransaction,
    pub names: Names,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundTransaction {
    User(TransactionHistory),
    System(NamedSystemTransaction),
}

/// Transaction `id`: a user's, live or deleted, with its whole history, or a
/// system transaction that is not deleted.
pub async fn get_transaction<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TransactionId,
) -> Result<FoundTransaction, GetTransactionError> {
    use GetTransactionError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let found = books
        .transaction(&id)
        .await
        .map_err(E::Storage)?
        .ok_or(E::NotFound(TransactionNotFoundError { id: id.clone() }))?;
    let transaction = match found {
        Transaction::User(transaction) => transaction,
        Transaction::System(transaction) => {
            let names = Names::new(&books.own_items().await.map_err(E::Storage)?);
            return Ok(FoundTransaction::System(NamedSystemTransaction {
                transaction,
                names,
            }));
        }
    };
    let mut revisions = books.revisions(&id).await.map_err(E::Storage)?;
    // A write between the two reads may have appended a revision the transaction read does not show.
    revisions.retain(|revision| revision.number <= transaction.current().number);
    let names = Names::new(&books.own_items().await.map_err(E::Storage)?);
    Ok(FoundTransaction::User(TransactionHistory {
        transaction,
        revisions,
        names,
    }))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use domain::ids::RevisionNumber;
    use domain::transaction::RevisionAction;

    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::record_transaction::tests::{
        add_books, alice, at, day, id_of, input, journal, ledger, record, supplies, transaction_id,
    };

    async fn get(ledger: &InMemoryLedger) -> Result<TransactionHistory, GetTransactionError> {
        let id = transaction_id(1);
        match get_transaction(ledger, &alice(), &tenant(TENANT_A), id).await? {
            FoundTransaction::User(history) => Ok(history),
            FoundTransaction::System(system) => panic!("{system:?}"),
        }
    }

    fn revision(number: u64) -> RevisionNumber {
        RevisionNumber::new(NonZeroU64::new(number).unwrap())
    }

    #[tokio::test]
    async fn returns_a_deleted_transaction_with_every_revision_and_what_each_did() {
        let ledger = ledger();
        let (tenant_id, id) = (tenant(TENANT_A), transaction_id(1));
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();
        let input = supplies(day(2026, 1, 16), 1_200);
        update_transaction(
            &ledger,
            &alice(),
            &tenant_id,
            id.clone(),
            revision(1),
            input,
            at(2),
        )
        .await
        .unwrap();
        delete_transaction(&ledger, &alice(), &tenant_id, id, revision(2), at(3))
            .await
            .unwrap();

        let history = get(&ledger).await.unwrap();

        assert!(matches!(history.transaction, UserTransaction::Deleted(_)));
        let done: Vec<_> = history
            .revisions
            .iter()
            .map(|r| {
                (
                    r.number,
                    history.transaction.action(r.number),
                    r.recorded_at,
                )
            })
            .collect();
        assert_eq!(
            done,
            [
                (revision(1), RevisionAction::Record, at(1)),
                (revision(2), RevisionAction::Update, at(2)),
                (revision(3), RevisionAction::Delete, at(3)),
            ]
        );
        assert_eq!(history.revisions[0].content.date(), day(2026, 1, 15));
    }

    #[tokio::test]
    async fn names_an_account_title_the_tenant_deleted_since() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        let lines = vec![journal(books.clone(), id_of("現金"), 1_000)];
        record(&ledger, input(day(2026, 1, 15), lines))
            .await
            .unwrap();
        let tenant_id = tenant(TENANT_A);
        delete_transaction(
            &ledger,
            &alice(),
            &tenant_id,
            transaction_id(1),
            revision(1),
            at(2),
        )
        .await
        .unwrap();
        delete_account_title(&ledger, &alice(), &tenant_id, books.clone())
            .await
            .unwrap();

        let history = get(&ledger).await.unwrap();

        assert_eq!(history.names.account_titles[&books], "書籍代");
    }

    #[tokio::test]
    async fn finds_no_transaction_of_another_tenant_and_refuses_a_non_member() {
        let ledger = ledger();
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        let other = get_transaction(
            &ledger,
            &member_of(&[TENANT_B]),
            &tenant(TENANT_B),
            transaction_id(1),
        )
        .await;
        let outsider = get_transaction(
            &ledger,
            &member_of(&[TENANT_B]),
            &tenant(TENANT_A),
            transaction_id(1),
        )
        .await;

        assert_eq!(
            other,
            Err(GetTransactionError::NotFound(TransactionNotFoundError {
                id: transaction_id(1)
            }))
        );
        assert_eq!(
            outsider,
            Err(GetTransactionError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_A)
            }))
        );
    }
}
