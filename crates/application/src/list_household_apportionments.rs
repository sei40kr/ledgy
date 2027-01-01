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
    Ok(stored.value.household_apportionments().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::record_transaction::tests::{alice, ledger};
    use crate::set_household_apportionment::tests::{close_2026, expense_id, set_share};

    #[tokio::test]
    async fn lists_what_was_set_even_of_a_closed_year() {
        let (ledger, year) = (ledger(), FiscalYearId::new(2026));
        let tenant_id = tenant(TENANT_A);

        let never_set = list_household_apportionments(&ledger, &alice(), &tenant_id, year).await;
        let set = set_share(&ledger, &expense_id("地代家賃"), 60).await;
        close_2026(&ledger).await;
        let closed = list_household_apportionments(&ledger, &alice(), &tenant_id, year).await;

        assert_eq!(never_set, Ok(Vec::new()));
        assert_eq!(closed, Ok(vec![set.unwrap()]));
    }

    #[tokio::test]
    async fn refuses_a_missing_year_and_a_non_member() {
        use ListHouseholdApportionmentsError as E;
        let (ledger, year) = (ledger(), FiscalYearId::new(2030));

        let missing =
            list_household_apportionments(&ledger, &alice(), &tenant(TENANT_A), year).await;
        let other = list_household_apportionments(&ledger, &alice(), &tenant(TENANT_B), year).await;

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
