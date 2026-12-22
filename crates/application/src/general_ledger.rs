use chrono::NaiveDate;
use domain::balances::{self, LedgerEntry};
use domain::ids::{AccountTitleId, FiscalYearId, TenantId};
use domain::money::Balance;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::list_transactions::Limit;
use crate::names::Names;
use crate::ports::{Books, Ledger, TransactionQuery};
use crate::principal::Principal;
use crate::trial_balance::{GetBalancesError, chart_rows};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralLedger {
    pub opening: Balance,
    pub entries: Vec<LedgerEntry>,
    pub closing: Balance,
    pub names: Names,
}

/// The general ledger of one account title over `year`: its opening balance,
/// derived from every earlier year, and an entry for each live transaction
/// of the year booked to it.
pub async fn get_general_ledger<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    account_title_id: AccountTitleId,
) -> Result<GeneralLedger, GetBalancesError> {
    use GetBalancesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let (rows, own) = chart_rows(&books, year).await?;
    let opening = rows
        .iter()
        .find(|(account_title, _)| account_title.id() == account_title_id)
        .map(|(_, row)| row.opening)
        .ok_or_else(|| {
            E::AccountTitleNotFound(AccountTitleNotFoundError {
                id: account_title_id.clone(),
            })
        })?;
    let mut transactions = Vec::new();
    // A year beyond the dates chrono represents holds no transactions.
    let first = NaiveDate::from_ymd_opt(year.year(), 1, 1);
    let last = NaiveDate::from_ymd_opt(year.year(), 12, 31);
    if let (Some(from), Some(to)) = (first, last) {
        let mut query = TransactionQuery {
            from: Some(from),
            to: Some(to),
            account_title_id: Some(account_title_id.clone()),
            partner_id: None,
            tag_id: None,
            after: None,
            limit: Limit::MAX,
        };
        loop {
            let page = books.live_transactions(&query).await.map_err(E::Storage)?;
            transactions.extend(page.transactions);
            query.after = page.next;
            if query.after.is_none() {
                break;
            }
        }
    }
    let entries = balances::general_ledger(&account_title_id, opening, &transactions);
    let closing = entries.last().map_or(opening, |entry| entry.balance);
    Ok(GeneralLedger {
        opening,
        entries,
        closing,
        names: Names::new(&own),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_fiscal_year::FiscalYearNotFoundError;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{
        alice, day, id_of, ledger, record_as, supplies, transaction_id,
    };
    use crate::trial_balance::tests::two_years;

    async fn get(
        ledger: &InMemoryLedger,
        year: i32,
        account_title_id: AccountTitleId,
    ) -> Result<GeneralLedger, GetBalancesError> {
        let year = FiscalYearId::new(year);
        get_general_ledger(ledger, &alice(), &tenant(TENANT_A), year, account_title_id).await
    }

    /// Each entry as its transaction number, debit, credit, and balance, and
    /// the opening and closing balances.
    async fn figures(ledger: &InMemoryLedger, year: i32, name: &str) -> (i64, Vec<[i64; 4]>, i64) {
        let ledger = get(ledger, year, id_of(name)).await.unwrap();
        let entries = ledger
            .entries
            .iter()
            .map(|entry| {
                let n = (1..=9).find(|&n| transaction_id(n) == entry.transaction_id);
                [
                    n.unwrap().into(),
                    entry.debit,
                    entry.credit,
                    entry.balance.value(),
                ]
            })
            .collect();
        (ledger.opening.value(), entries, ledger.closing.value())
    }

    #[tokio::test]
    async fn carries_a_balance_sheet_account_title_and_resets_a_revenue() {
        let ledger = two_years().await;

        assert_eq!(
            figures(&ledger, 2025, "現金").await,
            (0, vec![[1, 10_000, 0, 10_000], [2, 0, 3_000, 7_000]], 7_000)
        );
        assert_eq!(
            figures(&ledger, 2026, "現金").await,
            (7_000, vec![[3, 5_000, 0, 12_000]], 12_000)
        );
        assert_eq!(
            figures(&ledger, 2026, "売上高").await,
            (0, vec![[3, 0, 5_000, -5_000]], -5_000)
        );
        assert_eq!(
            figures(&ledger, 2026, "元入金").await,
            (-7_000, vec![], -7_000)
        );
    }

    #[tokio::test]
    async fn names_the_counterparts_of_each_entry() {
        let ledger = two_years().await;

        let cash = get(&ledger, 2025, id_of("現金")).await.unwrap();

        let counterparts: Vec<Vec<&str>> = cash
            .entries
            .iter()
            .map(|entry| {
                let names = &cash.names.account_titles;
                entry
                    .counterparts
                    .iter()
                    .map(|id| names[id].as_str())
                    .collect()
            })
            .collect();
        assert_eq!(counterparts, [["売上高"], ["消耗品費"]]);
    }

    #[tokio::test]
    async fn reads_every_page_of_the_years_transactions() {
        let ledger = ledger();
        for n in 1..=201 {
            record_as(&ledger, transaction_id(n), supplies(day(2026, 3, 1), 1))
                .await
                .unwrap();
        }

        let supplies = get(&ledger, 2026, id_of("消耗品費")).await.unwrap();

        let ids: Vec<_> = supplies
            .entries
            .iter()
            .map(|entry| entry.transaction_id.clone())
            .collect();
        assert_eq!(ids, (1..=201).map(transaction_id).collect::<Vec<_>>());
        assert_eq!(supplies.closing, Balance::new(201));
    }

    #[tokio::test]
    async fn refuses_a_non_member_before_opening_the_ledger_an_unknown_year_and_account_title() {
        let (empty, ledger) = (InMemoryLedger::default(), two_years().await);
        let unknown: AccountTitleId = "expense_nothing".parse().unwrap();

        let outsider = get_general_ledger(
            &empty,
            &member_of(&[TENANT_B]),
            &tenant(TENANT_A),
            FiscalYearId::new(2026),
            id_of("現金"),
        )
        .await;
        let no_year = get(&ledger, 2024, id_of("現金")).await;
        let no_account_title = get(&ledger, 2026, unknown.clone()).await;

        assert_eq!(
            outsider,
            Err(GetBalancesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_A)
            }))
        );
        assert!(empty.opened().is_empty());
        assert_eq!(
            no_year,
            Err(GetBalancesError::FiscalYearNotFound(
                FiscalYearNotFoundError {
                    id: FiscalYearId::new(2024)
                }
            ))
        );
        assert_eq!(
            no_account_title,
            Err(GetBalancesError::AccountTitleNotFound(
                AccountTitleNotFoundError { id: unknown }
            ))
        );
    }
}
