use domain::account_title::{AccountTitle, AssetLine};
use domain::fiscal_year::{FiscalYearClosedError, OpenFiscalYear};
use domain::fixed_asset::{
    DepreciationMethod, FixedAsset, FixedAssetContent, FixedAssetError,
    SmallAmountCapExceededError, check_full_year_small_amount_cap, depreciation,
};
use domain::ids::{AccountTitleId, FiscalYearId, FixedAssetId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::book_depreciation::{DepreciationNotBookableError, entries_for};
use crate::change_account_title::AccountTitleNotFoundError;
use crate::ports::{
    Books, ConflictError, FixedAssetRegister, FixedAssetRegisterWrite, FixedAssetWrite, Ledger,
    StorageError, WriteError,
};
use crate::principal::{NotAMemberError, Principal};
use crate::record_transaction::TooManyChangesError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetNotFoundError {
    pub id: FixedAssetId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleNotDepreciatedError {
    pub id: AccountTitleId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteFixedAssetError {
    NotAMember(NotAMemberError),
    NotFound(FixedAssetNotFoundError),
    Invalid(FixedAssetError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    AccountTitleNotDepreciated(AccountTitleNotDepreciatedError),
    SmallAmountCapExceeded(SmallAmountCapExceededError),
    FiscalYearClosed(FiscalYearClosedError),
    DepreciationNotBookable(DepreciationNotBookableError),
    TooManyChanges(TooManyChangesError),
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
    check_account_title_depreciates(&books, &asset).await?;
    check_small_amount_cap_with(&register, &asset)?;
    write(&books, &register, asset, false).await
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

pub(crate) async fn check_account_title_depreciates<B: Books>(
    books: &B,
    asset: &FixedAsset,
) -> Result<(), E> {
    let id = AccountTitleId::Asset(asset.content().account_title_id.clone());
    let own = books.account_titles().await.map_err(E::Storage)?;
    match standard_account_titles()
        .into_iter()
        .chain(own)
        .find(|account_title| account_title.id() == id)
    {
        Some(AccountTitle::Asset(title)) if title.line() == AssetLine::Depreciation => Ok(()),
        Some(_) => Err(E::AccountTitleNotDepreciated(
            AccountTitleNotDepreciatedError { id },
        )),
        None => Err(E::AccountTitleNotFound(AccountTitleNotFoundError { id })),
    }
}

pub(crate) fn check_small_amount_cap_with(
    register: &FixedAssetRegister,
    asset: &FixedAsset,
) -> Result<(), E> {
    let content = asset.content();
    if content.method() != DepreciationMethod::SmallAmount {
        return Ok(());
    }
    let assets = assets_after(register, asset, false);
    check_full_year_small_amount_cap(&assets, FiscalYearId::of(content.in_service_on))
        .map_err(E::SmallAmountCapExceeded)
}

fn assets_after(
    register: &FixedAssetRegister,
    asset: &FixedAsset,
    deleted: bool,
) -> Vec<FixedAsset> {
    let others = register
        .assets
        .iter()
        .filter(|other| other.id() != asset.id());
    others.chain((!deleted).then_some(asset)).cloned().collect()
}

async fn open_changed_years<B: Books>(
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
) -> Result<FixedAsset, E> {
    let before = find(register, asset.id()).ok();
    let after = (!deleted).then_some(&asset);
    let years = open_changed_years(books, before, after).await?;
    let assets = assets_after(register, &asset, deleted);
    let write = FixedAssetRegisterWrite {
        based_on_version: register.version,
        changed_asset: Some(FixedAssetWrite {
            asset: asset.clone(),
            deleted,
        }),
        depreciation_entries: entries_for(years, &assets).map_err(E::DepreciationNotBookable)?,
    };
    match books.write_fixed_asset_register(&write).await {
        Ok(()) => Ok(asset),
        Err(error) => Err(refusal(error)),
    }
}

fn refusal(error: WriteError) -> E {
    match error {
        WriteError::AccountTitleDeleted(id) => {
            E::AccountTitleNotFound(AccountTitleNotFoundError { id })
        }
        WriteError::TooLarge => E::TooManyChanges(TooManyChangesError),
        WriteError::Storage(error) => E::Storage(error),
        WriteError::Exists
        | WriteError::Stale
        | WriteError::FiscalYearChanged(_)
        | WriteError::PartnerDeleted(_)
        | WriteError::TagDeleted(_)
        | WriteError::SupportingDocumentDeleted(_)
        | WriteError::Conflict => E::Conflict(ConflictError),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use chrono::NaiveDate;
    use domain::account_title::{Category, TaxCategory};
    use domain::fixed_asset::{BusinessShare, KindAndMethod, TangibleKind, UsefulLife};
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

    pub(crate) fn machine(in_service: NaiveDate) -> FixedAssetContent {
        FixedAssetContent {
            name: Name::new("旋盤").unwrap(),
            kind_and_method: KindAndMethod::Tangible(
                TangibleKind::Equipment,
                DepreciationMethod::StraightLine(UsefulLife::new(4).unwrap()),
            ),
            account_title_id: asset_title("機械装置"),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: yen(600_000),
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    pub(crate) fn small(cost: i64) -> FixedAssetContent {
        FixedAssetContent {
            cost: yen(cost),
            kind_and_method: KindAndMethod::Tangible(
                TangibleKind::Equipment,
                DepreciationMethod::SmallAmount,
            ),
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
