//! The fixed asset register (固定資産台帳), and booking a fiscal year's
//! depreciation from it as the year's depreciation entry. Only booking writes
//! the entry.
//!
//! A write to the register is refused if it would change what a closed fiscal
//! year's 減価償却費の計算 shows, so a closed year's report always matches its
//! books (ADR 0007).

use chrono::{DateTime, Datelike, Utc};
use domain::account_title::{AccountTitle, AssetLine};
use domain::fiscal_year::{FiscalYear, FiscalYearClosedError, Period};
use domain::fixed_asset::{
    Depreciation, DepreciationMethod, FixedAsset, FixedAssetError, SmallAmountCapExceededError,
    check_small_amount_cap, depreciation, depreciation_entry, depreciation_entry_id,
    depreciation_rows, register_order,
};
use domain::ids::{AccountTitleId, FiscalYearId, FixedAssetId, TenantId};
use domain::standard_account_titles::standard_account_titles;
use domain::transaction::{Transaction, TransactionOrigin};

use crate::change_account_title::AccountTitleNotFoundError;
use crate::generated_transaction::{converge, require_open, slot};
use crate::names::Names;
use crate::ports::{
    Books, ConflictError, FixedAssetWrite, Ledger, OwnItems, StorageError, UpdateError,
};
use crate::principal::{NotAMemberError, Principal};
use crate::record_transaction::{WriteTransactionError, open};

/// The register has no asset with this ID, or it is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetNotFoundError {
    pub id: FixedAssetId,
}

/// The account title is not an asset reported on the 減価償却費の計算 line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleNotDepreciatedError {
    pub id: AccountTitleId,
}

/// Why reading or writing the register was refused. Only writing refuses with
/// anything but `NotAMember` and `Storage`, and only deleting does not refuse
/// with `Invalid` to `SmallAmountCapExceeded`. `FiscalYearClosed` names a
/// closed year whose depreciation the write would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixedAssetsError {
    NotAMember(NotAMemberError),
    NotFound(FixedAssetNotFoundError),
    Invalid(FixedAssetError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    AccountTitleNotDepreciated(AccountTitleNotDepreciatedError),
    SmallAmountCapExceeded(SmallAmountCapExceededError),
    FiscalYearClosed(FiscalYearClosedError),
    Conflict(ConflictError),
    Storage(StorageError),
}

use FixedAssetsError as E;

/// Fixed assets in register order, with the names of their account titles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedFixedAssets {
    pub assets: Vec<FixedAsset>,
    pub names: Names,
}

/// The tenant's fixed assets that are not deleted, disposed ones included.
pub async fn list_fixed_assets<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<NamedFixedAssets, FixedAssetsError> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let mut assets = books.fixed_assets().await.map_err(E::Storage)?.assets;
    assets.sort_by(register_order);
    let own = books.own_items().await.map_err(E::Storage)?;
    Ok(NamedFixedAssets {
        assets,
        names: Names::new(&own),
    })
}

/// Adds `asset`, whose ID the server issued, to the register.
pub async fn register_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    asset: FixedAsset,
) -> Result<NamedFixedAssets, FixedAssetsError> {
    let id = asset.id.clone();
    write(ledger, principal, tenant_id, &id, Change::Register(asset)).await
}

/// Replaces the asset with `asset`'s ID by `asset`, which may record its
/// disposal.
pub async fn correct_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    asset: FixedAsset,
) -> Result<NamedFixedAssets, FixedAssetsError> {
    let id = asset.id.clone();
    write(ledger, principal, tenant_id, &id, Change::Correct(asset)).await
}

/// Soft-deletes asset `id`, one registered by mistake. A disposed asset is
/// corrected with its disposal day instead.
pub async fn delete_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FixedAssetId,
) -> Result<NamedFixedAssets, FixedAssetsError> {
    write(ledger, principal, tenant_id, &id, Change::Delete).await
}

enum Change {
    Register(FixedAsset),
    Correct(FixedAsset),
    Delete,
}

/// Applies `change` to asset `id` and returns the asset as written, refusing
/// it if it would change the depreciation of a closed fiscal year.
async fn write<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: &FixedAssetId,
    change: Change,
) -> Result<NamedFixedAssets, FixedAssetsError> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let register = books.fixed_assets().await.map_err(E::Storage)?;
    let before = register.assets.iter().find(|asset| asset.id == *id);
    let not_found = || E::NotFound(FixedAssetNotFoundError { id: id.clone() });
    let after = match (change, before) {
        // A UUID v4 the server issued is taken only by a retry of this write.
        (Change::Register(_), Some(_)) => return Err(E::Conflict(ConflictError)),
        (Change::Register(asset), None) => Some(asset),
        (Change::Correct(asset), Some(_)) => Some(asset),
        (Change::Delete, Some(_)) => None,
        (Change::Correct(_) | Change::Delete, None) => return Err(not_found()),
    };
    let own = books.own_items().await.map_err(E::Storage)?;
    let stored = books.fiscal_years().await.map_err(E::Storage)?;
    if let Some(asset) = &after {
        asset.validate().map_err(E::Invalid)?;
        depreciated(&own, asset)?;
        if asset.method == DepreciationMethod::SmallAmount {
            let mut assets: Vec<FixedAsset> = register
                .assets
                .iter()
                .filter(|other| other.id != *id)
                .cloned()
                .collect();
            assets.push(asset.clone());
            let periods: Vec<_> = stored.iter().map(FiscalYear::period).collect();
            check_small_amount_cap(&assets, asset.in_service_on.year(), &periods)
                .map_err(E::SmallAmountCapExceeded)?;
        }
    }
    let mut years = Vec::new();
    for year in stored {
        let row = |asset: Option<&FixedAsset>| asset.and_then(|a| depreciation(a, year.period()));
        if row(before) != row(after.as_ref()) {
            years.push(year.into_open().map_err(E::FiscalYearClosed)?);
        }
    }
    let deleted = after.is_none();
    let asset = after.or_else(|| before.cloned()).ok_or_else(not_found)?;
    let write = FixedAssetWrite {
        based_on: register.version,
        asset,
        deleted,
        years,
    };
    books
        .write_fixed_asset(&write)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => E::Conflict(ConflictError),
            UpdateError::Storage(error) => E::Storage(error),
        })?;
    Ok(NamedFixedAssets {
        assets: vec![write.asset],
        names: Names::new(&own),
    })
}

/// Refuses `asset` unless its account title is an asset, standard or the
/// tenant's own and not deleted, reported on the 減価償却費の計算 line.
fn depreciated(own: &OwnItems, asset: &FixedAsset) -> Result<(), FixedAssetsError> {
    let id = AccountTitleId::Asset(asset.account_title_id.clone());
    let own = own
        .account_titles
        .iter()
        .filter(|title| !title.deleted)
        .map(|title| title.value.clone());
    match standard_account_titles()
        .into_iter()
        .chain(own)
        .find(|title| title.id() == id)
    {
        None => Err(E::AccountTitleNotFound(AccountTitleNotFoundError { id })),
        Some(AccountTitle::Asset(title)) if title.line() == AssetLine::Depreciation => Ok(()),
        Some(_) => Err(E::AccountTitleNotDepreciated(
            AccountTitleNotDepreciatedError { id },
        )),
    }
}

/// What booking a fiscal year's depreciation computed and left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookedDepreciation {
    /// The year's 減価償却費の計算.
    pub rows: Vec<Depreciation>,
    /// The year's depreciation entry as the run left it, or `None` when
    /// nothing depreciates and no entry was live.
    pub entry: Option<Transaction>,
    pub names: Names,
}

/// Books open fiscal year `year`'s depreciation, computed from the register,
/// as its depreciation entry: creates the entry, revises it to match, or
/// deletes it once nothing depreciates. A run that finds it matching writes
/// nothing.
pub async fn book_depreciation<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    at: DateTime<Utc>,
) -> Result<BookedDepreciation, WriteTransactionError> {
    let books = open(ledger, principal, tenant_id).await?;
    let year = require_open(&books, year).await?;
    let origin = TransactionOrigin::Depreciation;
    let slot = slot(&books, origin, |n| depreciation_entry_id(year.id(), n)).await?;
    let register = books
        .fixed_assets()
        .await
        .map_err(WriteTransactionError::Storage)?;
    let rows = depreciation_rows(&register.assets, year.period());
    let content = depreciation_entry(year.period(), &rows);
    let own = books
        .own_items()
        .await
        .map_err(WriteTransactionError::Storage)?;
    let by = (principal.user_id().clone(), at);
    let (entry, names) =
        converge(&books, slot, origin, content, year, by, Names::new(&own)).await?;
    Ok(BookedDepreciation { rows, entry, names })
}

/// The 減価償却費の計算 of a year over `period` from the tenant's register.
pub(crate) async fn rows<B: Books>(
    books: &B,
    period: Period,
) -> Result<Vec<Depreciation>, StorageError> {
    let register = books.fixed_assets().await?;
    Ok(depreciation_rows(&register.assets, period))
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::NaiveDate;
    use domain::account_title::{Category, TaxCategory};
    use domain::fixed_asset::UsefulLife;
    use domain::household_apportionment::BusinessShare;
    use domain::ids::{AccountTitleIdSuffix, AssetAccountTitleId, RevisionNumber, UserId};
    use domain::money::{MonetaryAmount, PositiveMonetaryAmount};
    use domain::monthly_summary::{Month, SideTotals};
    use domain::name::Name;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::change_transaction::{delete_transaction, update_transaction};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, open_year, tenant, year_id};
    use crate::record_transaction::TransactionNotManualError;
    use crate::record_transaction::tests::{alice, at, day, id_of, ledger, stored, supplies};

    use FixedAssetsError as F;
    use WriteTransactionError as W;

    fn fixed_asset_id(n: u8) -> FixedAssetId {
        FixedAssetId::new(format!("00000000-0000-4000-8000-0000000fa0{n:02}")).unwrap()
    }

    fn asset_title(name: &str) -> AssetAccountTitleId {
        let AccountTitleId::Asset(id) = id_of(name) else {
            unreachable!("{name} is an asset")
        };
        id
    }

    /// Asset `n`, a 600,000 yen machine for business only, depreciated by
    /// 定額法 over 4 years from `in_service`.
    pub(crate) fn machine(n: u8, in_service: NaiveDate) -> FixedAsset {
        FixedAsset {
            id: fixed_asset_id(n),
            name: Name::new(format!("機械{n}")).unwrap(),
            account_title_id: asset_title("機械装置"),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(600_000).unwrap()).unwrap(),
            method: DepreciationMethod::StraightLine(UsefulLife::new(4).unwrap()),
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    fn small(n: u8, cost: i64) -> FixedAsset {
        FixedAsset {
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(cost).unwrap()).unwrap(),
            method: DepreciationMethod::SmallAmount,
            ..machine(n, day(2026, 5, 1))
        }
    }

    pub(crate) async fn register(
        ledger: &InMemoryLedger,
        asset: FixedAsset,
    ) -> Result<NamedFixedAssets, F> {
        register_fixed_asset(ledger, &alice(), &tenant(TENANT_A), asset).await
    }

    async fn correct(ledger: &InMemoryLedger, asset: FixedAsset) -> Result<NamedFixedAssets, F> {
        correct_fixed_asset(ledger, &alice(), &tenant(TENANT_A), asset).await
    }

    async fn listed(ledger: &InMemoryLedger) -> Vec<FixedAsset> {
        list_fixed_assets(ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap()
            .assets
    }

    async fn book(ledger: &InMemoryLedger) -> Result<BookedDepreciation, W> {
        book_depreciation(ledger, &alice(), &tenant(TENANT_A), year_id(2026), at(9)).await
    }

    /// A ledger with fiscal year 2025, closed, and 2026, open.
    fn closed_2025() -> InMemoryLedger {
        let ledger = ledger();
        let closed = open_year(2025).close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
        ledger
    }

    #[tokio::test]
    async fn registers_corrects_and_deletes_assets_and_lists_them_in_register_order() {
        let ledger = ledger();
        let later = machine(1, day(2026, 6, 1));
        let earlier = machine(2, day(2026, 2, 1));

        let registered = register(&ledger, later.clone()).await.unwrap();
        register(&ledger, earlier.clone()).await.unwrap();
        let both = listed(&ledger).await;
        let disposed = FixedAsset {
            disposed_on: Some(day(2026, 11, 30)),
            ..later.clone()
        };
        correct(&ledger, disposed.clone()).await.unwrap();
        let after_correction = listed(&ledger).await;
        delete_fixed_asset(&ledger, &alice(), &tenant(TENANT_A), earlier.id.clone())
            .await
            .unwrap();
        let after_deletion = listed(&ledger).await;
        let missing = correct(&ledger, earlier.clone()).await;

        assert_eq!(registered.assets, std::slice::from_ref(&later));
        assert_eq!(
            registered.names.account_titles[&id_of("機械装置")],
            "機械装置"
        );
        assert_eq!(both, [earlier.clone(), later]);
        assert_eq!(after_correction, [earlier.clone(), disposed.clone()]);
        assert_eq!(after_deletion, [disposed]);
        assert_eq!(
            missing,
            Err(F::NotFound(FixedAssetNotFoundError { id: earlier.id }))
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_that_is_missing_or_not_on_the_depreciation_line() {
        let ledger = ledger();
        let cash = FixedAsset {
            account_title_id: asset_title("現金"),
            ..machine(1, day(2026, 1, 1))
        };
        let own = AssetAccountTitleId::new(AccountTitleIdSuffix::new("own-1").unwrap());
        let missing = FixedAsset {
            account_title_id: own.clone(),
            ..machine(2, day(2026, 1, 1))
        };

        let not_depreciated = register(&ledger, cash).await;
        let not_found = register(&ledger, missing.clone()).await;
        add_account_title(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            AccountTitleId::new(Category::Asset, AccountTitleIdSuffix::new("own-1").unwrap()),
            Name::new("ソフトウェア").unwrap(),
            "depreciation",
            Some(TaxCategory::Taxable10),
        )
        .await
        .unwrap();
        let own_title = register(&ledger, missing).await;

        assert_eq!(
            not_depreciated,
            Err(F::AccountTitleNotDepreciated(
                AccountTitleNotDepreciatedError {
                    id: id_of("現金")
                }
            ))
        );
        assert_eq!(
            not_found,
            Err(F::AccountTitleNotFound(AccountTitleNotFoundError {
                id: AccountTitleId::Asset(own)
            }))
        );
        assert!(own_title.is_ok());
    }

    #[tokio::test]
    async fn refuses_an_invalid_asset_and_small_amounts_over_the_years_cap() {
        let ledger = ledger();
        let backwards = FixedAsset {
            acquired_on: day(2026, 3, 1),
            ..machine(20, day(2026, 2, 1))
        };
        for n in 1..=10 {
            register(&ledger, small(n, 290_000)).await.unwrap();
        }

        let invalid = register(&ledger, backwards).await;
        let at_cap = register(&ledger, small(11, 100_000)).await;
        let over = register(&ledger, small(12, 100_000)).await;
        let corrected_over = correct(&ledger, small(11, 100_001)).await;

        assert_eq!(
            invalid,
            Err(F::Invalid(FixedAssetError::InServiceBeforeAcquisition {
                acquired_on: day(2026, 3, 1),
                in_service_on: day(2026, 2, 1),
            }))
        );
        assert!(at_cap.is_ok());
        let exceeded = |total| {
            Err(F::SmallAmountCapExceeded(SmallAmountCapExceededError {
                year: 2026,
                total,
                cap: 3_000_000,
            }))
        };
        assert_eq!(over, exceeded(3_100_000));
        assert_eq!(corrected_over, exceeded(3_000_001));
        assert_eq!(listed(&ledger).await.len(), 11);
    }

    #[tokio::test]
    async fn refuses_any_write_that_changes_a_closed_years_depreciation() {
        let ledger = closed_2025();
        let old = machine(1, day(2025, 4, 1));
        let closed = FiscalYearClosedError { id: year_id(2025) };

        let registered = register(&ledger, old.clone()).await;
        ledger.put_fiscal_year(&tenant(TENANT_A), open_year(2025).into());
        register(&ledger, old.clone()).await.unwrap();
        let ledger_closed = open_year(2025).close(UserId::new("bob").unwrap(), at(1));
        ledger.put_fiscal_year(&tenant(TENANT_A), ledger_closed.into());
        let renamed = correct(
            &ledger,
            FixedAsset {
                name: Name::new("旋盤").unwrap(),
                ..old.clone()
            },
        )
        .await;
        let deleted =
            delete_fixed_asset(&ledger, &alice(), &tenant(TENANT_A), old.id.clone()).await;
        let disposed_in_2026 = FixedAsset {
            disposed_on: Some(day(2026, 3, 31)),
            ..old.clone()
        };
        let disposed = correct(&ledger, disposed_in_2026.clone()).await;

        assert_eq!(registered, Err(F::FiscalYearClosed(closed.clone())));
        assert_eq!(renamed, Err(F::FiscalYearClosed(closed.clone())));
        assert_eq!(deleted, Err(F::FiscalYearClosed(closed)));
        assert!(disposed.is_ok());
        assert_eq!(listed(&ledger).await, [disposed_in_2026]);
    }

    /// The entry's ID, revision, whether it is deleted, and its lines as
    /// (debit, account title, amount).
    fn shape(entry: &Transaction) -> (u64, bool, Vec<(bool, AccountTitleId, i64)>) {
        let lines = entry
            .current()
            .content
            .lines()
            .iter()
            .map(|line| match (line.sides.debit(), line.sides.credit()) {
                (Some(side), None) => (true, side.account_title_id(), side.amount().value()),
                (None, Some(side)) => (false, side.account_title_id(), side.amount().value()),
                _ => unreachable!("an entry line has one side"),
            })
            .collect();
        let deleted = matches!(entry, Transaction::Deleted(_));
        (entry.current().number.get(), deleted, lines)
    }

    #[tokio::test]
    async fn books_the_years_depreciation_once_and_converges_after_corrections() {
        let ledger = ledger();
        let car = FixedAsset {
            business_share: BusinessShare::new(60).unwrap(),
            ..machine(1, day(2026, 10, 1))
        };
        register(&ledger, car.clone()).await.unwrap();
        let first_id = depreciation_entry_id(&year_id(2026), 0);

        let first = book(&ledger).await.unwrap();
        let again = book(&ledger).await.unwrap();
        correct(
            &ledger,
            FixedAsset {
                business_share: BusinessShare::new(100).unwrap(),
                ..car.clone()
            },
        )
        .await
        .unwrap();
        let revised = book(&ledger).await.unwrap().entry.unwrap();
        delete_fixed_asset(&ledger, &alice(), &tenant(TENANT_A), car.id.clone())
            .await
            .unwrap();
        let deleted = book(&ledger).await.unwrap().entry.unwrap();
        let nothing = book(&ledger).await.unwrap().entry;
        register(&ledger, machine(2, day(2026, 1, 1)))
            .await
            .unwrap();
        let next = book(&ledger).await.unwrap().entry.unwrap();

        let entry = first.entry.clone().unwrap();
        let (expense, drawings, machinery) =
            (id_of("減価償却費"), id_of("事業主貸"), id_of("機械装置"));
        // 600,000 × 0.250 × 3/12 = 37,500, 60% of it business.
        assert_eq!(
            shape(&entry),
            (
                1,
                false,
                vec![
                    (true, expense.clone(), 22_500),
                    (true, drawings, 15_000),
                    (false, machinery.clone(), 37_500)
                ]
            )
        );
        assert_eq!(
            (entry.id(), entry.origin()),
            (&first_id, TransactionOrigin::Depreciation)
        );
        assert_eq!(entry.current().content.date(), day(2026, 12, 31));
        assert_eq!(first.rows.len(), 1);
        assert_eq!(again.entry, first.entry);
        assert_eq!(
            shape(&revised),
            (
                2,
                false,
                vec![
                    (true, expense.clone(), 37_500),
                    (false, machinery.clone(), 37_500)
                ]
            )
        );
        let (revision, is_deleted, _) = shape(&deleted);
        assert_eq!((revision, is_deleted), (3, true));
        assert_eq!(nothing, None);
        assert_eq!(next.id(), &depreciation_entry_id(&year_id(2026), 1));
        assert_eq!(
            shape(&next).2,
            [(true, expense, 150_000), (false, machinery, 150_000)]
        );
        assert_eq!(stored(&ledger, &first_id).await, Some(deleted));
        let december = ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 12, 1)));
        assert_eq!(
            december[&id_of("機械装置")],
            SideTotals {
                debit: 0,
                credit: 150_000
            }
        );
    }

    #[tokio::test]
    async fn refuses_to_book_a_closed_year_and_a_member_to_change_the_entry() {
        let ledger = ledger();
        register(&ledger, machine(1, day(2026, 1, 1)))
            .await
            .unwrap();
        let entry = book(&ledger).await.unwrap().entry.unwrap();
        let (tenant_id, id) = (tenant(TENANT_A), entry.id().clone());
        let base = RevisionNumber::FIRST;

        let updated = update_transaction(
            &ledger,
            &alice(),
            &tenant_id,
            id.clone(),
            base,
            supplies(day(2026, 12, 31), 1),
            at(10),
        )
        .await;
        let deleted =
            delete_transaction(&ledger, &alice(), &tenant_id, id.clone(), base, at(10)).await;
        let closed = open_year(2026).close(UserId::new("bob").unwrap(), at(11));
        ledger.put_fiscal_year(&tenant_id, closed.into());
        let booked = book(&ledger).await;

        let not_manual = Err(W::NotManual(TransactionNotManualError {
            id: id.clone(),
            origin: TransactionOrigin::Depreciation,
        }));
        assert_eq!(updated, not_manual);
        assert_eq!(deleted, not_manual);
        assert_eq!(
            booked,
            Err(W::FiscalYearClosed(FiscalYearClosedError {
                id: year_id(2026)
            }))
        );
        assert_eq!(stored(&ledger, &id).await, Some(entry));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let tenant_b = tenant(TENANT_B);

        let listed = list_fixed_assets(&ledger, &alice(), &tenant_b).await;
        let registered =
            register_fixed_asset(&ledger, &alice(), &tenant_b, machine(1, day(2026, 1, 1))).await;
        let booked = book_depreciation(&ledger, &alice(), &tenant_b, year_id(2026), at(9)).await;

        let not_a_member = NotAMemberError {
            tenant_id: tenant_b,
        };
        assert_eq!(listed, Err(F::NotAMember(not_a_member.clone())));
        assert_eq!(registered, Err(F::NotAMember(not_a_member.clone())));
        assert_eq!(booked, Err(W::NotAMember(not_a_member)));
        assert!(ledger.opened().is_empty());
    }
}
