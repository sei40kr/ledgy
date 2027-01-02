use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear, Period};
use domain::fixed_asset::depreciation_rows;
use domain::ids::{FiscalYearId, TenantId};

use crate::book_depreciation::{DepreciationNotBookableError, entry_for};
use crate::change_account_title::AccountTitleNotFoundError;
use crate::ports::{Books, ConflictError, FiscalYearCreation, Ledger, StorageError, WriteError};
use crate::principal::{NotAMemberError, Principal};

/// The period overlaps another fiscal year of the tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearOverlapsError {
    pub period: Period,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFiscalYearError {
    NotAMember(NotAMemberError),
    Overlaps(FiscalYearOverlapsError),
    DepreciationNotBookable(DepreciationNotBookableError),
    /// A fixed asset that depreciates in the year has a deleted account title.
    AccountTitleNotFound(AccountTitleNotFoundError),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Adds a fiscal year over `period` to a tenant's books, open, with no closing
/// records, and with the depreciation of the fixed asset register booked.
pub async fn create_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FiscalYearId,
    period: Period,
    consumption_tax_method: ConsumptionTaxMethod,
) -> Result<OpenFiscalYear, CreateFiscalYearError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreateFiscalYearError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    let register = books
        .fixed_assets()
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    let rows = depreciation_rows(&register.assets, period);
    let year = OpenFiscalYear::new(id, period, consumption_tax_method);
    let creation = FiscalYearCreation {
        register,
        depreciation_entry: entry_for(year, &rows)
            .map_err(CreateFiscalYearError::DepreciationNotBookable)?,
    };
    books
        .create_fiscal_year(&creation)
        .await
        .map_err(|error| refusal(period, error))
}

fn refusal(period: Period, error: WriteError) -> CreateFiscalYearError {
    match error {
        WriteError::Exists => CreateFiscalYearError::Overlaps(FiscalYearOverlapsError { period }),
        WriteError::AccountTitleDeleted(id) => {
            CreateFiscalYearError::AccountTitleNotFound(AccountTitleNotFoundError { id })
        }
        WriteError::Storage(error) => CreateFiscalYearError::Storage(error),
        WriteError::Stale
        | WriteError::FiscalYearChanged(_)
        | WriteError::PartnerDeleted(_)
        | WriteError::TagDeleted(_)
        | WriteError::SupportingDocumentDeleted(_)
        | WriteError::TooLarge
        | WriteError::Conflict => CreateFiscalYearError::Conflict(ConflictError),
    }
}

#[cfg(test)]
mod tests {
    use domain::account_title::TaxCategory;
    use domain::fixed_asset::FixedAssetContent;
    use domain::ids::{AccountTitleId, AccountTitleIdSuffix, AssetAccountTitleId};
    use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals};
    use domain::name::Name;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::change_account_title::delete_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, calendar_year, member_of, tenant, year_id};
    use crate::ports::FixedAssetRegisterWrite;
    use crate::record_transaction::tests::{alice, day, id_of, ledger};
    use crate::register_fixed_asset::tests::{machine, register};

    fn stored(ledger: &InMemoryLedger, tenant_id: &str, year: i32) -> Option<OpenFiscalYear> {
        let year = ledger.fiscal_year(&tenant(tenant_id), &year_id(year))?;
        Some(year.into_open().unwrap())
    }

    /// Creates fiscal year [`year_id`]`(id)` over `period`.
    async fn create(
        ledger: &InMemoryLedger,
        principal: &Principal,
        tenant_id: &str,
        id: i32,
        period: Period,
        method: ConsumptionTaxMethod,
    ) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        create_fiscal_year(
            ledger,
            principal,
            &tenant(tenant_id),
            year_id(id),
            period,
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
            year_id(2026),
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
    }

    #[tokio::test]
    async fn a_member_adds_an_open_year_to_the_tenants_books() {
        let ledger = InMemoryLedger::default();

        let year = create(
            &ledger,
            &member_of(&[TENANT_A]),
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Simplified,
        )
        .await
        .unwrap();

        assert_eq!(year.id(), &year_id(2026));
        assert_eq!(year.period(), calendar_year(2026));
        assert_eq!(
            year.consumption_tax_method(),
            ConsumptionTaxMethod::Simplified
        );
        assert!(year.closing_records().is_empty());
        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(year));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = create(
            &ledger,
            &member_of(&[TENANT_A]),
            TENANT_B,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await;

        assert_eq!(
            result,
            Err(CreateFiscalYearError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
        assert_eq!(stored(&ledger, TENANT_B, 2026), None);
    }

    #[tokio::test]
    async fn refuses_a_period_overlapping_another_year_and_accepts_the_next_one() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A]);
        let first = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();
        let straddling = Period::new(day(2026, 12, 1), day(2027, 11, 30)).unwrap();

        let overlapping = create(
            &ledger,
            &principal,
            TENANT_A,
            2027,
            straddling,
            ConsumptionTaxMethod::General,
        )
        .await;
        let next = create(
            &ledger,
            &principal,
            TENANT_A,
            2027,
            calendar_year(2027),
            ConsumptionTaxMethod::General,
        )
        .await;

        assert_eq!(
            overlapping,
            Err(CreateFiscalYearError::Overlaps(FiscalYearOverlapsError {
                period: straddling
            }))
        );
        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(first));
        assert_eq!(next.map(|year| year.period()), Ok(calendar_year(2027)));
    }

    #[tokio::test]
    async fn another_tenants_year_over_the_same_period_does_not_block_creation() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A, TENANT_B]);
        create(
            &ledger,
            &principal,
            TENANT_B,
            2025,
            calendar_year(2026),
            ConsumptionTaxMethod::General,
        )
        .await
        .unwrap();

        let year = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(year));
        assert_eq!(
            stored(&ledger, TENANT_B, 2025).map(|y| y.consumption_tax_method()),
            Some(ConsumptionTaxMethod::General)
        );
    }

    fn december(ledger: &InMemoryLedger, year: i32) -> AccountTitleTotals {
        ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(year, 12, 1)))
    }

    async fn create_2027(ledger: &InMemoryLedger) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        let method = ConsumptionTaxMethod::Exempt;
        create(
            ledger,
            &alice(),
            TENANT_A,
            2027,
            calendar_year(2027),
            method,
        )
        .await
    }

    #[tokio::test]
    async fn books_the_depreciation_of_assets_registered_before_the_year() {
        let ledger = ledger();
        register(&ledger, 1, machine(day(2026, 10, 1)))
            .await
            .unwrap();

        create_2027(&ledger).await.unwrap();

        let side = |debit, credit| SideTotals { debit, credit };
        assert_eq!(
            december(&ledger, 2027),
            AccountTitleTotals::from([
                (id_of("減価償却費"), side(150_000, 0)),
                (id_of("機械装置"), side(0, 150_000)),
            ])
        );
    }

    #[tokio::test]
    async fn refuses_a_register_write_that_did_not_see_the_new_year() {
        let ledger = ledger();
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let read = books.fixed_assets().await.unwrap();
        create_2027(&ledger).await.unwrap();

        let refused = books
            .write_fixed_asset_register(&FixedAssetRegisterWrite {
                register: read,
                changed_asset: None,
                depreciation_entries: Vec::new(),
            })
            .await;

        assert_eq!(refused, Err(WriteError::Conflict));
    }

    #[tokio::test]
    async fn adds_no_year_while_an_asset_depreciating_in_it_has_a_deleted_account_title() {
        let ledger = ledger();
        let suffix = AccountTitleIdSuffix::new("own").unwrap();
        let own = AssetAccountTitleId::new(suffix);
        let id = AccountTitleId::Asset(own.clone());
        add_account_title(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id.clone(),
            Name::new("測定機器").unwrap(),
            "depreciation",
            Some(TaxCategory::Taxable10),
        )
        .await
        .unwrap();
        let asset = FixedAssetContent {
            account_title_id: own,
            ..machine(day(2027, 1, 1))
        };
        register(&ledger, 1, asset).await.unwrap();
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), id.clone())
            .await
            .unwrap();

        let refused = create_2027(&ledger).await;

        assert_eq!(
            refused,
            Err(CreateFiscalYearError::AccountTitleNotFound(
                AccountTitleNotFoundError { id }
            ))
        );
        assert_eq!(stored(&ledger, TENANT_A, 2027), None);
    }
}
