use std::collections::BTreeMap;

use domain::household_apportionment::Apportionment;
use domain::ids::{FiscalYearId, TenantId};

use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::household_apportionment::apportioned;
use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListBusinessSharesError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    Storage(StorageError),
}

/// How each expense that has a business share in `year` splits.
pub async fn list_business_shares<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<Vec<Apportionment>, ListBusinessSharesError> {
    use ListBusinessSharesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    if books.fiscal_year(year).await.map_err(E::Storage)?.is_none() {
        return Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }));
    }
    let read = books
        .household_apportionment(year)
        .await
        .map_err(E::Storage)?;
    let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
    apportioned(&books, year, &read.shares, &summaries, &BTreeMap::new())
        .await
        .map_err(E::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::record_transaction::tests::{alice, ledger};
    use crate::set_business_share::tests::{close_2026, expense_id, pay_rent, set_share};

    #[tokio::test]
    async fn lists_how_a_closed_year_was_split() {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        pay_rent(&ledger, 1, 1, 10_000).await;
        close_2026(&ledger);

        let year = FiscalYearId::new(2026);
        let listed = list_business_shares(&ledger, &alice(), &tenant(TENANT_A), year)
            .await
            .unwrap();

        let [rent] = listed.as_slice() else {
            panic!("{listed:?}");
        };
        assert_eq!(rent.balance.value(), 10_000);
        assert_eq!(rent.business_amount(), 6_000);
    }

    #[tokio::test]
    async fn refuses_a_missing_year_and_a_non_member() {
        use ListBusinessSharesError as E;
        let (ledger, year) = (ledger(), FiscalYearId::new(2030));

        let missing = list_business_shares(&ledger, &alice(), &tenant(TENANT_A), year).await;
        let other = list_business_shares(&ledger, &alice(), &tenant(TENANT_B), year).await;

        assert_eq!(
            missing,
            Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))
        );
        assert_eq!(
            other,
            Err(E::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
    }
}
