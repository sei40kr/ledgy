use chrono::NaiveDate;
use domain::ids::{AccountTitleId, PartnerId, TagId, TenantId};
use domain::transaction::AnyLiveTransaction;

use crate::names::Names;
use crate::ports::{Books, Ledger, Position, StorageError, TransactionQuery};
use crate::principal::{NotAMemberError, Principal};

/// How many transactions one page holds: from 1 to [`Limit::MAX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit(usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitOutOfRangeError {
    pub limit: u64,
}

impl Limit {
    pub const DEFAULT: Self = Self(50);
    pub const MAX: usize = 200;

    pub fn new(limit: u64) -> Result<Self, LimitOutOfRangeError> {
        usize::try_from(limit)
            .ok()
            .filter(|limit| (1..=Self::MAX).contains(limit))
            .map(Self)
            .ok_or(LimitOutOfRangeError { limit })
    }
}

/// Which live transactions to list, and where the page starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionFilter {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub account_title_id: Option<AccountTitleId>,
    pub partner_id: Option<PartnerId>,
    pub tag_id: Option<TagId>,
    /// Where the previous page ended.
    pub after: Option<Position>,
    pub limit: Limit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListTransactionsError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionList {
    pub transactions: Vec<AnyLiveTransaction>,
    /// Where the next page starts, if more transactions may follow.
    pub next: Option<Position>,
    pub names: Names,
}

/// The live transactions `filter` selects, by date and then ID.
pub async fn list_transactions<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    filter: TransactionFilter,
) -> Result<TransactionList, ListTransactionsError> {
    use ListTransactionsError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let query = TransactionQuery {
        from: filter.from,
        to: filter.to,
        account_title_id: filter.account_title_id,
        partner_id: filter.partner_id,
        tag_id: filter.tag_id,
        after: filter.after,
        limit: filter.limit.0,
    };
    let page = books.live_transactions(&query).await.map_err(E::Storage)?;
    let names = Names::new(&books.own_items().await.map_err(E::Storage)?);
    Ok(TransactionList {
        transactions: page.transactions,
        next: page.next,
        names,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::num::NonZeroU64;

    use domain::ids::RevisionNumber;

    use super::*;
    use crate::change_transaction::delete_transaction;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::record_transaction::tests::{
        add_partner, alice, at, day, id_of, ledger, record_as, supplies, transaction_id,
    };

    fn every() -> TransactionFilter {
        TransactionFilter {
            from: None,
            to: None,
            account_title_id: None,
            partner_id: None,
            tag_id: None,
            after: None,
            limit: Limit::DEFAULT,
        }
    }

    async fn list(ledger: &InMemoryLedger, filter: TransactionFilter) -> Vec<(NaiveDate, u8)> {
        let list = list_transactions(ledger, &alice(), &tenant(TENANT_A), filter)
            .await
            .unwrap();
        list.transactions
            .iter()
            .map(|t| {
                (
                    t.content().date(),
                    (1..=9).find(|&n| transaction_id(n) == *t.id()).unwrap(),
                )
            })
            .collect()
    }

    /// Transactions 1 to 4 on Jan 20, Jan 10, Jan 10, and Feb 1; 4 is deleted.
    async fn books() -> InMemoryLedger {
        let ledger = ledger();
        for (n, date) in [
            (1, day(2026, 1, 20)),
            (2, day(2026, 1, 10)),
            (3, day(2026, 1, 10)),
            (4, day(2026, 2, 1)),
        ] {
            record_as(&ledger, transaction_id(n), supplies(date, 1_000))
                .await
                .unwrap();
        }
        let base = RevisionNumber::new(NonZeroU64::MIN);
        delete_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            transaction_id(4),
            base,
            at(2),
        )
        .await
        .unwrap();
        ledger
    }

    #[tokio::test]
    async fn lists_live_transactions_by_date_then_id_within_the_dates() {
        let ledger = books().await;

        let all = list(&ledger, every()).await;
        let january = list(
            &ledger,
            TransactionFilter {
                to: Some(day(2026, 1, 31)),
                from: Some(day(2026, 1, 11)),
                ..every()
            },
        )
        .await;

        assert_eq!(
            all,
            [
                (day(2026, 1, 10), 2),
                (day(2026, 1, 10), 3),
                (day(2026, 1, 20), 1)
            ]
        );
        assert_eq!(january, [(day(2026, 1, 20), 1)]);
    }

    #[tokio::test]
    async fn pages_through_from_where_the_last_page_ended() {
        let ledger = books().await;
        let two = TransactionFilter {
            limit: Limit::new(2).unwrap(),
            ..every()
        };

        let first = list_transactions(&ledger, &alice(), &tenant(TENANT_A), two.clone())
            .await
            .unwrap();
        let second = list(
            &ledger,
            TransactionFilter {
                after: first.next.clone(),
                ..two
            },
        )
        .await;

        assert_eq!(
            first.next,
            Some(Position {
                date: day(2026, 1, 10),
                id: transaction_id(3)
            })
        );
        assert_eq!(second, [(day(2026, 1, 20), 1)]);
    }

    #[tokio::test]
    async fn narrows_to_the_transactions_naming_an_account_title_or_a_partner() {
        let ledger = books().await;
        let partner = add_partner(&ledger, "p-1").await;
        let mut named = supplies(day(2026, 1, 5), 1);
        named.partners = BTreeSet::from([partner.clone()]);
        record_as(&ledger, transaction_id(5), named).await.unwrap();

        let by_partner = list(
            &ledger,
            TransactionFilter {
                partner_id: Some(partner),
                ..every()
            },
        )
        .await;
        let by_sales = list(
            &ledger,
            TransactionFilter {
                account_title_id: Some(id_of("売上高")),
                ..every()
            },
        )
        .await;

        assert_eq!(by_partner, [(day(2026, 1, 5), 5)]);
        assert!(by_sales.is_empty());
    }

    #[test]
    fn takes_a_limit_from_one_to_two_hundred() {
        assert_eq!(Limit::new(0), Err(LimitOutOfRangeError { limit: 0 }));
        assert_eq!(Limit::new(1), Ok(Limit(1)));
        assert_eq!(Limit::new(200), Ok(Limit(200)));
        assert_eq!(Limit::new(201), Err(LimitOutOfRangeError { limit: 201 }));
    }

    #[tokio::test]
    async fn lists_nothing_of_another_tenant_and_refuses_a_non_member() {
        let ledger = books().await;

        let other = list_transactions(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_B), every())
            .await
            .unwrap();
        let outsider =
            list_transactions(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_A), every()).await;

        assert!(other.transactions.is_empty());
        assert_eq!(
            outsider,
            Err(ListTransactionsError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_A)
            }))
        );
    }
}
