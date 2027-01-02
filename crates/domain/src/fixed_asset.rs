use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Months, NaiveDate};

use crate::account_title::PurchaseTaxCategory;
use crate::business_share::BusinessShare;
use crate::concurrency::{ConcurrencyVersion, Versioned};
use crate::depreciation_rates::{DecliningBalanceRates, DepreciationRate, rates};
use crate::fiscal_year::Period;
use crate::ids::{AssetAccountTitleId, FixedAssetId};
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

impl FixedAssetKind {
    fn is_tangible(self) -> bool {
        match self {
            Self::Building | Self::BuildingImprovement | Self::Structure | Self::Equipment => true,
            Self::Intangible => false,
        }
    }

    /// 所得税法施行令120条 and 120条の2.
    fn allows_declining_balance(self, acquired_on: NaiveDate) -> bool {
        match self {
            Self::Building => acquired_on < day(1998, 4, 1),
            Self::BuildingImprovement | Self::Structure => acquired_on < day(2016, 4, 1),
            Self::Equipment => true,
            Self::Intangible => false,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetContent {
    pub name: Name,
    pub kind: FixedAssetKind,
    pub account_title_id: AssetAccountTitleId,
    pub acquired_on: NaiveDate,
    pub in_service_on: NaiveDate,
    pub cost: PositiveMonetaryAmount,
    pub method: DepreciationMethod,
    pub business_share: BusinessShare,
    pub disposed_on: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAsset {
    id: FixedAssetId,
    content: FixedAssetContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetRegister {
    pub version: ConcurrencyVersion,
    pub assets: Vec<FixedAsset>,
}

impl Versioned for FixedAssetRegister {
    fn version(&self) -> ConcurrencyVersion {
        self.version
    }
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
        kind: FixedAssetKind,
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
        let method = self.method.kind();
        if method == MethodKind::DecliningBalance
            && !self.kind.allows_declining_balance(acquired_on)
        {
            return Err(FixedAssetError::DecliningBalanceNotAllowed {
                kind: self.kind,
                acquired_on,
            });
        }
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

    fn months_in_service(&self, from: i32, through: i32) -> i64 {
        let first = month_index(self.in_service_on).max(from);
        let last = self
            .disposed_on
            .map_or(through, |disposed_on| month_index(disposed_on).min(through));
        i64::from((last - first + 1).max(0))
    }

    fn rule(&self) -> Rule {
        let before_2007_reform = self.acquired_on < day(2007, 4, 1);
        let before_2012_reform = self.acquired_on < day(2012, 4, 1);
        match self.method {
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
        if self.kind.is_tangible() { 1 } else { 0 }
    }

    /// 所得税法施行令134条1項1号.
    fn old_accumulated_depreciation_limit(&self) -> i64 {
        let cost = self.cost.value();
        if self.kind.is_tangible() {
            cost * 95 / 100
        } else {
            cost
        }
    }

    fn old_straight_line_base(&self) -> i64 {
        let cost = self.cost.value();
        let residual_value = if self.kind.is_tangible() {
            cost / 10
        } else {
            0
        };
        cost - residual_value
    }

    /// The value lost by an asset not used for the business before it entered
    /// service (所得税法施行令85条 and 135条).
    fn lost_while_idle(&self) -> i64 {
        let Some(life) = self.method.useful_life() else {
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

fn january(year: i32) -> i32 {
    year * 12
}

fn december(year: i32) -> i32 {
    january(year) + 11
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
    pub calendar_year: i32,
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

#[derive(Clone)]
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

    /// Depreciates `asset` from January of calendar year `year` through month
    /// `through` of it.
    fn depreciate(&mut self, asset: &FixedAssetContent, year: i32, through: i32) -> Year {
        let cost = asset.cost.value();
        let opening = self.opening;
        let years_in_service = year - asset.in_service_on.year();
        let first_month = month_index(asset.in_service_on).max(january(year));
        let final_book_value = asset.final_book_value();
        let prorated = |annual: i64, floor: i64| {
            ceil_div(
                i128::from(annual) * i128::from(asset.months_in_service(january(year), through)),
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
                amount: if years_in_service < 3 && first_month <= through {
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
                amount: if first_month <= through { opening } else { 0 },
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
    if asset.kind.is_tangible() && opening <= value_at_limit && year >= first_year_of_equal_parts {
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

/// A row for each calendar year `period` has months of: the tax law depreciates
/// by the calendar year, and the period takes the part of its own months.
pub fn depreciation(asset: &FixedAsset, period: Period) -> Vec<Depreciation> {
    let (first_day, last_day) = (period.first_day(), period.last_day());
    (first_day.year()..=last_day.year())
        .filter_map(|year| {
            let from = month_index(first_day).max(january(year));
            let through = month_index(last_day).min(december(year));
            depreciation_in(asset, year, from, through)
        })
        .collect()
}

/// `from` and `through` are months of `year`.
fn depreciation_in(asset: &FixedAsset, year: i32, from: i32, through: i32) -> Option<Depreciation> {
    let content = &asset.content;
    let left_before = content.method != DepreciationMethod::LumpSum
        && content
            .disposed_on
            .is_some_and(|disposed_on| month_index(disposed_on) < from);
    if month_index(content.in_service_on) > through || left_before {
        return None;
    }
    let mut book_value = BookValue::in_service(content);
    for past in content.in_service_on.year()..year {
        book_value.depreciate(content, past, december(past));
    }
    let before = book_value.clone().depreciate(content, year, from - 1);
    let shown = book_value.depreciate(content, year, through);
    let amount = shown.amount - before.amount;
    let closing_book_value = book_value.opening;
    if amount == 0 && closing_book_value == 0 {
        return None;
    }
    let business_amount = content.business_share.business_part_of(amount);
    let mut asset_at_year_end = asset.clone();
    asset_at_year_end.content.disposed_on = content
        .disposed_on
        .filter(|disposed_on| month_index(*disposed_on) <= through);
    Some(Depreciation {
        calendar_year: year,
        months_in_service: content
            .method
            .useful_life()
            .map(|_| content.months_in_service(from, through)),
        asset_at_year_end,
        guarantee_amount: shown.guarantee,
        depreciation_base: shown.base,
        method: shown.method,
        rate: shown.rate,
        amount,
        business_amount,
        closing_book_value,
    })
}

pub fn depreciation_rows(assets: &[FixedAsset], period: Period) -> Vec<Depreciation> {
    let mut assets: Vec<&FixedAsset> = assets.iter().collect();
    assets.sort_by(|a, b| register_order(a, b));
    assets
        .into_iter()
        .flat_map(|asset| depreciation(asset, period))
        .collect()
}

/// 租税特別措置法28条の2.
const FULL_YEAR_SMALL_AMOUNT_CAP: i64 = 3_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmallAmountCapExceededError {
    pub calendar_year: i32,
    pub total: i64,
    pub cap: i64,
}

pub fn check_full_year_small_amount_cap(
    assets: &[FixedAsset],
    calendar_year: i32,
) -> Result<(), SmallAmountCapExceededError> {
    let total: i64 = assets
        .iter()
        .map(FixedAsset::content)
        .filter(|asset| asset.method == DepreciationMethod::SmallAmount)
        .filter(|asset| asset.in_service_on.year() == calendar_year)
        .map(|asset| asset.cost.value())
        .sum();
    if total > FULL_YEAR_SMALL_AMOUNT_CAP {
        return Err(SmallAmountCapExceededError {
            calendar_year,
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
    period: Period,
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
        period.last_day(),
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
    use crate::fixtures::{account_title_id, calendar_year, date};
    use crate::ids::{AccountTitleId, AccountTitleIdSuffix};
    use crate::transaction::MAX_LINES;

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
            kind: FixedAssetKind::Equipment,
            account_title_id: asset_title("工具器具備品"),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(cost).unwrap()).unwrap(),
            method,
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    fn registered(content: &FixedAssetContent) -> FixedAsset {
        let id = FixedAssetId::new("00000000-0000-4000-8000-00000000fa01").unwrap();
        FixedAsset::new(id, content.clone()).unwrap()
    }

    fn depreciation(asset: &FixedAssetContent, year: i32) -> Option<Depreciation> {
        depreciation_in(&registered(asset), year, january(year), december(year))
    }

    fn months(first: (i32, u32), last: (i32, u32)) -> Period {
        let last = date(last.0, last.1, 1) + Months::new(1) - chrono::Days::new(1);
        Period::new(date(first.0, first.1, 1), last).unwrap()
    }

    /// Each row's calendar year, months in service, amount, and closing book
    /// value.
    fn rows_over(asset: &FixedAssetContent, period: Period) -> Vec<(i32, Option<i64>, i64, i64)> {
        super::depreciation(&registered(asset), period)
            .into_iter()
            .map(|row| {
                (
                    row.calendar_year,
                    row.months_in_service,
                    row.amount,
                    row.closing_book_value,
                )
            })
            .collect()
    }

    fn amounts_and_closing_book_values(
        asset: &FixedAssetContent,
        years: std::ops::RangeInclusive<i32>,
    ) -> Vec<Option<(i64, i64)>> {
        years
            .map(|year| depreciation(asset, year).map(|row| (row.amount, row.closing_book_value)))
            .collect()
    }

    fn straight_line(years: u64) -> DepreciationMethod {
        DepreciationMethod::StraightLine(life(years))
    }

    fn declining_balance(years: u64) -> DepreciationMethod {
        DepreciationMethod::DecliningBalance(life(years))
    }

    fn acquired(on: NaiveDate, asset: FixedAssetContent) -> FixedAssetContent {
        FixedAssetContent {
            acquired_on: on,
            ..asset
        }
    }

    fn disposed(on: NaiveDate, asset: FixedAssetContent) -> FixedAssetContent {
        FixedAssetContent {
            disposed_on: Some(on),
            ..asset
        }
    }

    fn intangible(asset: FixedAssetContent) -> FixedAssetContent {
        FixedAssetContent {
            kind: FixedAssetKind::Intangible,
            ..asset
        }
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
    fn takes_a_useful_life_only_for_the_methods_that_spread_the_cost_over_it() {
        use MethodKind::*;
        let five = Some(life(5));

        assert_eq!(
            DepreciationMethod::new(StraightLine, five),
            Ok(straight_line(5))
        );
        assert_eq!(
            DepreciationMethod::new(DecliningBalance, five),
            Ok(declining_balance(5))
        );
        assert_eq!(
            DepreciationMethod::new(LumpSum, None),
            Ok(DepreciationMethod::LumpSum)
        );
        assert_eq!(
            DepreciationMethod::new(SmallAmount, None),
            Ok(DepreciationMethod::SmallAmount)
        );
        for kind in [StraightLine, DecliningBalance] {
            let refused = DepreciationMethod::new(kind, None);
            assert_eq!(refused, Err(UsefulLifeMismatchError::Missing(kind)));
        }
        for kind in [LumpSum, SmallAmount] {
            let refused = DepreciationMethod::new(kind, five);
            assert_eq!(refused, Err(UsefulLifeMismatchError::Unused(kind)));
        }
    }

    #[test]
    fn refuses_acquisition_service_and_disposal_out_of_order() {
        let (first, second) = (date(2026, 3, 31), date(2026, 4, 1));
        let check = |acquired_on, in_service_on, disposed_on| {
            let asset = asset(500_000, straight_line(4), in_service_on);
            disposed(disposed_on, acquired(acquired_on, asset)).check()
        };

        assert_eq!(check(first, first, first), Ok(()));
        assert_eq!(check(first, second, second), Ok(()));
        assert_eq!(
            check(second, first, second),
            Err(FixedAssetError::InServiceBeforeAcquisition {
                acquired_on: second,
                in_service_on: first
            })
        );
        assert_eq!(
            check(first, second, first),
            Err(FixedAssetError::DisposedBeforeInService {
                in_service_on: second,
                disposed_on: first
            })
        );
    }

    #[test]
    fn refuses_the_declining_balance_method_by_kind_and_acquisition_day() {
        use FixedAssetKind::*;
        let check = |kind, acquired_on| {
            FixedAssetContent {
                kind,
                ..asset(1_000_000, declining_balance(15), acquired_on)
            }
            .check()
        };
        let refused = |kind, acquired_on| {
            Err(FixedAssetError::DecliningBalanceNotAllowed { kind, acquired_on })
        };

        let (last, first) = (date(1998, 3, 31), date(1998, 4, 1));
        assert_eq!(check(Building, last), Ok(()));
        assert_eq!(check(Building, first), refused(Building, first));
        assert_eq!(check(Intangible, last), refused(Intangible, last));
        let (last, first) = (date(2016, 3, 31), date(2016, 4, 1));
        for kind in [BuildingImprovement, Structure] {
            assert_eq!(check(kind, last), Ok(()));
            assert_eq!(check(kind, first), refused(kind, first));
        }
        assert_eq!(check(Equipment, first), Ok(()));
    }

    #[test]
    fn allows_the_small_amount_rule_only_for_an_asset_acquired_while_it_is_in_force() {
        let check =
            |acquired_on| asset(200_000, DepreciationMethod::SmallAmount, acquired_on).check();
        let (from, until) = (date(2006, 4, 1), date(2029, 3, 31));

        assert_eq!(check(from), Ok(()));
        assert_eq!(check(until), Ok(()));
        for acquired_on in [date(2006, 3, 31), date(2029, 4, 1)] {
            assert_eq!(
                check(acquired_on),
                Err(FixedAssetError::SmallAmountNotInForce {
                    acquired_on,
                    from,
                    until,
                })
            );
        }
    }

    #[test]
    fn allows_the_special_methods_only_within_their_cost_ranges() {
        let small = (DepreciationMethod::SmallAmount, MethodKind::SmallAmount);
        let lump = (DepreciationMethod::LumpSum, MethodKind::LumpSum);
        let (march, april) = (date(2026, 3, 31), date(2026, 4, 1));
        for ((method, kind), acquired_on, min, below) in [
            (small, march, 100_000, 300_000),
            (small, april, 100_000, 400_000),
            (lump, april, 100_000, 200_000),
        ] {
            let check = |cost| asset(cost, method, acquired_on).check();
            assert_eq!(check(min), Ok(()));
            assert_eq!(check(below - 1), Ok(()));
            for cost in [min - 1, below] {
                assert_eq!(
                    check(cost),
                    Err(FixedAssetError::CostOutOfRange {
                        method: kind,
                        cost,
                        min,
                        below,
                    })
                );
            }
        }
        assert_eq!(asset(1, straight_line(2), april).check(), Ok(()));
        assert_eq!(asset(1, declining_balance(2), april).check(), Ok(()));
    }

    #[test]
    fn applies_the_rules_in_force_on_the_day_of_acquisition_not_of_service() {
        use MethodColumn::*;
        let columns = |method, acquired_on| {
            let asset = asset(1_000_000, method, date(2012, 6, 1));
            let row = depreciation(&acquired(acquired_on, asset), 2012).unwrap();
            (row.method, row.rate)
        };
        let rate = |thousandths| RateColumn::Rate(DepreciationRate(thousandths));

        for (acquired_on, straight, declining) in [
            (
                date(2007, 3, 31),
                (OldStraightLine, rate(100)),
                (OldDecliningBalance, rate(206)),
            ),
            (
                date(2007, 4, 1),
                (StraightLine, rate(100)),
                (DecliningBalance, rate(250)),
            ),
            (
                date(2012, 3, 31),
                (StraightLine, rate(100)),
                (DecliningBalance, rate(250)),
            ),
            (
                date(2012, 4, 1),
                (StraightLine, rate(100)),
                (DecliningBalance, rate(200)),
            ),
        ] {
            assert_eq!(columns(straight_line(10), acquired_on), straight);
            assert_eq!(columns(declining_balance(10), acquired_on), declining);
        }
    }

    #[test]
    fn depreciates_straight_line_from_january_to_one_yen() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years.
        let pc = asset(1_000_000, straight_line(10), date(2026, 1, 5));

        let years = amounts_and_closing_book_values(&pc, 2025..=2037);

        let mut expected = vec![None];
        expected.extend((1..=9).map(|n| Some((100_000, 1_000_000 - 100_000 * n))));
        expected.extend([Some((99_999, 1)), Some((0, 1)), Some((0, 1))]);
        assert_eq!(years, expected);
        let row = depreciation(&pc, 2026).unwrap();
        assert_eq!(
            (row.depreciation_base, row.guarantee_amount),
            (1_000_000, None)
        );
        assert_eq!(row.months_in_service, Some(12));
    }

    #[test]
    fn depreciates_straight_line_from_mid_year_into_one_more_calendar_year() {
        let pc = asset(1_000_000, straight_line(4), date(2026, 6, 15));

        assert_eq!(depreciation(&pc, 2026).unwrap().months_in_service, Some(7));
        assert_eq!(
            amounts_and_closing_book_values(&pc, 2026..=2031),
            [
                Some((145_834, 854_166)),
                Some((250_000, 604_166)),
                Some((250_000, 354_166)),
                Some((250_000, 104_166)),
                Some((104_165, 1)),
                Some((0, 1)),
            ]
        );
    }

    #[test]
    fn depreciates_declining_balance_from_january_and_switches_to_the_revised_rate() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years, 償却保証額
        // 65,520; the 7th year's 52,429 falls below it.
        let machine = asset(1_000_000, declining_balance(10), date(2026, 1, 5));

        let years = amounts_and_closing_book_values(&machine, 2026..=2036);
        let sixth = depreciation(&machine, 2031).unwrap();
        let seventh = depreciation(&machine, 2032).unwrap();
        let eighth = depreciation(&machine, 2033).unwrap();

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
        for revised in [seventh, eighth] {
            assert_eq!(
                (revised.depreciation_base, revised.rate),
                (262_144, RateColumn::Revised(DepreciationRate(250)))
            );
            assert_eq!(revised.guarantee_amount, Some(65_520));
        }
    }

    #[test]
    fn depreciates_declining_balance_from_mid_year_through_the_revised_rate() {
        let car = asset(600_000, declining_balance(5), date(2026, 10, 1));

        let years = amounts_and_closing_book_values(&car, 2026..=2032);

        assert_eq!(
            years,
            [
                Some((60_000, 540_000)),
                Some((216_000, 324_000)),
                Some((129_600, 194_400)),
                Some((77_760, 116_640)),
                Some((58_320, 58_320)),
                Some((58_319, 1)),
                Some((0, 1)),
            ]
        );
    }

    #[test]
    fn compares_the_full_year_amount_with_the_guarantee_before_prorating() {
        // 決算書の書き方 記載例: 390,000 yen over 5 years, 償却保証額 42,120.
        let car = asset(390_000, declining_balance(5), date(2026, 10, 1));

        let row = depreciation(&car, 2026).unwrap();

        assert_eq!(row.guarantee_amount, Some(42_120));
        assert_eq!(
            (row.depreciation_base, row.months_in_service, row.amount),
            (390_000, Some(3), 39_000)
        );
    }

    #[test]
    fn expenses_a_useful_life_of_two_years_at_the_whole_rate_without_a_guarantee() {
        let from_january = asset(300_000, declining_balance(2), date(2026, 1, 1));
        let from_july = asset(300_000, declining_balance(2), date(2026, 7, 1));

        let first = depreciation(&from_january, 2026).unwrap();

        assert_eq!(first.guarantee_amount, None);
        assert_eq!((first.amount, first.closing_book_value), (299_999, 1));
        assert_eq!(
            amounts_and_closing_book_values(&from_july, 2026..=2028),
            [Some((150_000, 150_000)), Some((149_999, 1)), Some((0, 1))]
        );
    }

    #[test]
    fn depreciates_at_the_250_percent_rates_to_one_yen() {
        // タックスアンサー No.2106: 1,000,000 yen over 10 years.
        let machine = asset(1_000_000, declining_balance(10), date(2008, 1, 1));

        let last_years = amounts_and_closing_book_values(&machine, 2015..=2017);
        let first = depreciation(&machine, 2008).unwrap();
        let eighth = depreciation(&machine, 2015).unwrap();

        assert_eq!(first.amount, 250_000);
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
    fn depreciates_by_the_old_methods_from_january_to_95_percent_and_then_in_five_equal_parts() {
        // タックスアンサー No.2105: 5,000,000 yen over 5 years.
        let old = |method| asset(5_000_000, method, date(2002, 1, 1));
        let straight = old(straight_line(5));
        let declining = old(declining_balance(5));
        let amounts = |asset| -> Vec<i64> {
            let years = amounts_and_closing_book_values(asset, 2002..=2012);
            years.into_iter().map(|year| year.unwrap().0).collect()
        };

        let declining_amounts = amounts(&declining);
        let first = depreciation(&straight, 2002).unwrap();
        let equal = depreciation(&straight, 2008).unwrap();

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
        assert_eq!(first.depreciation_base, 4_500_000);
        assert_eq!(
            (equal.method, equal.depreciation_base, equal.rate),
            (
                MethodColumn::OldStraightLine,
                250_000,
                RateColumn::EqualParts
            )
        );
        assert_eq!(
            amounts_and_closing_book_values(&declining, 2013..=2014),
            [Some((49_999, 1)), Some((0, 1))]
        );
    }

    #[test]
    fn depreciates_by_the_old_methods_from_mid_year() {
        let old = |method| asset(1_000_000, method, date(2003, 10, 1));

        assert_eq!(
            amounts_and_closing_book_values(&old(straight_line(5)), 2003..=2015),
            [
                Some((45_000, 955_000)),
                Some((180_000, 775_000)),
                Some((180_000, 595_000)),
                Some((180_000, 415_000)),
                Some((180_000, 235_000)),
                Some((180_000, 55_000)),
                Some((5_000, 50_000)),
                Some((10_000, 40_000)),
                Some((10_000, 30_000)),
                Some((10_000, 20_000)),
                Some((10_000, 10_000)),
                Some((9_999, 1)),
                Some((0, 1)),
            ]
        );
        assert_eq!(
            amounts_and_closing_book_values(&old(declining_balance(5)), 2003..=2016),
            [
                Some((92_250, 907_750)),
                Some((334_960, 572_790)),
                Some((211_360, 361_430)),
                Some((133_368, 228_062)),
                Some((84_155, 143_907)),
                Some((53_102, 90_805)),
                Some((33_508, 57_297)),
                Some((7_297, 50_000)),
                Some((10_000, 40_000)),
                Some((10_000, 30_000)),
                Some((10_000, 20_000)),
                Some((10_000, 10_000)),
                Some((9_999, 1)),
                Some((0, 1)),
            ]
        );
    }

    #[test]
    fn leaves_an_asset_past_95_percent_until_the_equal_parts_start_in_2008() {
        let old = asset(1_000_000, straight_line(2), date(2000, 1, 1));

        let years = amounts_and_closing_book_values(&old, 2007..=2013);

        assert_eq!(years[0], Some((0, 50_000)));
        assert_eq!(years[1], Some((10_000, 40_000)));
        assert_eq!(years[5..], [Some((9_999, 1)), Some((0, 1))]);
    }

    #[test]
    fn keeps_one_yen_of_every_tangible_kind_and_nothing_of_an_intangible_asset() {
        let of_kind = |kind, acquired_on| FixedAssetContent {
            kind,
            ..asset(500_000, straight_line(5), acquired_on)
        };
        for kind in FixedAssetKind::ALL.iter().copied() {
            let years =
                amounts_and_closing_book_values(&of_kind(kind, date(2020, 1, 1)), 2024..=2025);
            let expected = match kind {
                FixedAssetKind::Intangible => [Some((100_000, 0)), None],
                _ => [Some((99_999, 1)), Some((0, 1))],
            };
            assert_eq!(years, expected, "{kind:?}");
        }
        let old = of_kind(FixedAssetKind::Intangible, date(2005, 1, 1));
        assert_eq!(
            amounts_and_closing_book_values(&old, 2009..=2010),
            [Some((100_000, 0)), None]
        );
    }

    #[test]
    fn depreciates_through_the_month_of_disposal_under_every_method() {
        let new = |method| asset(1_200_000, method, date(2026, 4, 10));
        let old = |method| asset(1_000_000, method, date(2003, 10, 1));
        let car = asset(600_000, declining_balance(5), date(2026, 10, 1));
        for (asset, disposed_on, months, amount, closing_book_value) in [
            (
                new(straight_line(4)),
                date(2026, 4, 10),
                1,
                25_000,
                1_175_000,
            ),
            (
                new(straight_line(4)),
                date(2026, 9, 5),
                6,
                150_000,
                1_050_000,
            ),
            (new(straight_line(4)), date(2027, 3, 20), 3, 75_000, 900_000),
            (
                new(straight_line(4)),
                date(2027, 12, 31),
                12,
                300_000,
                675_000,
            ),
            (car.clone(), date(2028, 6, 30), 6, 64_800, 259_200),
            (car, date(2030, 3, 1), 3, 14_580, 102_060),
            (old(straight_line(5)), date(2005, 3, 31), 3, 45_000, 730_000),
            (
                old(declining_balance(5)),
                date(2005, 6, 1),
                6,
                105_680,
                467_110,
            ),
            (old(straight_line(5)), date(2011, 6, 1), 6, 5_000, 35_000),
        ] {
            let asset = disposed(disposed_on, asset);

            let row = depreciation(&asset, disposed_on.year()).unwrap();

            assert_eq!(
                (row.months_in_service, row.amount, row.closing_book_value),
                (Some(months), amount, closing_book_value),
                "disposed on {disposed_on}"
            );
            assert_eq!(depreciation(&asset, disposed_on.year() + 1), None);
        }
    }

    #[test]
    fn shows_a_disposal_only_from_its_year_on() {
        let pc = asset(1_200_000, straight_line(4), date(2025, 1, 10));
        let pc = disposed(date(2027, 3, 20), pc);
        let shown = |year| {
            let row = depreciation(&pc, year).unwrap();
            row.asset_at_year_end.content().disposed_on
        };

        assert_eq!(shown(2026), None);
        assert_eq!(shown(2027), Some(date(2027, 3, 20)));
    }

    #[test]
    fn depreciates_only_the_months_of_a_period_shorter_than_a_year() {
        let pc = asset(1_000_000, straight_line(4), date(2026, 6, 15));

        for (period, expected) in [
            (months((2026, 1), (2026, 5)), None),
            (months((2026, 4), (2026, 12)), Some((7, 145_834, 854_166))),
            (months((2027, 1), (2027, 8)), Some((8, 166_667, 687_499))),
            (months((2027, 9), (2027, 12)), Some((4, 83_333, 604_166))),
        ] {
            let expected: Vec<_> = expected
                .map(|(months, amount, closing)| {
                    (period.first_day().year(), Some(months), amount, closing)
                })
                .into_iter()
                .collect();
            assert_eq!(rows_over(&pc, period), expected);
        }
    }

    #[test]
    fn gives_a_period_across_december_a_row_for_each_calendar_year() {
        let machine = asset(600_000, declining_balance(5), date(2026, 10, 1));

        let rows = super::depreciation(&registered(&machine), months((2026, 7), (2027, 6)));

        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.calendar_year, row.depreciation_base, row.amount))
            .collect();
        assert_eq!(shown, [(2026, 600_000, 60_000), (2027, 540_000, 108_000)]);
        assert_eq!(rows[1].closing_book_value, 432_000);
    }

    #[test]
    fn splits_a_calendar_year_between_periods_without_a_gap_under_every_method() {
        let equipment = |method, on| asset(150_000, method, on);
        let machines = [
            equipment(straight_line(3), date(2026, 2, 10)),
            equipment(declining_balance(3), date(2026, 2, 10)),
            equipment(DepreciationMethod::LumpSum, date(2026, 2, 10)),
            equipment(DepreciationMethod::SmallAmount, date(2026, 2, 10)),
            equipment(straight_line(3), date(2003, 2, 10)),
            equipment(declining_balance(3), date(2003, 2, 10)),
            disposed(
                date(2027, 5, 20),
                equipment(straight_line(3), date(2026, 2, 10)),
            ),
        ];
        for machine in &machines {
            let start = machine.in_service_on.year();
            for year in start..start + 12 {
                let whole = depreciation(machine, year);
                for split in 1..12 {
                    let first = rows_over(machine, months((year, 1), (year, split)));
                    let second = rows_over(machine, months((year, split + 1), (year, 12)));
                    let parts: i64 = [&first, &second].into_iter().flatten().map(|r| r.2).sum();

                    let whole = whole.as_ref().map_or(0, |row| row.amount);
                    assert_eq!(parts, whole, "{year}-{split}: {machine:?}");
                }
            }
        }
    }

    #[test]
    fn expenses_a_lump_sum_third_in_the_first_period_of_each_calendar_year() {
        let desk = asset(150_000, DepreciationMethod::LumpSum, date(2026, 11, 1));

        for (period, expected) in [
            (
                months((2026, 6), (2026, 12)),
                vec![(2026, None, 50_000, 100_000)],
            ),
            (
                months((2027, 1), (2027, 6)),
                vec![(2027, None, 50_000, 50_000)],
            ),
            (months((2027, 7), (2027, 12)), vec![(2027, None, 0, 50_000)]),
            (
                months((2026, 7), (2027, 6)),
                vec![(2026, None, 50_000, 100_000), (2027, None, 50_000, 50_000)],
            ),
        ] {
            assert_eq!(rows_over(&desk, period), expected);
        }
    }

    #[test]
    fn expenses_a_small_amount_asset_in_the_period_it_enters_service() {
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 7, 1));

        assert_eq!(rows_over(&fridge, months((2026, 1), (2026, 6))), []);
        assert_eq!(
            rows_over(&fridge, months((2026, 7), (2026, 12))),
            [(2026, None, 250_000, 0)]
        );
        assert_eq!(rows_over(&fridge, months((2026, 8), (2026, 12))), []);
    }

    #[test]
    fn shows_a_disposal_only_in_the_period_of_its_month() {
        let pc = asset(1_200_000, straight_line(4), date(2026, 1, 10));
        let pc = registered(&disposed(date(2026, 6, 30), pc));
        let shown = |period| -> Vec<_> {
            super::depreciation(&pc, period)
                .into_iter()
                .map(|row| row.asset_at_year_end.content.disposed_on)
                .collect()
        };

        assert_eq!(shown(months((2026, 1), (2026, 5))), [None]);
        assert_eq!(
            shown(months((2026, 6), (2026, 12))),
            [Some(date(2026, 6, 30))]
        );
        assert_eq!(shown(months((2026, 7), (2026, 12))), []);
    }

    #[test]
    fn deducts_the_idle_years_from_the_book_value_but_not_from_the_base() {
        // タックスアンサー No.2109: a home of 10,000,000 yen over 22 years,
        // turned to business use.
        let home = asset(10_000_000, straight_line(22), date(2023, 4, 1));
        let home = acquired(date(2010, 6, 10), home);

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
            let idle = asset(1_000_000, straight_line(4), in_service);
            let idle = acquired(date(2010, 1, 10), idle);
            let row = depreciation(&idle, in_service.year()).unwrap();
            row.closing_book_value + row.amount
        };

        assert_eq!(value_in_service(date(2010, 7, 9)), 1_000_000);
        assert_eq!(value_in_service(date(2010, 7, 10)), 850_600);
        assert_eq!(value_in_service(date(2025, 1, 10)), 50_000);
    }

    #[test]
    fn loses_value_while_idle_over_one_and_a_half_useful_lives_in_whole_years_up_to_100() {
        let two_years_idle = |method| {
            let asset = asset(1_000_000, method, date(2022, 1, 10));
            acquired(date(2020, 1, 10), asset)
        };
        let value_in_service = |asset: FixedAssetContent| {
            let row = depreciation(&asset, 2022).unwrap();
            row.closing_book_value + row.amount
        };

        assert_eq!(value_in_service(two_years_idle(straight_line(5))), 744_400);
        assert_eq!(value_in_service(two_years_idle(straight_line(80))), 982_000);
        assert_eq!(
            value_in_service(intangible(two_years_idle(straight_line(5)))),
            716_000
        );
    }

    #[test]
    fn declines_from_the_value_left_after_the_idle_years() {
        let machine = asset(1_000_000, declining_balance(5), date(2022, 1, 10));
        let machine = acquired(date(2020, 1, 10), machine);

        let row = depreciation(&machine, 2022).unwrap();

        assert_eq!(
            (row.depreciation_base, row.guarantee_amount),
            (744_400, Some(108_000))
        );
        assert_eq!((row.amount, row.closing_book_value), (297_760, 446_640));
    }

    #[test]
    fn expenses_a_lump_sum_asset_by_thirds_whatever_the_month_and_after_its_disposal() {
        let desk = asset(100_000, DepreciationMethod::LumpSum, date(2026, 11, 1));
        let sold = disposed(date(2027, 2, 1), desk.clone());
        let thirds = [
            Some((33_334, 66_666)),
            Some((33_334, 33_332)),
            Some((33_332, 0)),
            None,
        ];

        for desk in [&desk, &sold] {
            assert_eq!(amounts_and_closing_book_values(desk, 2026..=2029), thirds);
        }
        let first = depreciation(&desk, 2026).unwrap();
        assert_eq!(
            (first.method, first.depreciation_base, first.rate),
            (MethodColumn::Blank, 100_000, RateColumn::OneThird)
        );
        assert_eq!(first.months_in_service, None);
    }

    #[test]
    fn expenses_a_small_amount_asset_whole_in_the_year_it_enters_service() {
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2027, 5, 1));
        let fridge = acquired(date(2026, 5, 1), fridge);
        let sold = disposed(date(2027, 6, 1), fridge.clone());

        for fridge in [&fridge, &sold] {
            assert_eq!(
                amounts_and_closing_book_values(fridge, 2026..=2028),
                [None, Some((250_000, 0)), None]
            );
        }
        let row = depreciation(&fridge, 2027).unwrap();
        assert_eq!(
            (row.method, row.rate, row.months_in_service),
            (MethodColumn::Blank, RateColumn::Blank, None)
        );
    }

    #[test]
    fn reaches_the_final_book_value_over_every_useful_life_without_a_gap() {
        let cost = 987_654;
        for acquired_in in [2003, 2008, 2020] {
            for years in 2..=100 {
                for month in [1, 2, 7, 12] {
                    let start = date(acquired_in, month, 1);
                    let straight = asset(cost, straight_line(years), start);
                    let declining = asset(cost, declining_balance(years), start);
                    for asset in [intangible(straight.clone()), straight, declining] {
                        let final_book_value = match asset.kind {
                            FixedAssetKind::Intangible => 0,
                            _ => 1,
                        };
                        let mut opening = cost;
                        let mut year = acquired_in;
                        while opening > final_book_value {
                            assert!(year < acquired_in + 200, "never ends: {asset:?}");
                            let row = depreciation(&asset, year).unwrap();
                            assert_eq!(
                                row.closing_book_value + row.amount,
                                opening,
                                "{year}: {asset:?}"
                            );
                            assert!(row.amount >= 0, "{year}: {asset:?}");
                            opening = row.closing_book_value;
                            year += 1;
                        }
                        assert_eq!(opening, final_book_value, "{asset:?}");
                        let last_year = year - 1;
                        assert!(
                            acquired_in < 2007 || last_year <= acquired_in + years as i32,
                            "ends in {last_year}: {asset:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn computes_the_largest_cost_over_the_longest_useful_life() {
        let largest = asset(
            crate::money::MAX_SAFE_YEN,
            declining_balance(100),
            date(2026, 1, 1),
        );

        assert!(depreciation(&largest, 2125).unwrap().closing_book_value >= 1);
    }

    #[test]
    fn rounds_the_business_part_up_and_leaves_the_rest_to_the_household() {
        let parts = |percent| {
            let car = FixedAssetContent {
                business_share: BusinessShare::new(percent).unwrap(),
                ..asset(1_000_000, straight_line(10), date(2026, 6, 15))
            };
            let row = depreciation(&car, 2026).unwrap();
            assert_eq!(row.amount, 58_334);
            (row.business_amount, row.household_amount())
        };

        assert_eq!(parts(0), (0, 58_334));
        assert_eq!(parts(60), (35_001, 23_333));
        assert_eq!(parts(100), (58_334, 0));
    }

    #[test]
    fn lists_the_assets_that_depreciate_by_acquisition_day_name_and_id() {
        let named = |id: u8, name: &str, acquired_on| {
            let content = FixedAssetContent {
                name: Name::new(name).unwrap(),
                ..asset(500_000, straight_line(5), acquired_on)
            };
            let id = format!("00000000-0000-4000-8000-00000000fa{id:02}");
            FixedAsset::new(FixedAssetId::new(id).unwrap(), content).unwrap()
        };
        let (january, may) = (date(2026, 1, 1), date(2026, 5, 1));
        let expected = [
            named(4, "B", january),
            named(2, "A", may),
            named(3, "A", may),
            named(1, "B", may),
        ];
        let next_year = named(5, "A", date(2027, 1, 1));
        let register = [1, 3, 0, 2].map(|n: usize| expected[n].clone());

        let rows = depreciation_rows(&[&register[..], &[next_year]].concat(), calendar_year(2026));

        let listed: Vec<_> = rows.into_iter().map(|row| row.asset_at_year_end).collect();
        assert_eq!(listed, expected);
    }

    #[test]
    fn caps_only_the_small_amount_assets_entering_service_in_the_year() {
        let small = |cost| asset(cost, DepreciationMethod::SmallAmount, date(2026, 3, 1));
        let mut register: Vec<_> = (0..10).map(|_| small(290_000)).collect();
        register.push(acquired(date(2025, 12, 1), small(100_000)));
        register.push(asset(
            150_000,
            DepreciationMethod::LumpSum,
            date(2026, 3, 1),
        ));
        register.push(asset(5_000_000, straight_line(5), date(2026, 3, 1)));
        register.push(asset(
            250_000,
            DepreciationMethod::SmallAmount,
            date(2025, 12, 1),
        ));
        let check = |register: &[FixedAssetContent], year| {
            let register: Vec<_> = register.iter().map(registered).collect();
            check_full_year_small_amount_cap(&register, year)
        };

        assert_eq!(check(&register, 2026), Ok(()));
        register[0] = small(290_001);
        assert_eq!(
            check(&register, 2026),
            Err(SmallAmountCapExceededError {
                calendar_year: 2026,
                total: 3_000_001,
                cap: 3_000_000,
            })
        );
        assert_eq!(check(&register, 2025), Ok(()));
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

    fn entry(
        register: &[FixedAssetContent],
        year: i32,
    ) -> Result<Option<TransactionContent>, DepreciationEntryError> {
        let register: Vec<_> = register.iter().map(registered).collect();
        let period = calendar_year(year);
        depreciation_entry(period, &depreciation_rows(&register, period))
    }

    #[test]
    fn books_the_business_and_household_parts_against_each_account_titles_depreciation() {
        let car = FixedAssetContent {
            account_title_id: asset_title("車両運搬具"),
            business_share: BusinessShare::new(60).unwrap(),
            ..asset(1_000_000, straight_line(10), date(2026, 6, 15))
        };
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));
        let desk = asset(150_000, DepreciationMethod::LumpSum, date(2026, 5, 1));

        let entry = entry(&[car, fridge, desk], 2026).unwrap().unwrap();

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
    fn books_both_calendar_years_of_a_period_on_its_last_day() {
        let pc = asset(1_200_000, straight_line(4), date(2026, 7, 1));
        let period = months((2026, 7), (2027, 6));

        let rows = depreciation_rows(&[registered(&pc)], period);
        let entry = depreciation_entry(period, &rows).unwrap().unwrap();

        assert_eq!(entry.date(), date(2027, 6, 30));
        assert_eq!(
            debits_and_credits(&entry),
            (
                vec![(account_title_id("減価償却費"), 300_000)],
                vec![(account_title_id("工具器具備品"), 300_000)]
            )
        );
    }

    #[test]
    fn debits_one_account_title_when_the_use_is_wholly_business_or_wholly_private() {
        for (percent, debited) in [(100, "減価償却費"), (0, "事業主貸")] {
            let pc = FixedAssetContent {
                business_share: BusinessShare::new(percent).unwrap(),
                ..asset(500_000, straight_line(5), date(2026, 1, 1))
            };

            let entry = entry(&[pc], 2026).unwrap().unwrap();

            assert_eq!(
                debits_and_credits(&entry),
                (
                    vec![(account_title_id(debited), 100_000)],
                    vec![(account_title_id("工具器具備品"), 100_000)]
                )
            );
        }
    }

    #[test]
    fn books_nothing_in_a_year_nothing_depreciates() {
        let expensed = asset(250_000, DepreciationMethod::SmallAmount, date(2020, 5, 1));
        let at_one_yen = asset(500_000, straight_line(5), date(2020, 1, 1));

        assert_eq!(entry(&[expensed, at_one_yen], 2026), Ok(None));
        assert_eq!(entry(&[], 2026), Ok(None));
    }

    #[test]
    fn books_more_assets_than_a_transaction_has_lines() {
        let desk = asset(150_000, DepreciationMethod::LumpSum, date(2026, 5, 1));

        let entry = entry(&vec![desk; 60], 2026).unwrap().unwrap();

        assert_eq!(
            debits_and_credits(&entry),
            (
                vec![(account_title_id("減価償却費"), 3_000_000)],
                vec![(account_title_id("工具器具備品"), 3_000_000)]
            )
        );
    }

    #[test]
    fn refuses_to_book_more_account_titles_than_a_transaction_has_lines() {
        let register = |account_titles: usize| -> Vec<_> {
            (0..account_titles)
                .map(|n| FixedAssetContent {
                    account_title_id: AssetAccountTitleId::new(
                        AccountTitleIdSuffix::new(format!("own-{n}")).unwrap(),
                    ),
                    ..asset(150_000, DepreciationMethod::LumpSum, date(2026, 5, 1))
                })
                .collect()
        };

        assert!(entry(&register(MAX_LINES - 1), 2026).is_ok());
        assert_eq!(
            entry(&register(MAX_LINES), 2026),
            Err(DepreciationEntryError::Invalid(
                TransactionContentError::TooManyLines {
                    count: MAX_LINES + 1
                }
            ))
        );
    }

    #[test]
    fn refuses_to_book_more_yen_than_a_side_carries() {
        let largest = asset(
            crate::money::MAX_SAFE_YEN,
            straight_line(2),
            date(2026, 1, 1),
        );

        assert!(matches!(
            entry(&vec![largest; 3], 2026),
            Err(DepreciationEntryError::AmountOutOfRange(_))
        ));
    }
}
