use domain::account_title::AccountTitle;
use domain::ids::TenantId;
use domain::standard_account_titles::standard_account_titles;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// The account titles a tenant books to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartOfAccounts {
    /// The standard account titles, in chart order.
    pub standard: Vec<AccountTitle>,
    /// The tenant's own account titles that are not deleted, by category in
    /// chart order and then by name.
    pub own: Vec<AccountTitle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListAccountTitlesError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

pub async fn list_account_titles<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<ChartOfAccounts, ListAccountTitlesError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ListAccountTitlesError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ListAccountTitlesError::Storage)?;
    let mut own = books
        .account_titles()
        .await
        .map_err(ListAccountTitlesError::Storage)?;
    own.sort_by(|a, b| (a.category(), a.name()).cmp(&(b.category(), b.name())));
    Ok(ChartOfAccounts {
        standard: standard_account_titles(),
        own,
    })
}

#[cfg(test)]
mod tests {
    use domain::account_title::{Category, TaxCategory};
    use domain::ids::{AccountTitleId, AccountTitleIdSuffix};
    use domain::name::Name;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    async fn add(ledger: &InMemoryLedger, tenant_id: &str, category: Category, name: &str) {
        let suffix = AccountTitleIdSuffix::new(name).unwrap();
        let line = match category {
            Category::Asset | Category::Liability => "balanceSheet",
            Category::Equity => "capital",
            Category::Revenue => "miscIncome",
            Category::Expense => "otherExpenses",
        };
        add_account_title(
            ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(tenant_id),
            AccountTitleId::new(category, suffix),
            Name::new(name).unwrap(),
            line,
            Some(TaxCategory::OutOfScope),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn lists_the_standard_chart_then_the_tenants_own_by_category_and_name() {
        let ledger = InMemoryLedger::default();
        add(&ledger, TENANT_A, Category::Expense, "研修費").await;
        add(&ledger, TENANT_A, Category::Asset, "預け金").await;
        add(&ledger, TENANT_A, Category::Expense, "会費").await;
        add(&ledger, TENANT_B, Category::Expense, "諸会費").await;

        let chart = list_account_titles(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_A))
            .await
            .unwrap();

        assert_eq!(chart.standard, standard_account_titles());
        let own: Vec<_> = chart.own.iter().map(AccountTitle::name).collect();
        assert_eq!(own, ["預け金", "会費", "研修費"]);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = list_account_titles(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            result,
            Err(ListAccountTitlesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
