use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Months, NaiveDate};

use crate::account_title::PurchaseTaxCategory;
use crate::depreciation_rates::{DecliningBalanceRates, DepreciationRate, rates};
use crate::ids::{AssetAccountTitleId, FiscalYearId, FixedAssetId};
use crate::money::{MonetaryAmount, MonetaryAmountOutOfRangeError, PositiveMonetaryAmount};
use crate::name::Name;
use crate::spelling::spellings;
use crate::standard_account_titles::{depreciation_expense_id, owner_drawings_id};
use crate::transaction::{Line, LineSides, Side, TransactionContent, TransactionContentError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedAssetKind {
    Building,
    BuildingImprovement,
    Structure,
    Equipment,
    Intangible,
}

spellings!(FixedAssetKind {
    Building => "building",
    BuildingImprovement => "buildingImprovement",
    Structure => "structure",
    Equipment => "equipment",
    Intangible => "intangible",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TangibleKind {
    Building,
    BuildingImprovement,
    Structure,
    Equipment,
}

impl From<TangibleKind> for FixedAssetKind {
    fn from(kind: TangibleKind) -> Self {
        match kind {
            TangibleKind::Building => Self::Building,
            TangibleKind::BuildingImprovement => Self::BuildingImprovement,
            TangibleKind::Structure => Self::Structure,
            TangibleKind::Equipment => Self::Equipment,
        }
    }
}

impl TangibleKind {
    /// 所得税法施行令120条 and 120条の2.
    fn allows_declining_balance(self, acquired_on: NaiveDate) -> bool {
        match self {
            Self::Building => acquired_on < day(1998, 4, 1),
            Self::BuildingImprovement | Self::Structure => acquired_on < day(2016, 4, 1),
            Self::Equipment => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsefulLife(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsefulLifeOutOfRangeError {
    pub years: u64,
}

impl UsefulLife {
    pub const MIN: u8 = 2;
    pub const MAX: u8 = 100;

    pub fn new(years: u64) -> Result<Self, UsefulLifeOutOfRangeError> {
        u8::try_from(years)
            .ok()
            .filter(|years| (Self::MIN..=Self::MAX).contains(years))
            .map(Self)
            .ok_or(UsefulLifeOutOfRangeError { years })
    }

    pub fn years(self) -> u8 {
        self.0
    }

    /// 所得税法施行令85条.
    fn while_idle(self) -> Self {
        let years = u16::from(self.0) * 3 / 2;
        Self(u8::try_from(years).map_or(Self::MAX, |years| years.min(Self::MAX)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DepreciationMethod {
    StraightLine(UsefulLife),
    DecliningBalance(UsefulLife),
    LumpSum,
    SmallAmount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MethodKind {
    StraightLine,
    DecliningBalance,
    LumpSum,
    SmallAmount,
}

spellings!(MethodKind {
    StraightLine => "straightLine",
    DecliningBalance => "decliningBalance",
    LumpSum => "lumpSum",
    SmallAmount => "smallAmount",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsefulLifeMismatchError {
    Missing(MethodKind),
    Unused(MethodKind),
}

impl DepreciationMethod {
    pub fn new(
        kind: MethodKind,
        useful_life: Option<UsefulLife>,
    ) -> Result<Self, UsefulLifeMismatchError> {
        match (kind, useful_life) {
            (MethodKind::StraightLine, Some(life)) => Ok(Self::StraightLine(life)),
            (MethodKind::DecliningBalance, Some(life)) => Ok(Self::DecliningBalance(life)),
            (MethodKind::LumpSum, None) => Ok(Self::LumpSum),
            (MethodKind::SmallAmount, None) => Ok(Self::SmallAmount),
            (kind, None) => Err(UsefulLifeMismatchError::Missing(kind)),
            (kind, Some(_)) => Err(UsefulLifeMismatchError::Unused(kind)),
        }
    }

    pub fn kind(self) -> MethodKind {
        match self {
            Self::StraightLine(_) => MethodKind::StraightLine,
            Self::DecliningBalance(_) => MethodKind::DecliningBalance,
            Self::LumpSum => MethodKind::LumpSum,
            Self::SmallAmount => MethodKind::SmallAmount,
        }
    }

    pub fn useful_life(self) -> Option<UsefulLife> {
        match self {
            Self::StraightLine(life) | Self::DecliningBalance(life) => Some(life),
            Self::LumpSum | Self::SmallAmount => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntangibleDepreciationMethod {
    StraightLine(UsefulLife),
    LumpSum,
    SmallAmount,
}

impl From<IntangibleDepreciationMethod> for DepreciationMethod {
    fn from(method: IntangibleDepreciationMethod) -> Self {
        match method {
            IntangibleDepreciationMethod::StraightLine(life) => Self::StraightLine(life),
            IntangibleDepreciationMethod::LumpSum => Self::LumpSum,
            IntangibleDepreciationMethod::SmallAmount => Self::SmallAmount,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KindAndMethod {
    Tangible(TangibleKind, DepreciationMethod),
    Intangible(IntangibleDepreciationMethod),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntangibleDecliningBalanceError;

impl KindAndMethod {
    pub fn new(
        kind: FixedAssetKind,
        method: DepreciationMethod,
    ) -> Result<Self, IntangibleDecliningBalanceError> {
        let tangible = |kind| Ok(Self::Tangible(kind, method));
        match kind {
            FixedAssetKind::Building => tangible(TangibleKind::Building),
            FixedAssetKind::BuildingImprovement => tangible(TangibleKind::BuildingImprovement),
            FixedAssetKind::Structure => tangible(TangibleKind::Structure),
            FixedAssetKind::Equipment => tangible(TangibleKind::Equipment),
            FixedAssetKind::Intangible => match method {
                DepreciationMethod::StraightLine(life) => {
                    Ok(IntangibleDepreciationMethod::StraightLine(life))
                }
                DepreciationMethod::DecliningBalance(_) => Err(IntangibleDecliningBalanceError),
                DepreciationMethod::LumpSum => Ok(IntangibleDepreciationMethod::LumpSum),
                DepreciationMethod::SmallAmount => Ok(IntangibleDepreciationMethod::SmallAmount),
            }
            .map(Self::Intangible),
        }
    }

    pub fn kind(self) -> FixedAssetKind {
        match self {
            Self::Tangible(kind, _) => kind.into(),
            Self::Intangible(_) => FixedAssetKind::Intangible,
        }
    }

    pub fn method(self) -> DepreciationMethod {
        match self {
            Self::Tangible(_, method) => method,
            Self::Intangible(method) => method.into(),
        }
    }

    fn is_tangible(self) -> bool {
        match self {
            Self::Tangible(..) => true,
            Self::Intangible(_) => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BusinessShare(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusinessShareOutOfRangeError {
    pub percent: u64,
}

impl BusinessShare {
    pub fn new(percent: u64) -> Result<Self, BusinessShareOutOfRangeError> {
        u8::try_from(percent)
            .ok()
            .filter(|percent| *percent <= 100)
            .map(Self)
            .ok_or(BusinessShareOutOfRangeError { percent })
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetContent {
    pub name: Name,
    pub kind_and_method: KindAndMethod,
    pub account_title_id: AssetAccountTitleId,
    pub acquired_on: NaiveDate,
    pub in_service_on: NaiveDate,
    pub cost: PositiveMonetaryAmount,
    pub business_share: BusinessShare,
    pub disposed_on: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAsset {
    id: FixedAssetId,
    content: FixedAssetContent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedAssetError {
    InServiceBeforeAcquisition {
        acquired_on: NaiveDate,
        in_service_on: NaiveDate,
    },
    DisposedBeforeInService {
        in_service_on: NaiveDate,
        disposed_on: NaiveDate,
    },
    DecliningBalanceNotAllowed {
        kind: TangibleKind,
        acquired_on: NaiveDate,
    },
    SmallAmountNotInForce {
        acquired_on: NaiveDate,
        from: NaiveDate,
        until: NaiveDate,
    },
    CostOutOfRange {
        method: MethodKind,
        cost: i64,
        min: i64,
        below: i64,
    },
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("a valid date")
}

impl FixedAsset {
    pub fn new(id: FixedAssetId, content: FixedAssetContent) -> Result<Self, FixedAssetError> {
        content.check()?;
        Ok(Self { id, content })
    }

    pub fn id(&self) -> &FixedAssetId {
        &self.id
    }

    pub fn content(&self) -> &FixedAssetContent {
        &self.content
    }
}

impl FixedAssetContent {
    fn check(&self) -> Result<(), FixedAssetError> {
        let (acquired_on, in_service_on) = (self.acquired_on, self.in_service_on);
        if in_service_on < acquired_on {
            return Err(FixedAssetError::InServiceBeforeAcquisition {
                acquired_on,
                in_service_on,
            });
        }
        if let Some(disposed_on) = self.disposed_on.filter(|d| *d < in_service_on) {
            return Err(FixedAssetError::DisposedBeforeInService {
                in_service_on,
                disposed_on,
            });
        }
        if let KindAndMethod::Tangible(kind, DepreciationMethod::DecliningBalance(_)) =
            self.kind_and_method
            && !kind.allows_declining_balance(acquired_on)
        {
            return Err(FixedAssetError::DecliningBalanceNotAllowed { kind, acquired_on });
        }
        let method = self.method().kind();
        // 租税特別措置法28条の2.
        let (from, until) = (day(2006, 4, 1), day(2029, 3, 31));
        if method == MethodKind::SmallAmount && !(from..=until).contains(&acquired_on) {
            return Err(FixedAssetError::SmallAmountNotInForce {
                acquired_on,
                from,
                until,
            });
        }
        // 所得税法施行令138条 and 139条, and 租税特別措置法28条の2, whose limit
        // rose for an asset acquired from 令和8年4月1日.
        let range = match method {
            MethodKind::StraightLine | MethodKind::DecliningBalance => None,
            MethodKind::LumpSum => Some((100_000, 200_000)),
            MethodKind::SmallAmount if acquired_on < day(2026, 4, 1) => Some((100_000, 300_000)),
            MethodKind::SmallAmount => Some((100_000, 400_000)),
        };
        let cost = self.cost.value();
        match range {
            Some((min, below)) if !(min..below).contains(&cost) => {
                Err(FixedAssetError::CostOutOfRange {
                    method,
                    cost,
                    min,
                    below,
                })
            }
            _ => Ok(()),
        }
    }

    pub fn method(&self) -> DepreciationMethod {
        self.kind_and_method.method()
    }

    fn months_in_service(&self, year: i32) -> i64 {
        let first = month_index(self.in_service_on).max(year * 12);
        let december = year * 12 + 11;
        let last = self.disposed_on.map_or(december, |disposed_on| {
            month_index(disposed_on).min(december)
        });
        i64::from((last - first + 1).max(0))
    }

    fn rule(&self) -> Rule {
        let before_2007_reform = self.acquired_on < day(2007, 4, 1);
        let before_2012_reform = self.acquired_on < day(2012, 4, 1);
        match self.method() {
            DepreciationMethod::StraightLine(life) if before_2007_reform => {
                Rule::OldStraightLine(rates(life).old_straight_line)
            }
            DepreciationMethod::StraightLine(life) => Rule::StraightLine(rates(life).straight_line),
            DepreciationMethod::DecliningBalance(life) if before_2007_reform => {
                Rule::OldDecliningBalance(rates(life).old_declining_balance)
            }
            DepreciationMethod::DecliningBalance(life) if before_2012_reform => {
                Rule::DecliningBalance(rates(life).declining_balance_250)
            }
            DepreciationMethod::DecliningBalance(life) => {
                Rule::DecliningBalance(rates(life).declining_balance_200)
            }
            DepreciationMethod::LumpSum => Rule::LumpSum,
            DepreciationMethod::SmallAmount => Rule::SmallAmount,
        }
    }

    /// 備忘価額 (所得税法施行令134条).
    fn final_book_value(&self) -> i64 {
        if self.kind_and_method.is_tangible() {
            1
        } else {
            0
        }
    }

    /// 所得税法施行令134条1項1号.
    fn old_accumulated_depreciation_limit(&self) -> i64 {
        let cost = self.cost.value();
        if self.kind_and_method.is_tangible() {
            cost * 95 / 100
        } else {
            cost
        }
    }

    fn old_straight_line_base(&self) -> i64 {
        let cost = self.cost.value();
        let residual_value = if self.kind_and_method.is_tangible() {
            cost / 10
        } else {
            0
        };
        cost - residual_value
    }

    /// The value lost by an asset not used for the business before it entered
    /// service (所得税法施行令85条 and 135条).
    fn lost_while_idle(&self) -> i64 {
        let Some(life) = self.method().useful_life() else {
            return 0;
        };
        let years = (whole_months(self.acquired_on, self.in_service_on) + 6) / 12;
        let rate = rates(life.while_idle()).old_straight_line;
        let lost = i128::from(self.old_straight_line_base())
            * i128::from(rate.thousandths())
            * i128::from(years);
        let limit = self.old_accumulated_depreciation_limit();
        if lost >= i128::from(limit) * 1_000 {
            limit
        } else {
            ceil_div(lost, 1_000)
        }
    }
}

#[derive(Clone, Copy)]
enum Rule {
    OldStraightLine(DepreciationRate),
    OldDecliningBalance(DepreciationRate),
    StraightLine(DepreciationRate),
    DecliningBalance(DecliningBalanceRates),
    LumpSum,
    SmallAmount,
}

fn whole_months(from: NaiveDate, until: NaiveDate) -> u32 {
    let after = |months| from.checked_add_months(Months::new(months));
    (1..)
        .take_while(|months| after(*months).is_some_and(|date| date <= until))
        .last()
        .unwrap_or(0)
}

pub fn register_order(a: &FixedAsset, b: &FixedAsset) -> Ordering {
    (a.content.acquired_on, &a.content.name, &a.id).cmp(&(
        b.content.acquired_on,
        &b.content.name,
        &b.id,
    ))
}

fn month_index(date: NaiveDate) -> i32 {
    date.year() * 12 + date.month0() as i32
}

/// Every yen fraction is rounded up, as the 確定申告書等作成コーナー does.
fn ceil_div(numerator: i128, denominator: i128) -> i64 {
    i64::try_from((numerator + denominator - 1) / denominator)
        .expect("a depreciation amount is at most the cost")
}

fn at_rate(base: i64, rate: DepreciationRate) -> i64 {
    ceil_div(i128::from(base) * i128::from(rate.thousandths()), 1000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodColumn {
    OldStraightLine,
    OldDecliningBalance,
    StraightLine,
    DecliningBalance,
    Blank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateColumn {
    Rate(DepreciationRate),
    Revised(DepreciationRate),
    EqualParts,
    OneThird,
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Depreciation {
    pub asset_at_year_end: FixedAsset,
    pub guarantee_amount: Option<i64>,
    pub depreciation_base: i64,
    pub method: MethodColumn,
    pub rate: RateColumn,
    pub months_in_service: Option<i64>,
    pub amount: i64,
    pub business_amount: i64,
    pub closing_book_value: i64,
}

impl Depreciation {
    pub fn household_amount(&self) -> i64 {
        self.amount - self.business_amount
    }
}

struct Year {
    amount: i64,
    base: i64,
    method: MethodColumn,
    rate: RateColumn,
    guarantee: Option<i64>,
}

struct BookValue {
    opening: i64,
    revised_cost: Option<i64>,
}

impl BookValue {
    fn in_service(asset: &FixedAssetContent) -> Self {
        Self {
            opening: asset.cost.value() - asset.lost_while_idle(),
            revised_cost: None,
        }
    }

    fn depreciate(&mut self, asset: &FixedAssetContent, year: i32) -> Year {
        let cost = asset.cost.value();
        let opening = self.opening;
        let years_in_service = year - asset.in_service_on.year();
        let final_book_value = asset.final_book_value();
        let prorated = |annual: i64, floor: i64| {
            ceil_div(
                i128::from(annual) * i128::from(asset.months_in_service(year)),
                12,
            )
            .min(opening - floor)
            .max(0)
        };
        let old = |method, old: OldYear| Year {
            amount: prorated(old.annual, old.floor),
            base: old.base,
            method,
            rate: old.rate,
            guarantee: None,
        };
        let year = match asset.rule() {
            Rule::OldStraightLine(rate) => {
                let base = asset.old_straight_line_base();
                let method = MethodColumn::OldStraightLine;
                old(method, old_year(asset, year, opening, base, rate))
            }
            Rule::OldDecliningBalance(rate) => {
                let method = MethodColumn::OldDecliningBalance;
                old(method, old_year(asset, year, opening, opening, rate))
            }
            Rule::StraightLine(rate) => Year {
                amount: prorated(at_rate(cost, rate), final_book_value),
                base: cost,
                method: MethodColumn::StraightLine,
                rate: RateColumn::Rate(rate),
                guarantee: None,
            },
            // 所得税法施行令120条の2.
            Rule::DecliningBalance(rates) => {
                let unadjusted = at_rate(opening, rates.rate);
                let guarantee = rates.guarantee.map(|guarantee| {
                    let numerator = i128::from(cost) * i128::from(guarantee.hundred_thousandths);
                    (ceil_div(numerator, 100_000), guarantee.revised_rate)
                });
                let (annual, base, rate) = match guarantee {
                    Some((guarantee, revised_rate)) if unadjusted < guarantee => {
                        let base = *self.revised_cost.get_or_insert(opening);
                        let rate = RateColumn::Revised(revised_rate);
                        (at_rate(base, revised_rate), base, rate)
                    }
                    _ => {
                        let rate = RateColumn::Rate(rates.rate);
                        (unadjusted, opening, rate)
                    }
                };
                Year {
                    amount: prorated(annual, final_book_value),
                    base,
                    method: MethodColumn::DecliningBalance,
                    rate,
                    guarantee: guarantee.map(|(amount, _)| amount),
                }
            }
            // Not prorated, and still after a disposal (所得税基本通達49-40の2).
            Rule::LumpSum => Year {
                amount: if years_in_service < 3 {
                    ceil_div(i128::from(cost), 3).min(opening)
                } else {
                    0
                },
                base: cost,
                method: MethodColumn::Blank,
                rate: RateColumn::OneThird,
                guarantee: None,
            },
            Rule::SmallAmount => Year {
                amount: opening,
                base: cost,
                method: MethodColumn::Blank,
                rate: RateColumn::Blank,
                guarantee: None,
            },
        };
        self.opening -= year.amount;
        year
    }
}

struct OldYear {
    annual: i64,
    floor: i64,
    base: i64,
    rate: RateColumn,
}

/// 所得税法施行令134条.
fn old_year(
    asset: &FixedAssetContent,
    year: i32,
    opening: i64,
    base: i64,
    rate: DepreciationRate,
) -> OldYear {
    let value_at_limit = asset.cost.value() - asset.old_accumulated_depreciation_limit();
    let first_year_of_equal_parts = 2008;
    if asset.kind_and_method.is_tangible()
        && opening <= value_at_limit
        && year >= first_year_of_equal_parts
    {
        let floor = asset.final_book_value();
        return OldYear {
            annual: ceil_div(i128::from(value_at_limit - floor), 5),
            floor,
            base: value_at_limit,
            rate: RateColumn::EqualParts,
        };
    }
    OldYear {
        annual: at_rate(base, rate),
        floor: value_at_limit,
        base,
        rate: RateColumn::Rate(rate),
    }
}

pub fn depreciation(asset: &FixedAsset, year: FiscalYearId) -> Option<Depreciation> {
    let content = &asset.content;
    let left_before = content.method() != DepreciationMethod::LumpSum
        && content
            .disposed_on
            .is_some_and(|disposed_on| FiscalYearId::of(disposed_on) < year);
    if FiscalYearId::of(content.in_service_on) > year || left_before {
        return None;
    }
    let mut book_value = BookValue::in_service(content);
    for past in content.in_service_on.year()..year.year() {
        book_value.depreciate(content, past);
    }
    let shown = book_value.depreciate(content, year.year());
    let closing_book_value = book_value.opening;
    if shown.amount == 0 && closing_book_value == 0 {
        return None;
    }
    let business_amount = ceil_div(
        i128::from(shown.amount) * i128::from(content.business_share.percent()),
        100,
    );
    let mut asset_at_year_end = asset.clone();
    asset_at_year_end.content.disposed_on = content
        .disposed_on
        .filter(|disposed_on| FiscalYearId::of(*disposed_on) <= year);
    Some(Depreciation {
        months_in_service: content
            .method()
            .useful_life()
            .map(|_| content.months_in_service(year.year())),
        asset_at_year_end,
        guarantee_amount: shown.guarantee,
        depreciation_base: shown.base,
        method: shown.method,
        rate: shown.rate,
        amount: shown.amount,
        business_amount,
        closing_book_value,
    })
}

pub fn depreciation_rows(assets: &[FixedAsset], year: FiscalYearId) -> Vec<Depreciation> {
    let mut assets: Vec<&FixedAsset> = assets.iter().collect();
    assets.sort_by(|a, b| register_order(a, b));
    assets
        .into_iter()
        .filter_map(|asset| depreciation(asset, year))
        .collect()
}

/// 租税特別措置法28条の2.
const FULL_YEAR_SMALL_AMOUNT_CAP: i64 = 3_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmallAmountCapExceededError {
    pub year: FiscalYearId,
    pub total: i64,
    pub cap: i64,
}

pub fn check_full_year_small_amount_cap(
    assets: &[FixedAsset],
    year: FiscalYearId,
) -> Result<(), SmallAmountCapExceededError> {
    let total: i64 = assets
        .iter()
        .map(FixedAsset::content)
        .filter(|asset| asset.method() == DepreciationMethod::SmallAmount)
        .filter(|asset| FiscalYearId::of(asset.in_service_on) == year)
        .map(|asset| asset.cost.value())
        .sum();
    if total > FULL_YEAR_SMALL_AMOUNT_CAP {
        return Err(SmallAmountCapExceededError {
            year,
            total,
            cap: FULL_YEAR_SMALL_AMOUNT_CAP,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepreciationEntryError {
    AmountOutOfRange(MonetaryAmountOutOfRangeError),
    Invalid(TransactionContentError),
}

pub fn depreciation_entry(
    year: FiscalYearId,
    rows: &[Depreciation],
) -> Result<Option<TransactionContent>, DepreciationEntryError> {
    let mut by_account_title: BTreeMap<&AssetAccountTitleId, i64> = BTreeMap::new();
    let (mut business, mut household) = (0_i64, 0_i64);
    for row in rows.iter().filter(|row| row.amount > 0) {
        let total = by_account_title
            .entry(&row.asset_at_year_end.content.account_title_id)
            .or_default();
        *total = total.saturating_add(row.amount);
        business = business.saturating_add(row.business_amount);
        household = household.saturating_add(row.household_amount());
    }
    if by_account_title.is_empty() {
        return Ok(None);
    }
    let positive = |value: i64| {
        MonetaryAmount::new(value)
            .map(|amount| PositiveMonetaryAmount::new(amount).ok())
            .map_err(DepreciationEntryError::AmountOutOfRange)
    };
    let tax_category = PurchaseTaxCategory::OutOfScope;
    let expense = positive(business)?.map(|amount| {
        LineSides::Debit(Side::Expense {
            account_title_id: depreciation_expense_id(),
            tax_category,
            amount,
        })
    });
    let drawings = positive(household)?.map(|amount| {
        LineSides::Debit(Side::Asset {
            account_title_id: owner_drawings_id(),
            tax_category,
            amount,
        })
    });
    let mut sides: Vec<LineSides> = expense.into_iter().chain(drawings).collect();
    for (account_title_id, total) in by_account_title {
        sides.extend(positive(total)?.map(|amount| {
            LineSides::Credit(Side::Asset {
                account_title_id: account_title_id.clone(),
                tax_category,
                amount,
            })
        }));
    }
    let lines = sides
        .into_iter()
        .map(|sides| Line {
            sides,
            memo: String::new(),
        })
        .collect();
    TransactionContent::new(
        day(year.year(), 12, 31),
        lines,
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    )
    .map(Some)
    .map_err(DepreciationEntryError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::TaxCategory;
    use crate::fixtures::{account_title_id, date};
    use crate::ids::AccountTitleId;

    fn life(years: u64) -> UsefulLife {
        UsefulLife::new(years).unwrap()
    }

    fn asset_title(name: &str) -> AssetAccountTitleId {
        let AccountTitleId::Asset(id) = account_title_id(name) else {
            unreachable!("{name} is an asset")
        };
        id
    }

    fn asset(cost: i64, method: DepreciationMethod, in_service: NaiveDate) -> FixedAssetContent {
        FixedAssetContent {
            name: Name::new("パソコン").unwrap(),
            kind_and_method: KindAndMethod::Tangible(TangibleKind::Equipment, method),
            account_title_id: asset_title("工具器具備品"),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(cost).unwrap()).unwrap(),
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    fn registered(content: &FixedAssetContent) -> FixedAsset {
        let id = FixedAssetId::new("00000000-0000-4000-8000-00000000fa01").unwrap();
        FixedAsset::new(id, content.clone()).unwrap()
    }

    fn depreciation(asset: &FixedAssetContent, year: i32) -> Option<Depreciation> {
        super::depreciation(&registered(asset), FiscalYearId::new(year))
    }

    fn amounts_and_closing_book_values(
        asset: &FixedAssetContent,
        years: std::ops::RangeInclusive<i32>,
    ) -> Vec<Option<(i64, i64)>> {
        years
            .map(|year| depreciation(asset, year).map(|row| (row.amount, row.closing_book_value)))
            .collect()
    }

    #[test]
    fn takes_a_useful_life_of_2_to_100_years() {
        for years in [2, 100] {
            assert_eq!(
                UsefulLife::new(years).map(|life| life.years().into()),
                Ok(years)
            );
        }
        for years in [0, 1, 101, 256] {
            assert_eq!(
                UsefulLife::new(years),
                Err(UsefulLifeOutOfRangeError { years })
            );
        }
    }

    #[test]
    fn depreciates_straight_line_to_one_yen_over_its_useful_life() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years.
        let pc = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 1, 5),
        );

        let years = amounts_and_closing_book_values(&pc, 2025..=2037);

        let mut expected = vec![None];
        expected.extend((1..=9).map(|n| Some((100_000, 1_000_000 - 100_000 * n))));
        expected.extend([Some((99_999, 1)), Some((0, 1)), Some((0, 1))]);
        assert_eq!(years, expected);
        let row = depreciation(&pc, 2026).unwrap();
        assert_eq!(
            (row.depreciation_base, row.rate, row.months_in_service),
            (1_000_000, RateColumn::Rate(DepreciationRate(100)), Some(12))
        );
    }

    #[test]
    fn prorates_the_first_year_by_the_months_in_service_and_rounds_up() {
        let pc = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 6, 15),
        );

        let first = depreciation(&pc, 2026).unwrap();
        let second = depreciation(&pc, 2027).unwrap();

        assert_eq!(
            (
                first.months_in_service,
                first.amount,
                first.closing_book_value
            ),
            (Some(7), 58_334, 941_666)
        );
        assert_eq!(
            (second.months_in_service, second.amount),
            (Some(12), 100_000)
        );
    }

    #[test]
    fn switches_declining_balance_to_the_revised_rate_below_the_guarantee() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years, 償却保証額
        // 65,520; the 7th year's 52,429 falls below it.
        let machine = asset(
            1_000_000,
            DepreciationMethod::DecliningBalance(life(10)),
            date(2026, 1, 5),
        );

        let years = amounts_and_closing_book_values(&machine, 2026..=2036);
        let seventh = depreciation(&machine, 2032).unwrap();
        let sixth = depreciation(&machine, 2031).unwrap();

        let amounts: Vec<_> = years.iter().map(|year| year.unwrap().0).collect();
        assert_eq!(
            amounts,
            [
                200_000, 160_000, 128_000, 102_400, 81_920, 65_536, 65_536, 65_536, 65_536, 65_535,
                0
            ]
        );
        assert_eq!(years[9], Some((65_535, 1)));
        assert_eq!(
            (sixth.depreciation_base, sixth.rate),
            (327_680, RateColumn::Rate(DepreciationRate(200)))
        );
        assert_eq!(
            (seventh.depreciation_base, seventh.rate),
            (262_144, RateColumn::Revised(DepreciationRate(250)))
        );
        assert_eq!(seventh.guarantee_amount, Some(65_520));
    }

    #[test]
    fn declines_an_asset_acquired_before_april_2012_at_the_250_percent_rates() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years.
        let machine = asset(
            1_000_000,
            DepreciationMethod::DecliningBalance(life(10)),
            date(2008, 1, 1),
        );

        let last_years = amounts_and_closing_book_values(&machine, 2015..=2017);
        let first = depreciation(&machine, 2008).unwrap();
        let eighth = depreciation(&machine, 2015).unwrap();

        assert_eq!(
            (first.rate, first.amount),
            (RateColumn::Rate(DepreciationRate(250)), 250_000)
        );
        assert_eq!(
            (eighth.depreciation_base, eighth.rate),
            (133_483, RateColumn::Revised(DepreciationRate(334)))
        );
        assert_eq!(
            last_years,
            [
                Some((44_584, 88_899)),
                Some((44_584, 44_315)),
                Some((44_314, 1))
            ]
        );
    }

    #[test]
    fn depreciates_by_the_old_methods_to_95_percent_and_then_in_five_equal_parts() {
        // タックスアンサー No.2105: 5,000,000 yen over 5 years.
        let old = |method| asset(5_000_000, method, date(2002, 1, 1));
        let straight = old(DepreciationMethod::StraightLine(life(5)));
        let declining = old(DepreciationMethod::DecliningBalance(life(5)));
        let amounts = |asset| -> Vec<i64> {
            let years = amounts_and_closing_book_values(asset, 2002..=2012);
            years.into_iter().map(|year| year.unwrap().0).collect()
        };

        let declining_amounts = amounts(&declining);
        let first = depreciation(&straight, 2002).unwrap();
        let equal = depreciation(&straight, 2008).unwrap();
        let last = depreciation(&declining, 2012).unwrap();

        assert_eq!(
            amounts(&straight),
            [
                900_000, 900_000, 900_000, 900_000, 900_000, 250_000, 50_000, 50_000, 50_000,
                50_000, 49_999
            ]
        );
        assert_eq!(declining_amounts[0], 1_845_000);
        assert_eq!(
            declining_amounts[6..],
            [65_606, 50_000, 50_000, 50_000, 50_000]
        );
        assert_eq!(
            (first.method, first.depreciation_base, first.rate),
            (
                MethodColumn::OldStraightLine,
                4_500_000,
                RateColumn::Rate(DepreciationRate(200))
            )
        );
        assert_eq!(
            (equal.depreciation_base, equal.rate),
            (250_000, RateColumn::EqualParts)
        );
        assert_eq!(
            (last.method, last.closing_book_value),
            (MethodColumn::OldDecliningBalance, 50_000)
        );
        assert_eq!(
            amounts_and_closing_book_values(&declining, 2013..=2014),
            [Some((49_999, 1)), Some((0, 1))]
        );
    }

    #[test]
    fn leaves_an_asset_past_95_percent_until_the_equal_parts_start_in_2008() {
        let old = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(2)),
            date(2000, 1, 1),
        );

        let years = amounts_and_closing_book_values(&old, 2007..=2013);

        assert_eq!(years[0], Some((0, 50_000)));
        assert_eq!(years[1], Some((10_000, 40_000)));
        assert_eq!(years[5..], [Some((9_999, 1)), Some((0, 1))]);
    }

    #[test]
    fn deducts_the_idle_years_from_the_book_value_but_not_from_the_base() {
        // タックスアンサー No.2109: a home of 10,000,000 yen over 22 years,
        // turned to business use.
        let mut home = asset(
            10_000_000,
            DepreciationMethod::StraightLine(life(22)),
            date(2023, 4, 1),
        );
        home.acquired_on = date(2010, 6, 10);

        let row = depreciation(&home, 2023).unwrap();

        assert_eq!(
            (row.depreciation_base, row.months_in_service),
            (10_000_000, Some(9))
        );
        assert_eq!((row.amount, row.closing_book_value), (345_000, 6_028_000));
    }

    #[test]
    fn counts_idle_time_from_half_a_year_on_and_loses_at_most_95_percent() {
        let value_in_service = |in_service| {
            let mut idle = asset(
                1_000_000,
                DepreciationMethod::StraightLine(life(4)),
                in_service,
            );
            idle.acquired_on = date(2010, 1, 10);
            let row = depreciation(&idle, in_service.year()).unwrap();
            row.closing_book_value + row.amount
        };

        assert_eq!(value_in_service(date(2010, 7, 9)), 1_000_000);
        assert_eq!(value_in_service(date(2010, 7, 10)), 850_600);
        assert_eq!(value_in_service(date(2025, 1, 10)), 50_000);
    }

    #[test]
    fn keeps_one_yen_of_a_tangible_asset_and_nothing_of_an_intangible_one() {
        let straight = DepreciationMethod::StraightLine(life(5));
        let intangible = |acquired_on| FixedAssetContent {
            kind_and_method: KindAndMethod::Intangible(IntangibleDepreciationMethod::StraightLine(
                life(5),
            )),
            ..asset(500_000, straight, acquired_on)
        };
        let server = asset(500_000, straight, date(2020, 1, 1));

        assert_eq!(
            amounts_and_closing_book_values(&server, 2024..=2025),
            [Some((99_999, 1)), Some((0, 1))]
        );
        assert_eq!(
            amounts_and_closing_book_values(&intangible(date(2020, 1, 1)), 2024..=2025),
            [Some((100_000, 0)), None]
        );
        assert_eq!(
            amounts_and_closing_book_values(&intangible(date(2005, 1, 1)), 2009..=2010),
            [Some((100_000, 0)), None]
        );
    }

    #[test]
    fn computes_the_largest_cost_over_the_longest_useful_life() {
        let largest = asset(
            crate::money::MAX_SAFE_YEN,
            DepreciationMethod::DecliningBalance(life(100)),
            date(2026, 1, 1),
        );

        assert!(depreciation(&largest, 2125).unwrap().closing_book_value >= 1);
    }

    #[test]
    fn compares_the_full_year_amount_with_the_guarantee_before_prorating() {
        // 決算書の書き方 記載例: 390,000 yen over 5 years, 償却保証額 42,120.
        let car = asset(
            390_000,
            DepreciationMethod::DecliningBalance(life(5)),
            date(2026, 10, 1),
        );

        let row = depreciation(&car, 2026).unwrap();

        assert_eq!(row.guarantee_amount, Some(42_120));
        assert_eq!(
            (row.depreciation_base, row.months_in_service, row.amount),
            (390_000, Some(3), 39_000)
        );
    }

    #[test]
    fn depreciates_through_the_month_of_disposal_and_shows_nothing_after() {
        let mut pc = asset(
            1_200_000,
            DepreciationMethod::StraightLine(life(4)),
            date(2025, 1, 10),
        );
        pc.disposed_on = Some(date(2027, 3, 20));

        let years = amounts_and_closing_book_values(&pc, 2026..=2028);
        let disposal = depreciation(&pc, 2027).unwrap();
        let before = depreciation(&pc, 2026).unwrap();

        assert_eq!(
            years,
            [Some((300_000, 600_000)), Some((75_000, 525_000)), None]
        );
        assert_eq!(disposal.months_in_service, Some(3));
        assert_eq!(
            disposal.asset_at_year_end.content().disposed_on,
            Some(date(2027, 3, 20))
        );
        assert_eq!(before.asset_at_year_end.content().disposed_on, None);
    }

    #[test]
    fn expenses_a_lump_sum_asset_by_thirds_even_after_its_disposal() {
        let mut desk = asset(100_000, DepreciationMethod::LumpSum, date(2026, 11, 1));
        desk.disposed_on = Some(date(2027, 2, 1));

        let years = amounts_and_closing_book_values(&desk, 2026..=2029);
        let first = depreciation(&desk, 2026).unwrap();

        assert_eq!(
            years,
            [
                Some((33_334, 66_666)),
                Some((33_334, 33_332)),
                Some((33_332, 0)),
                None
            ]
        );
        assert_eq!(
            (first.depreciation_base, first.rate, first.months_in_service),
            (100_000, RateColumn::OneThird, None)
        );
        let shelf = asset(180_000, DepreciationMethod::LumpSum, date(2026, 6, 1));
        assert_eq!(
            amounts_and_closing_book_values(&shelf, 2026..=2026),
            [Some((60_000, 120_000))]
        );
    }

    #[test]
    fn expenses_a_small_amount_asset_whole_in_the_year_it_enters_service() {
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));

        let years = amounts_and_closing_book_values(&fridge, 2025..=2027);
        let row = depreciation(&fridge, 2026).unwrap();

        assert_eq!(years, [None, Some((250_000, 0)), None]);
        assert_eq!(
            (row.rate, row.months_in_service, row.guarantee_amount),
            (RateColumn::Blank, None, None)
        );
    }

    #[test]
    fn rounds_the_business_part_up_and_leaves_the_rest_to_the_household() {
        let mut car = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 6, 15),
        );
        car.business_share = BusinessShare::new(60).unwrap();

        let row = depreciation(&car, 2026).unwrap();

        assert_eq!(
            (row.amount, row.business_amount, row.household_amount()),
            (58_334, 35_001, 23_333)
        );
    }

    #[test]
    fn refuses_dates_out_of_order_and_a_cost_or_day_the_special_methods_do_not_cover() {
        let check = |cost, method, acquired_on: NaiveDate, in_service_on, disposed_on| {
            let mut asset = asset(cost, method, in_service_on);
            asset.acquired_on = acquired_on;
            asset.disposed_on = disposed_on;
            asset.check()
        };
        let straight = DepreciationMethod::StraightLine(life(4));
        let (small, lump) = (DepreciationMethod::SmallAmount, DepreciationMethod::LumpSum);
        let (d1, d2) = (date(2026, 3, 1), date(2026, 4, 1));

        assert_eq!(check(500_000, straight, d1, d2, Some(d2)), Ok(()));
        assert_eq!(
            check(500_000, straight, d2, d1, None),
            Err(FixedAssetError::InServiceBeforeAcquisition {
                acquired_on: d2,
                in_service_on: d1
            })
        );
        assert_eq!(
            check(500_000, straight, d1, d2, Some(d1)),
            Err(FixedAssetError::DisposedBeforeInService {
                in_service_on: d2,
                disposed_on: d1
            })
        );
        for acquired_on in [date(2006, 3, 31), date(2029, 4, 1)] {
            assert_eq!(
                check(200_000, small, acquired_on, acquired_on, None),
                Err(FixedAssetError::SmallAmountNotInForce {
                    acquired_on,
                    from: date(2006, 4, 1),
                    until: date(2029, 3, 31),
                })
            );
        }
        assert_eq!(check(399_999, small, d2, d2, None), Ok(()));
        assert_eq!(
            check(300_000, small, d1, d1, None),
            Err(FixedAssetError::CostOutOfRange {
                method: MethodKind::SmallAmount,
                cost: 300_000,
                min: 100_000,
                below: 300_000,
            })
        );
        assert!(check(200_000, lump, d1, d1, None).is_err());
        assert!(check(99_999, lump, d1, d1, None).is_err());
    }

    #[test]
    fn refuses_the_declining_balance_method_where_the_law_does() {
        use TangibleKind::*;
        let declining = DepreciationMethod::DecliningBalance(life(15));
        let check = |kind, acquired_on| {
            FixedAssetContent {
                kind_and_method: KindAndMethod::Tangible(kind, declining),
                ..asset(1_000_000, declining, acquired_on)
            }
            .check()
        };
        let refused = |kind, acquired_on| {
            Err(FixedAssetError::DecliningBalanceNotAllowed { kind, acquired_on })
        };

        let (last, first) = (date(1998, 3, 31), date(1998, 4, 1));
        assert_eq!(check(Building, last), Ok(()));
        assert_eq!(check(Building, first), refused(Building, first));
        let (last, first) = (date(2016, 3, 31), date(2016, 4, 1));
        for kind in [BuildingImprovement, Structure] {
            assert_eq!(check(kind, last), Ok(()));
            assert_eq!(check(kind, first), refused(kind, first));
        }
        assert_eq!(check(Equipment, first), Ok(()));
        assert_eq!(
            KindAndMethod::new(FixedAssetKind::Intangible, declining),
            Err(IntangibleDecliningBalanceError)
        );
    }

    #[test]
    fn gives_back_the_kind_and_the_method_it_was_made_of() {
        let methods = [
            DepreciationMethod::StraightLine(life(5)),
            DepreciationMethod::LumpSum,
            DepreciationMethod::SmallAmount,
        ];
        for kind in FixedAssetKind::ALL.iter().copied() {
            for method in methods {
                let both = KindAndMethod::new(kind, method).unwrap();
                assert_eq!((both.kind(), both.method()), (kind, method));
            }
        }
    }

    #[test]
    fn caps_the_small_amount_assets_entering_service_in_one_year() {
        let small = |cost| {
            registered(&asset(
                cost,
                DepreciationMethod::SmallAmount,
                date(2026, 3, 1),
            ))
        };
        let mut register: Vec<_> = (0..10).map(|_| small(290_000)).collect();
        register.push(small(100_000));

        let at_cap = check_full_year_small_amount_cap(&register, FiscalYearId::new(2026));
        register.push(small(100_000));
        let over = check_full_year_small_amount_cap(&register, FiscalYearId::new(2026));
        let next_year = check_full_year_small_amount_cap(&register, FiscalYearId::new(2027));

        assert_eq!(at_cap, Ok(()));
        assert_eq!(
            over,
            Err(SmallAmountCapExceededError {
                year: FiscalYearId::new(2026),
                total: 3_100_000,
                cap: 3_000_000,
            })
        );
        assert_eq!(next_year, Ok(()));
    }

    type Amounts = Vec<(AccountTitleId, i64)>;

    fn debits_and_credits(entry: &TransactionContent) -> (Amounts, Amounts) {
        let amounts = |side: fn(&LineSides) -> Option<&Side>| {
            let sides = entry.lines().iter().filter_map(|line| side(&line.sides));
            sides
                .map(|side| (side.account_title_id(), side.amount().value()))
                .collect()
        };
        (amounts(LineSides::debit), amounts(LineSides::credit))
    }

    #[test]
    fn books_the_business_and_household_parts_against_each_account_titles_depreciation() {
        let mut car = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 6, 15),
        );
        car.account_title_id = asset_title("車両運搬具");
        car.business_share = BusinessShare::new(60).unwrap();
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));
        let desk = asset(150_000, DepreciationMethod::LumpSum, date(2026, 5, 1));
        let register = [&car, &fridge, &desk].map(registered);
        let year = FiscalYearId::new(2026);

        let entry = depreciation_entry(year, &depreciation_rows(&register, year))
            .unwrap()
            .unwrap();

        let id = account_title_id;
        assert_eq!(entry.date(), date(2026, 12, 31));
        assert_eq!(
            debits_and_credits(&entry),
            (
                vec![(id("減価償却費"), 335_001), (id("事業主貸"), 23_333)],
                vec![(id("工具器具備品"), 300_000), (id("車両運搬具"), 58_334)]
            )
        );
        assert!(entry.lines().iter().all(|line| {
            [line.sides.debit(), line.sides.credit()]
                .into_iter()
                .flatten()
                .all(|side| side.tax_category() == TaxCategory::OutOfScope)
        }));
    }

    #[test]
    fn books_nothing_in_a_year_nothing_depreciates() {
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));
        let year = FiscalYearId::new(2027);

        let rows = depreciation_rows(&[registered(&fridge)], year);

        assert_eq!(depreciation_entry(year, &rows), Ok(None));
    }

    #[test]
    fn books_more_assets_than_a_transaction_has_lines() {
        let desk = asset(150_000, DepreciationMethod::LumpSum, date(2026, 5, 1));
        let register = vec![registered(&desk); 60];
        let year = FiscalYearId::new(2026);

        let entry = depreciation_entry(year, &depreciation_rows(&register, year))
            .unwrap()
            .unwrap();

        assert_eq!(
            debits_and_credits(&entry),
            (
                vec![(account_title_id("減価償却費"), 3_000_000)],
                vec![(account_title_id("工具器具備品"), 3_000_000)]
            )
        );
    }

    #[test]
    fn refuses_to_book_more_yen_than_a_side_carries() {
        let largest = asset(
            crate::money::MAX_SAFE_YEN,
            DepreciationMethod::StraightLine(life(2)),
            date(2026, 1, 1),
        );
        let register = vec![registered(&largest); 3];
        let year = FiscalYearId::new(2026);

        let refused = depreciation_entry(year, &depreciation_rows(&register, year));

        assert!(matches!(
            refused,
            Err(DepreciationEntryError::AmountOutOfRange(_))
        ));
    }
}
