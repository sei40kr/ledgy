use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::{Books, CreateError, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// The tenant already has a fiscal year with this ID, and the two would cover
/// the same dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearExistsError {
    pub id: FiscalYearId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFiscalYearError {
    NotAMember(NotAMemberError),
    Exists(FiscalYearExistsError),
    Storage(StorageError),
}

/// Adds fiscal year `year` to a tenant's books, open and with no closing
/// records.
pub async fn create_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    consumption_tax_method: ConsumptionTaxMethod,
) -> Result<OpenFiscalYear, CreateFiscalYearError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreateFiscalYearError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    let fiscal_year = OpenFiscalYear::new(year, consumption_tax_method);
    books
        .create_fiscal_year(&fiscal_year)
        .await
        .map_err(|error| match error {
            CreateError::Exists => {
                CreateFiscalYearError::Exists(FiscalYearExistsError { id: year })
            }
            CreateError::Storage(error) => CreateFiscalYearError::Storage(error),
        })?;
    Ok(fiscal_year)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::collections::btree_map::Entry;
    use std::sync::{Arc, Mutex};

    use domain::ids::UserId;

    use super::*;
    use crate::principal::TenantAccess;

    type Years = Arc<Mutex<BTreeMap<(TenantId, FiscalYearId), OpenFiscalYear>>>;

    /// Every tenant's fiscal years, keyed by tenant ID first as the table's
    /// partition key is.
    #[derive(Default)]
    struct FakeLedger {
        years: Years,
        opened: Mutex<Vec<TenantId>>,
    }

    struct FakeBooks {
        tenant_id: TenantId,
        years: Years,
    }

    impl Ledger for FakeLedger {
        type Books = FakeBooks;

        async fn open(&self, access: &TenantAccess) -> Result<FakeBooks, StorageError> {
            self.opened.lock().unwrap().push(access.tenant_id().clone());
            Ok(FakeBooks {
                tenant_id: access.tenant_id().clone(),
                years: Arc::clone(&self.years),
            })
        }
    }

    impl Books for FakeBooks {
        async fn create_fiscal_year(&self, year: &OpenFiscalYear) -> Result<(), CreateError> {
            match self
                .years
                .lock()
                .unwrap()
                .entry((self.tenant_id.clone(), year.id()))
            {
                Entry::Occupied(_) => Err(CreateError::Exists),
                Entry::Vacant(entry) => {
                    entry.insert(year.clone());
                    Ok(())
                }
            }
        }
    }

    impl FakeLedger {
        fn year(&self, tenant_id: &str, year: i32) -> Option<OpenFiscalYear> {
            let key = (tenant(tenant_id), FiscalYearId::new(year));
            self.years.lock().unwrap().get(&key).cloned()
        }
    }

    fn tenant(id: &str) -> TenantId {
        TenantId::new(id).unwrap()
    }

    fn member_of(tenant_ids: &[&str]) -> Principal {
        let tenant_ids = tenant_ids.iter().map(|id| tenant(id)).collect();
        Principal::new(UserId::new("alice").unwrap(), tenant_ids)
    }

    async fn create(
        ledger: &FakeLedger,
        principal: &Principal,
        tenant_id: &str,
        year: i32,
        method: ConsumptionTaxMethod,
    ) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        create_fiscal_year(
            ledger,
            principal,
            &tenant(tenant_id),
            FiscalYearId::new(year),
            method,
        )
        .await
    }

    /// Compiles only if the usecase's future is `Send` for every ledger, as a
    /// multi-threaded runtime needs.
    fn _is_send<L: Ledger>(ledger: &L, principal: &Principal, tenant_id: &TenantId) -> impl Send {
        create_fiscal_year(
            ledger,
            principal,
            tenant_id,
            FiscalYearId::new(2026),
            ConsumptionTaxMethod::Exempt,
        )
    }

    #[tokio::test]
    async fn a_member_adds_an_open_year_to_the_tenants_books() {
        let ledger = FakeLedger::default();

        let year = create(
            &ledger,
            &member_of(&["t-1"]),
            "t-1",
            2026,
            ConsumptionTaxMethod::Simplified,
        )
        .await
        .unwrap();

        assert_eq!(year.id(), FiscalYearId::new(2026));
        assert_eq!(
            year.consumption_tax_method(),
            ConsumptionTaxMethod::Simplified
        );
        assert!(year.closing_records().is_empty());
        assert_eq!(ledger.year("t-1", 2026), Some(year));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = FakeLedger::default();

        let result = create(
            &ledger,
            &member_of(&["t-1"]),
            "t-2",
            2026,
            ConsumptionTaxMethod::Exempt,
        )
        .await;

        assert_eq!(
            result,
            Err(CreateFiscalYearError::NotAMember(NotAMemberError {
                tenant_id: tenant("t-2")
            }))
        );
        assert!(ledger.opened.lock().unwrap().is_empty());
        assert_eq!(ledger.year("t-2", 2026), None);
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_already_has_and_keeps_the_stored_one() {
        let ledger = FakeLedger::default();
        let principal = member_of(&["t-1"]);
        let first = create(
            &ledger,
            &principal,
            "t-1",
            2026,
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        let second = create(
            &ledger,
            &principal,
            "t-1",
            2026,
            ConsumptionTaxMethod::General,
        )
        .await;

        assert_eq!(
            second,
            Err(CreateFiscalYearError::Exists(FiscalYearExistsError {
                id: FiscalYearId::new(2026)
            }))
        );
        assert_eq!(ledger.year("t-1", 2026), Some(first));
    }

    #[tokio::test]
    async fn another_tenants_year_with_the_same_id_does_not_block_creation() {
        let ledger = FakeLedger::default();
        let principal = member_of(&["t-1", "t-2"]);
        create(
            &ledger,
            &principal,
            "t-2",
            2026,
            ConsumptionTaxMethod::General,
        )
        .await
        .unwrap();

        let year = create(
            &ledger,
            &principal,
            "t-1",
            2026,
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        assert_eq!(ledger.year("t-1", 2026), Some(year));
        assert_eq!(
            ledger.year("t-2", 2026).map(|y| y.consumption_tax_method()),
            Some(ConsumptionTaxMethod::General)
        );
    }
}
