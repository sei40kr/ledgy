use domain::fiscal_year::{OpenFiscalYear, Period};
use domain::fixed_asset::{
    Depreciation, DepreciationEntryError, FixedAsset, depreciation_entry, depreciation_rows,
};
use domain::ids::{FiscalYearId, TenantId};
use domain::transaction::TransactionContent;

use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::ports::{Books, DepreciationEntry, FixedAssetRegisterWrite, Ledger};
use crate::principal::Principal;
use crate::record_transaction::{WriteTransactionError, open, shared_refusal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookedDepreciation {
    pub rows: Vec<Depreciation>,
    pub entry: Option<TransactionContent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepreciationNotBookableError {
    pub period: Period,
    pub error: DepreciationEntryError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookDepreciationError {
    FiscalYearNotFound(FiscalYearNotFoundError),
    NotBookable(DepreciationNotBookableError),
    Write(WriteTransactionError),
}

pub async fn book_depreciation<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<BookedDepreciation, BookDepreciationError> {
    use BookDepreciationError as E;
    let books = open(ledger, principal, tenant_id).await.map_err(E::Write)?;
    let year = books
        .fiscal_year(&year)
        .await
        .map_err(|error| E::Write(WriteTransactionError::Storage(error)))?
        .ok_or(E::FiscalYearNotFound(FiscalYearNotFoundError { id: year }))?
        .into_open()
        .map_err(|error| E::Write(WriteTransactionError::FiscalYearClosed(error)))?;
    let register = books
        .fixed_assets()
        .await
        .map_err(|error| E::Write(WriteTransactionError::Storage(error)))?;
    let rows = depreciation_rows(&register.assets, year.period());
    let entry = entry_for(year, &rows).map_err(E::NotBookable)?;
    let content = entry.content.clone();
    let write = FixedAssetRegisterWrite {
        register,
        changed_asset: None,
        depreciation_entries: vec![entry],
    };
    match books.write_fixed_asset_register(&write).await {
        Ok(()) => Ok(BookedDepreciation {
            rows,
            entry: content,
        }),
        Err(error) => Err(E::Write(shared_refusal(&books, error).await)),
    }
}

pub(crate) fn entries_for(
    years: Vec<OpenFiscalYear>,
    assets: &[FixedAsset],
) -> Result<Vec<DepreciationEntry>, DepreciationNotBookableError> {
    years
        .into_iter()
        .map(|year| {
            let rows = depreciation_rows(assets, year.period());
            entry_for(year, &rows)
        })
        .collect()
}

pub(crate) fn entry_for(
    year: OpenFiscalYear,
    rows: &[Depreciation],
) -> Result<DepreciationEntry, DepreciationNotBookableError> {
    match depreciation_entry(year.period(), rows) {
        Ok(content) => Ok(DepreciationEntry { year, content }),
        Err(error) => Err(DepreciationNotBookableError {
            period: year.period(),
            error,
        }),
    }
}

#[cfg(test)]
mod tests {
    use domain::business_share::BusinessShare;
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYearClosedError};
    use domain::fixed_asset::FixedAssetContent;
    use domain::ids::UserId;
    use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals};

    use super::*;
    use crate::change_fixed_asset::{correct_fixed_asset, delete_fixed_asset};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, calendar_year, open_year, tenant, year_id};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{alice, at, day, id_of, ledger};
    use crate::register_fixed_asset::tests::{fixed_asset_id, machine, register};

    async fn book(
        ledger: &InMemoryLedger,
        year: i32,
    ) -> Result<BookedDepreciation, BookDepreciationError> {
        let year = year_id(year);
        book_depreciation(ledger, &alice(), &tenant(TENANT_A), year).await
    }

    fn open_2027(ledger: &InMemoryLedger) {
        let year = open_year(2027);
        ledger.put_fiscal_year(&tenant(TENANT_A), year.into());
    }

    fn december(ledger: &InMemoryLedger) -> AccountTitleTotals {
        december_of(ledger, 2026)
    }

    fn december_of(ledger: &InMemoryLedger, year: i32) -> AccountTitleTotals {
        ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(year, 12, 1)))
    }

    fn wholly_business(amount: i64) -> AccountTitleTotals {
        AccountTitleTotals::from([
            (id_of("減価償却費"), debit(amount)),
            (id_of("機械装置"), credit(amount)),
        ])
    }

    fn debit(debit: i64) -> SideTotals {
        SideTotals { debit, credit: 0 }
    }

    fn credit(credit: i64) -> SideTotals {
        SideTotals { debit: 0, credit }
    }

    fn car(business_share: u64) -> FixedAssetContent {
        FixedAssetContent {
            business_share: BusinessShare::new(business_share).unwrap(),
            ..machine(day(2026, 10, 1))
        }
    }

    #[tokio::test]
    async fn books_the_business_part_as_expense_and_the_rest_as_drawings() {
        let ledger = ledger();
        register(&ledger, 1, car(60)).await.unwrap();

        let booked = book(&ledger, 2026).await.unwrap();

        assert_eq!(booked.rows.len(), 1);
        assert_eq!(booked.entry.unwrap().date(), day(2026, 12, 31));
        assert_eq!(
            december(&ledger),
            AccountTitleTotals::from([
                (id_of("減価償却費"), debit(22_500)),
                (id_of("事業主貸"), debit(15_000)),
                (id_of("機械装置"), credit(37_500)),
            ])
        );
    }

    #[tokio::test]
    async fn splits_an_assets_depreciation_between_the_years_its_months_fall_in() {
        let ledger = InMemoryLedger::default();
        for (id, first_day, last_day) in [
            (2025, day(2026, 1, 1), day(2026, 11, 30)),
            (2026, day(2026, 12, 1), day(2027, 6, 30)),
        ] {
            let period = Period::new(first_day, last_day).unwrap();
            let year = OpenFiscalYear::new(year_id(id), period, ConsumptionTaxMethod::Exempt);
            ledger.put_fiscal_year(&tenant(TENANT_A), year.into());
        }

        register(&ledger, 1, car(100)).await.unwrap();

        let booked_in =
            |year, month| ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(year, month, 1)));
        assert_eq!(booked_in(2026, 11), wholly_business(25_000));
        assert_eq!(booked_in(2026, 12), AccountTitleTotals::new());
        assert_eq!(booked_in(2027, 6), wholly_business(87_500));
    }

    #[tokio::test]
    async fn books_a_year_once_however_often_it_runs() {
        let ledger = ledger();
        register(&ledger, 1, car(60)).await.unwrap();

        let first = book(&ledger, 2026).await;
        let after_first = december(&ledger);
        let again = book(&ledger, 2026).await;

        assert_eq!(again, first);
        assert_eq!(december(&ledger), after_first);
    }

    #[tokio::test]
    async fn every_open_years_entry_follows_the_register_without_being_booked() {
        let ledger = ledger();
        open_2027(&ledger);
        let (tenant_id, id) = (tenant(TENANT_A), fixed_asset_id(1));
        let totals = || (december_of(&ledger, 2026), december_of(&ledger, 2027));

        register(&ledger, 1, car(100)).await.unwrap();
        let registered = totals();
        register(&ledger, 2, car(100)).await.unwrap();
        let second_registered = totals();
        let disposed = FixedAssetContent {
            disposed_on: Some(day(2027, 6, 30)),
            ..car(100)
        };
        correct_fixed_asset(&ledger, &alice(), &tenant_id, id.clone(), disposed)
            .await
            .unwrap();
        let corrected = totals();
        delete_fixed_asset(&ledger, &alice(), &tenant_id, &id)
            .await
            .unwrap();
        let first_deleted = totals();
        delete_fixed_asset(&ledger, &alice(), &tenant_id, &fixed_asset_id(2))
            .await
            .unwrap();
        let emptied = totals();

        let both = |in_2026, in_2027| (wholly_business(in_2026), wholly_business(in_2027));
        assert_eq!(registered, both(37_500, 150_000));
        assert_eq!(second_registered, both(75_000, 300_000));
        assert_eq!(corrected, both(75_000, 225_000));
        assert_eq!(first_deleted, both(37_500, 150_000));
        assert_eq!(emptied, Default::default());
    }

    #[tokio::test]
    async fn books_a_year_that_has_no_entry_yet() {
        let ledger = ledger();
        register(&ledger, 1, car(100)).await.unwrap();
        open_2027(&ledger);
        let before = december_of(&ledger, 2027);

        book(&ledger, 2027).await.unwrap();

        assert_eq!(before, AccountTitleTotals::new());
        assert_eq!(december_of(&ledger, 2027), wholly_business(150_000));
    }

    #[tokio::test]
    async fn refuses_a_year_that_is_closed_or_does_not_exist() {
        let ledger = ledger();
        register(&ledger, 1, car(100)).await.unwrap();
        let open = open_year(2026);
        let closed = open.close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
        let booked = december(&ledger);

        let refused = |error| Err(BookDepreciationError::Write(error));
        assert_eq!(
            book(&ledger, 2026).await,
            refused(WriteTransactionError::FiscalYearClosed(
                FiscalYearClosedError {
                    period: calendar_year(2026)
                }
            ))
        );
        assert_eq!(
            book(&ledger, 2027).await,
            Err(BookDepreciationError::FiscalYearNotFound(
                FiscalYearNotFoundError { id: year_id(2027) }
            ))
        );
        assert_eq!(december(&ledger), booked);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_b, year) = (tenant(TENANT_B), year_id(2026));

        let refused = book_depreciation(&ledger, &alice(), &tenant_b, year).await;

        assert_eq!(
            refused,
            Err(BookDepreciationError::Write(
                WriteTransactionError::NotAMember(NotAMemberError {
                    tenant_id: tenant_b
                })
            ))
        );
        assert!(ledger.opened().is_empty());
    }
}
