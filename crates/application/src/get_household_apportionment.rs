use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{FiscalYearId, TenantId};

use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetHouseholdApportionmentError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    Storage(StorageError),
}

pub async fn get_household_apportionment<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<HouseholdApportionment, GetHouseholdApportionmentError> {
    use GetHouseholdApportionmentError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    if books.fiscal_year(year).await.map_err(E::Storage)?.is_none() {
        return Err(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }));
    }
    let read = books.household_apportionment(year).await;
    Ok(read.map_err(E::Storage)?.household_apportionment)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::record_transaction::tests::{alice, ledger};
    use crate::set_household_apportionment::tests::{close_2026, expense_id, set_share};

    #[tokio::test]
    async fn gets_the_apportionment_of_a_closed_year_and_an_empty_one_when_never_set() {
        let (ledger, year) = (ledger(), FiscalYearId::new(2026));
        let tenant_id = tenant(TENANT_A);

        let never_set = get_household_apportionment(&ledger, &alice(), &tenant_id, year).await;
        let set = set_share(&ledger, &expense_id("地代家賃"), 60).await;
        close_2026(&ledger);
        let closed = get_household_apportionment(&ledger, &alice(), &tenant_id, year).await;

        assert_eq!(never_set, Ok(HouseholdApportionment::empty(year)));
        assert_eq!(closed.unwrap(), set.unwrap());
    }

    #[tokio::test]
    async fn refuses_a_missing_year_and_a_non_member() {
        use GetHouseholdApportionmentError as E;
        let (ledger, year) = (ledger(), FiscalYearId::new(2030));

        let missing = get_household_apportionment(&ledger, &alice(), &tenant(TENANT_A), year).await;
        let other = get_household_apportionment(&ledger, &alice(), &tenant(TENANT_B), year).await;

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
