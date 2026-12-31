use domain::account_title::{AccountTitle, AssetLine};
use domain::fiscal_year::{FiscalYearClosedError, OpenFiscalYear};
use domain::fixed_asset::{
    DepreciationMethod, FixedAsset, FixedAssetContent, FixedAssetError,
    SmallAmountCapExceededError, check_small_amount_cap, depreciation,
};
use domain::ids::{AccountTitleId, FiscalYearId, FixedAssetId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::ports::{
    Books, ConflictError, FixedAssetRegister, FixedAssetWrite, Ledger, StorageError, UpdateError,
};
use crate::principal::{NotAMemberError, Principal};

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

/// Why a write to the register was refused. Registering never refuses with
/// `NotFound`, and deleting with none of `Invalid` to
/// `SmallAmountCapExceeded`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFixedAssetError {
    NotAMember(NotAMemberError),
    NotFound(FixedAssetNotFoundError),
    Invalid(FixedAssetError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    AccountTitleNotDepreciated(AccountTitleNotDepreciatedError),
    SmallAmountCapExceeded(SmallAmountCapExceededError),
    /// The write would change the depreciation of this closed year.
    FiscalYearClosed(FiscalYearClosedError),
    Conflict(ConflictError),
    Storage(StorageError),
}

use WriteFixedAssetError as E;

pub async fn register_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FixedAssetId,
    content: FixedAssetContent,
) -> Result<FixedAsset, WriteFixedAssetError> {
    let books = open(ledger, principal, tenant_id).await?;
    let register = books.fixed_assets().await.map_err(E::Storage)?;
    if find(&register, &id).is_ok() {
        return Err(E::Conflict(ConflictError));
    }
    let asset = FixedAsset::new(id, content).map_err(E::Invalid)?;
    check(&books, &register, &asset).await?;
    let years = changed_years(&books, None, Some(&asset)).await?;
    write(&books, &register, asset, false, years).await
}

pub(crate) async fn open<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<L::Books, E> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    ledger.open(&access).await.map_err(E::Storage)
}

pub(crate) fn find<'a>(
    register: &'a FixedAssetRegister,
    id: &FixedAssetId,
) -> Result<&'a FixedAsset, E> {
    register
        .assets
        .iter()
        .find(|asset| asset.id() == id)
        .ok_or_else(|| E::NotFound(FixedAssetNotFoundError { id: id.clone() }))
}

/// Refuses `asset` if its account title is not one to depreciate, or if the
/// register with `asset` in it exceeds the 少額減価償却資産 cap.
pub(crate) async fn check<B: Books>(
    books: &B,
    register: &FixedAssetRegister,
    asset: &FixedAsset,
) -> Result<(), E> {
    let content = asset.content();
    let id = AccountTitleId::Asset(content.account_title_id.clone());
    let own = books.account_titles().await.map_err(E::Storage)?;
    match standard_account_titles()
        .into_iter()
        .chain(own)
        .find(|account_title| account_title.id() == id)
    {
        Some(AccountTitle::Asset(title)) if title.line() == AssetLine::Depreciation => {}
        Some(_) => {
            return Err(E::AccountTitleNotDepreciated(
                AccountTitleNotDepreciatedError { id },
            ));
        }
        None => return Err(E::AccountTitleNotFound(AccountTitleNotFoundError { id })),
    }
    if content.method != DepreciationMethod::SmallAmount {
        return Ok(());
    }
    let others = register
        .assets
        .iter()
        .filter(|other| other.id() != asset.id());
    let assets: Vec<FixedAsset> = others.chain([asset]).cloned().collect();
    check_small_amount_cap(&assets, FiscalYearId::of(content.in_service_on))
        .map_err(E::SmallAmountCapExceeded)
}

/// The fiscal years whose depreciation differs between `before` and `after`.
/// Refuses a closed one, so what it booked always matches the register.
pub(crate) async fn changed_years<B: Books>(
    books: &B,
    before: Option<&FixedAsset>,
    after: Option<&FixedAsset>,
) -> Result<Vec<OpenFiscalYear>, E> {
    let years = books.fiscal_years().await.map_err(E::Storage)?;
    years
        .into_iter()
        .filter(|year| {
            let row = |asset: Option<&FixedAsset>| asset.and_then(|a| depreciation(a, year.id()));
            row(before) != row(after)
        })
        .map(|year| year.into_open().map_err(E::FiscalYearClosed))
        .collect()
}

pub(crate) async fn write<B: Books>(
    books: &B,
    register: &FixedAssetRegister,
    asset: FixedAsset,
    deleted: bool,
    years: Vec<OpenFiscalYear>,
) -> Result<FixedAsset, E> {
    let write = FixedAssetWrite {
        based_on: register.version,
        asset,
        deleted,
        years,
    };
    match books.write_fixed_asset(&write).await {
        Ok(()) => Ok(write.asset),
        Err(UpdateError::Conflict) => Err(E::Conflict(ConflictError)),
        Err(UpdateError::Storage(error)) => Err(E::Storage(error)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::NaiveDate;
    use domain::account_title::{Category, TaxCategory};
    use domain::fixed_asset::{BusinessShare, FixedAssetKind, UsefulLife};
    use domain::ids::{AccountTitleIdSuffix, AssetAccountTitleId};
    use domain::name::Name;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::list_fixed_assets::list_fixed_assets;
    use crate::record_transaction::tests::{alice, day, id_of, ledger, yen};

    pub(crate) fn fixed_asset_id(n: u8) -> FixedAssetId {
        FixedAssetId::new(format!("00000000-0000-4000-8000-0000000fa0{n:02}")).unwrap()
    }

    fn asset_title(name: &str) -> AssetAccountTitleId {
        let AccountTitleId::Asset(id) = id_of(name) else {
            unreachable!("{name} is an asset")
        };
        id
    }

    /// A 600,000 yen machine for business only, depreciated by 定額法 over 4
    /// years from `in_service`.
    pub(crate) fn machine(in_service: NaiveDate) -> FixedAssetContent {
        FixedAssetContent {
            name: Name::new("旋盤").unwrap(),
            kind: FixedAssetKind::Equipment,
            account_title_id: asset_title("機械装置"),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: yen(600_000),
            method: DepreciationMethod::StraightLine(UsefulLife::new(4).unwrap()),
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    pub(crate) fn small(cost: i64) -> FixedAssetContent {
        FixedAssetContent {
            cost: yen(cost),
            method: DepreciationMethod::SmallAmount,
            ..machine(day(2026, 5, 1))
        }
    }

    pub(crate) async fn register(
        ledger: &InMemoryLedger,
        n: u8,
        content: FixedAssetContent,
    ) -> Result<FixedAsset, E> {
        let id = fixed_asset_id(n);
        register_fixed_asset(ledger, &alice(), &tenant(TENANT_A), id, content).await
    }

    pub(crate) async fn listed(ledger: &InMemoryLedger) -> Vec<FixedAsset> {
        list_fixed_assets(ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn registers_an_asset() {
        let ledger = ledger();

        let registered = register(&ledger, 1, machine(day(2026, 6, 1)))
            .await
            .unwrap();

        assert_eq!(registered.content(), &machine(day(2026, 6, 1)));
        assert_eq!(listed(&ledger).await, [registered]);
    }

    #[tokio::test]
    async fn refuses_an_id_the_register_has() {
        let ledger = ledger();
        let first = register(&ledger, 1, machine(day(2026, 6, 1)))
            .await
            .unwrap();

        let second = register(&ledger, 1, machine(day(2026, 7, 1))).await;

        assert_eq!(second, Err(E::Conflict(ConflictError)));
        assert_eq!(listed(&ledger).await, [first]);
    }

    #[tokio::test]
    async fn refuses_an_asset_the_rules_do_not_allow() {
        let ledger = ledger();
        let backwards = FixedAssetContent {
            acquired_on: day(2026, 3, 1),
            ..machine(day(2026, 2, 1))
        };

        let refused = register(&ledger, 1, backwards).await;

        assert_eq!(
            refused,
            Err(E::Invalid(FixedAssetError::InServiceBeforeAcquisition {
                acquired_on: day(2026, 3, 1),
                in_service_on: day(2026, 2, 1),
            }))
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_that_is_missing_or_not_depreciated() {
        let ledger = ledger();
        let cash = FixedAssetContent {
            account_title_id: asset_title("現金"),
            ..machine(day(2026, 1, 1))
        };
        let suffix = AccountTitleIdSuffix::new("own-1").unwrap();
        let own = FixedAssetContent {
            account_title_id: AssetAccountTitleId::new(suffix.clone()),
            ..machine(day(2026, 1, 1))
        };
        let own_id = AccountTitleId::new(Category::Asset, suffix);

        let not_depreciated = register(&ledger, 1, cash).await;
        let not_found = register(&ledger, 2, own.clone()).await;
        add_account_title(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            own_id.clone(),
            Name::new("ソフトウェア").unwrap(),
            "depreciation",
            Some(TaxCategory::Taxable10),
        )
        .await
        .unwrap();
        let added = register(&ledger, 2, own).await;

        assert_eq!(
            not_depreciated,
            Err(E::AccountTitleNotDepreciated(
                AccountTitleNotDepreciatedError {
                    id: id_of("現金")
                }
            ))
        );
        assert_eq!(
            not_found,
            Err(E::AccountTitleNotFound(AccountTitleNotFoundError {
                id: own_id
            }))
        );
        assert!(added.is_ok());
    }

    #[tokio::test]
    async fn refuses_small_amount_assets_over_the_years_cap() {
        let ledger = ledger();
        for n in 1..=10 {
            register(&ledger, n, small(290_000)).await.unwrap();
        }

        let at_cap = register(&ledger, 11, small(100_000)).await;
        let over = register(&ledger, 12, small(100_000)).await;

        assert!(at_cap.is_ok());
        assert_eq!(
            over,
            Err(E::SmallAmountCapExceeded(SmallAmountCapExceededError {
                year: FiscalYearId::new(2026),
                total: 3_100_000,
                cap: 3_000_000,
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_b, id) = (tenant(TENANT_B), fixed_asset_id(1));

        let refused =
            register_fixed_asset(&ledger, &alice(), &tenant_b, id, machine(day(2026, 1, 1))).await;

        assert_eq!(
            refused,
            Err(E::NotAMember(NotAMemberError {
                tenant_id: tenant_b
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
