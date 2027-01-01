use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{FiscalYearId, TenantId};

use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListHouseholdApportionmentsError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    Storage(StorageError),
}

pub async fn list_household_apportionments<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<Vec<HouseholdApportionment>, ListHouseholdApportionmentsError> {
    use ListHouseholdApportionmentsError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let stored = books
        .fiscal_year(year)
        .await
        .map_err(E::Storage)?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))?;
    Ok(stored.household_apportionments().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_household_apportionment::tests::{close_2026, expense_id, set_share};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::record_transaction::tests::{alice, ledger};

    async fn list(
        ledger: &InMemoryLedger,
        tenant_id: &str,
        year: i32,
    ) -> Result<Vec<HouseholdApportionment>, ListHouseholdApportionmentsError> {
        let year = FiscalYearId::new(year);
        list_household_apportionments(ledger, &alice(), &tenant(tenant_id), year).await
    }

    #[tokio::test]
    async fn lists_none_of_a_year_that_never_set_any() {
        assert_eq!(list(&ledger(), TENANT_A, 2026).await, Ok(Vec::new()));
    }

    #[tokio::test]
    async fn lists_those_of_a_closed_year() {
        let ledger = ledger();
        let set = set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        close_2026(&ledger).await;

        assert_eq!(list(&ledger, TENANT_A, 2026).await, Ok(vec![set]));
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_does_not_have() {
        let id = FiscalYearId::new(2030);

        assert_eq!(
            list(&ledger(), TENANT_A, 2030).await,
            Err(ListHouseholdApportionmentsError::FiscalYearNotFound(
                FiscalYearNotFoundError { id }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();

        let refused = list(&ledger, TENANT_B, 2026).await;

        let tenant_id = tenant(TENANT_B);
        assert_eq!(
            refused,
            Err(ListHouseholdApportionmentsError::NotAMember(
                NotAMemberError { tenant_id }
            ))
        );
        assert!(ledger.opened().is_empty());
    }
}
