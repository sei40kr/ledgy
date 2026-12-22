//! 減価償却: the fixed asset register, and the depreciation each asset yields
//! over a fiscal year, computed from the register alone (ADR 0007).
//!
//! Depreciation runs on calendar years, as 所得税 does: a year's amount is the
//! full-year amount × the months of the year the asset was in service / 12,
//! the month it enters service and the month it leaves both counting whole
//! (所令132). A fiscal year books the depreciation of the months of its
//! period, so two periods in one calendar year split it and never count it
//! twice. Every yen fraction is rounded up, as the NTA's 確定申告書等作成
//! コーナー does.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate};

use crate::account_title::PurchaseTaxCategory;
use crate::fiscal_year::Period;
use crate::household_apportionment::{BusinessShare, owner_drawings};
use crate::ids::{
    AccountTitleIdSuffix, AssetAccountTitleId, ExpenseAccountTitleId, FiscalYearId, FixedAssetId,
    TransactionId,
};
use crate::money::{MonetaryAmount, PositiveMonetaryAmount};
use crate::name::Name;
use crate::spelling::spellings;
use crate::transaction::{
    GeneratedContentError, Line, LineSides, Side, TransactionContent, generated_id,
};

/// The legal useful life (法定耐用年数) of an asset depreciated by 定額法 or
/// 定率法, from 2 to 50 years.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UsefulLife(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsefulLifeOutOfRangeError {
    pub years: u64,
}

impl UsefulLife {
    pub const MIN: u8 = 2;
    pub const MAX: u8 = 50;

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

    fn rates(self) -> Rates {
        let row = RATES[usize::from(self.0 - Self::MIN)];
        debug_assert_eq!(row.0, self.0);
        Rates {
            straight_line: row.1,
            declining: row.2,
            revised: row.3,
            guarantee: row.4,
        }
    }
}

/// The rates of one useful life: each 償却率 in thousandths, the 保証率 in
/// hundred-thousandths.
struct Rates {
    straight_line: i64,
    declining: i64,
    revised: i64,
    guarantee: i64,
}

/// 耐用年数省令 別表第八 (定額法の償却率) and 別表第十 (平成24年4月1日以後取得の
/// 定率法の償却率, 改定償却率, 保証率), by useful life: years, 定額法,
/// 定率法, 改定償却率, 保証率. The statute prints no 改定償却率 or 保証率 for 2
/// years; a 保証率 of 0 never switches to the 改定償却率.
const RATES: [(u8, i64, i64, i64, i64); 49] = [
    (2, 500, 1000, 0, 0),
    (3, 334, 667, 1000, 11089),
    (4, 250, 500, 1000, 12499),
    (5, 200, 400, 500, 10800),
    (6, 167, 333, 334, 9911),
    (7, 143, 286, 334, 8680),
    (8, 125, 250, 334, 7909),
    (9, 112, 222, 250, 7126),
    (10, 100, 200, 250, 6552),
    (11, 91, 182, 200, 5992),
    (12, 84, 167, 200, 5566),
    (13, 77, 154, 167, 5180),
    (14, 72, 143, 167, 4854),
    (15, 67, 133, 143, 4565),
    (16, 63, 125, 143, 4294),
    (17, 59, 118, 125, 4038),
    (18, 56, 111, 112, 3884),
    (19, 53, 105, 112, 3693),
    (20, 50, 100, 112, 3486),
    (21, 48, 95, 100, 3335),
    (22, 46, 91, 100, 3182),
    (23, 44, 87, 91, 3052),
    (24, 42, 83, 84, 2969),
    (25, 40, 80, 84, 2841),
    (26, 39, 77, 84, 2716),
    (27, 38, 74, 77, 2624),
    (28, 36, 71, 72, 2568),
    (29, 35, 69, 72, 2463),
    (30, 34, 67, 72, 2366),
    (31, 33, 65, 67, 2286),
    (32, 32, 63, 67, 2216),
    (33, 31, 61, 63, 2161),
    (34, 30, 59, 63, 2097),
    (35, 29, 57, 59, 2051),
    (36, 28, 56, 59, 1974),
    (37, 28, 54, 56, 1950),
    (38, 27, 53, 56, 1882),
    (39, 26, 51, 53, 1860),
    (40, 25, 50, 53, 1791),
    (41, 25, 49, 50, 1741),
    (42, 24, 48, 50, 1694),
    (43, 24, 47, 48, 1664),
    (44, 23, 45, 46, 1664),
    (45, 23, 44, 46, 1634),
    (46, 22, 43, 44, 1601),
    (47, 22, 43, 44, 1532),
    (48, 21, 42, 44, 1499),
    (49, 21, 41, 42, 1475),
    (50, 20, 40, 42, 1440),
];

/// How an asset is depreciated. Only 定額法 and 定率法 use a useful life; the
/// 決算書 prints none for the other two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DepreciationMethod {
    /// 定額法, for an asset acquired on or after 2007-04-01.
    StraightLine(UsefulLife),
    /// 200%定率法, for an asset acquired on or after 2012-04-01: the opening
    /// book value × the 償却率, switching to the 改定取得価額 × the 改定償却率
    /// from the first year that falls below the 償却保証額 (所令120条の2).
    DecliningBalance(UsefulLife),
    /// 一括償却資産: a third of the cost in each of the three years from the
    /// one it enters service, with no proration by month, even after it is
    /// disposed of (所令139, 所基通49-40の2).
    LumpSum,
    /// 少額減価償却資産の特例: the whole cost in the year it enters service
    /// (措法28の2).
    SmallAmount,
}

/// A [`DepreciationMethod`] without its useful life.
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

/// A useful life given where the method takes none, or missing where it
/// needs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsefulLifeMismatchError {
    Missing(MethodKind),
    Unused(MethodKind),
}

impl DepreciationMethod {
    /// The method of `kind`, with `useful_life` exactly when it uses one.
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

/// One entry of the fixed asset register (固定資産台帳). Disposing of an
/// asset records the day; the asset stays in the register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAsset {
    pub id: FixedAssetId,
    pub name: Name,
    /// The asset account title on the depreciation line it is booked on.
    pub account_title_id: AssetAccountTitleId,
    pub acquired_on: NaiveDate,
    /// 事業供用日, the day it entered business use.
    pub in_service_on: NaiveDate,
    /// 取得価額
    pub cost: PositiveMonetaryAmount,
    pub method: DepreciationMethod,
    /// 事業専用割合
    pub business_share: BusinessShare,
    /// The day it was sold, scrapped, or turned to household use.
    pub disposed_on: Option<NaiveDate>,
}

/// Why an asset cannot be in the register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedAssetError {
    /// It entered service before it was acquired.
    InServiceBeforeAcquisition {
        acquired_on: NaiveDate,
        in_service_on: NaiveDate,
    },
    /// It was disposed of before it entered service.
    DisposedBeforeInService {
        in_service_on: NaiveDate,
        disposed_on: NaiveDate,
    },
    /// The method does not apply to an asset acquired that day: it applies
    /// from `from` and, if `until` is given, through `until`.
    MethodNotInForce {
        method: MethodKind,
        acquired_on: NaiveDate,
        from: NaiveDate,
        until: Option<NaiveDate>,
    },
    /// The method applies only to a cost of at least `min` and under `below`
    /// yen for an asset acquired that day.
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
    /// Refuses dates out of order, and a method the acquisition day or the
    /// cost does not qualify for.
    pub fn validate(&self) -> Result<(), FixedAssetError> {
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
        // The tables are 平成19年以後 定額法 and 平成24年以後 定率法; 措法28の2
        // runs from 平成18年4月1日 to 令和11年3月31日.
        let window = match method {
            MethodKind::StraightLine => Some((day(2007, 4, 1), None)),
            MethodKind::DecliningBalance => Some((day(2012, 4, 1), None)),
            MethodKind::LumpSum => None,
            MethodKind::SmallAmount => Some((day(2006, 4, 1), Some(day(2029, 3, 31)))),
        };
        if let Some((from, until)) = window
            && (acquired_on < from || until.is_some_and(|until| acquired_on > until))
        {
            return Err(FixedAssetError::MethodNotInForce {
                method,
                acquired_on,
                from,
                until,
            });
        }
        // Under 100,000 yen is expensed outright (所令138); 措法28の2 rose to
        // under 400,000 yen for an asset acquired from 令和8年4月1日.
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

    /// How many of the months `first..=last` (month indices) it was in
    /// service, the months it entered and left included.
    fn months_in_service(&self, first: i32, last: i32) -> i64 {
        let first = first.max(index(self.in_service_on));
        let last = self.disposed_on.map_or(last, |d| last.min(index(d)));
        i64::from((last - first + 1).max(0))
    }
}

/// The register's order: by acquisition day, then name, then ID.
pub fn register_order(a: &FixedAsset, b: &FixedAsset) -> Ordering {
    (a.acquired_on, &a.name, &a.id).cmp(&(b.acquired_on, &b.name, &b.id))
}

/// A month as a count of months since year 0, so months subtract.
fn index(date: NaiveDate) -> i32 {
    date.year() * 12 + date.month0() as i32
}

/// `numerator / denominator` rounded up, for a numerator that is not
/// negative.
fn ceil_div(numerator: i128, denominator: i128) -> i64 {
    i64::try_from((numerator + denominator - 1) / denominator)
        .expect("a depreciation amount is at most the cost")
}

/// The rate the 決算書's ㋩ column shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateColumn {
    /// 償却率, in thousandths.
    Rate(i64),
    /// 改定償却率, in thousandths, once 定率法 has switched to it.
    Revised(i64),
    /// 1/3, for 一括償却資産.
    OneThird,
    /// Nothing, for 少額減価償却資産.
    Blank,
}

/// One asset's row of the 減価償却費の計算 for a fiscal year.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Depreciation {
    /// The asset as the year knows it: a disposal after the year is not on it.
    pub asset: FixedAsset,
    /// The 償却保証額 ㋑ shows in parentheses, for 定率法 with a 保証率.
    pub guarantee: Option<i64>,
    /// ㋺償却の基礎になる金額: the cost, or under 定率法 the book value at the
    /// start of the calendar year, or the 改定取得価額 once it has switched.
    pub base: i64,
    /// ㋩償却率又は改定償却率
    pub rate: RateColumn,
    /// ㋥本年中の償却期間: the months of the year's period it was in service,
    /// out of 12. `None` for 一括償却資産 and 少額減価償却資産, which the form
    /// prints as —.
    pub months: Option<i64>,
    /// ㋭本年分の普通償却費, which is also ㋣本年分の償却費合計: Ledgy books
    /// no 割増(特別)償却費.
    pub amount: i64,
    /// ㋷本年分の必要経費算入額: the amount × the 事業専用割合, rounded up.
    pub business: i64,
    /// ㋦未償却残高(期末残高): the cost less every amount up to the year's
    /// end.
    pub closing: i64,
}

impl Depreciation {
    /// The part of the amount that is not business, booked to 事業主貸.
    pub fn household(&self) -> i64 {
        self.amount - self.business
    }
}

/// An asset's depreciation from entering service through one month, and the
/// columns of that month's calendar year.
struct Through {
    depreciated: i64,
    base: i64,
    rate: RateColumn,
    guarantee: Option<i64>,
}

/// The depreciation of `asset` from entering service through month `end`
/// (a month index), walking each calendar year from the one it entered
/// service.
fn through(asset: &FixedAsset, end: i32) -> Through {
    let cost = asset.cost.value();
    let (start, in_service) = (asset.in_service_on.year(), index(asset.in_service_on));
    let mut shown = Through {
        depreciated: 0,
        base: cost,
        rate: RateColumn::Blank,
        guarantee: None,
    };
    let mut revised_base = None;
    for year in start..=end.div_euclid(12) {
        let opening = cost - shown.depreciated;
        let upto = end.min(year * 12 + 11);
        // A year's full amount over the months in service up to `upto`,
        // leaving the 備忘価額 of 1 yen (所令134).
        let prorated = |annual: i64| {
            let months = asset.months_in_service(year * 12, upto);
            ceil_div(i128::from(annual) * i128::from(months), 12)
                .min(opening - 1)
                .max(0)
        };
        let (base, rate, guarantee, amount) = match asset.method {
            DepreciationMethod::StraightLine(life) => {
                let rate = life.rates().straight_line;
                let annual = ceil_div(i128::from(cost) * i128::from(rate), 1000);
                (cost, RateColumn::Rate(rate), None, prorated(annual))
            }
            DepreciationMethod::DecliningBalance(life) => {
                let rates = life.rates();
                let guarantee = ceil_div(i128::from(cost) * i128::from(rates.guarantee), 100_000);
                let unadjusted = ceil_div(i128::from(opening) * i128::from(rates.declining), 1000);
                if unadjusted < guarantee {
                    revised_base.get_or_insert(opening);
                }
                let guarantee = (rates.guarantee > 0).then_some(guarantee);
                match revised_base {
                    Some(base) => {
                        let annual = ceil_div(i128::from(base) * i128::from(rates.revised), 1000);
                        let rate = RateColumn::Revised(rates.revised);
                        (base, rate, guarantee, prorated(annual))
                    }
                    None => {
                        let rate = RateColumn::Rate(rates.declining);
                        (opening, rate, guarantee, prorated(unadjusted))
                    }
                }
            }
            DepreciationMethod::LumpSum => {
                let due = year - start < 3 && upto >= in_service.max(year * 12);
                let third = ceil_div(i128::from(cost), 3).min(opening);
                (
                    cost,
                    RateColumn::OneThird,
                    None,
                    if due { third } else { 0 },
                )
            }
            DepreciationMethod::SmallAmount => {
                let due = year == start && upto >= in_service;
                (cost, RateColumn::Blank, None, if due { cost } else { 0 })
            }
        };
        shown = Through {
            depreciated: shown.depreciated + amount,
            base,
            rate,
            guarantee,
        };
    }
    shown
}

/// The row of `asset` for a fiscal year over `period`, or `None` when the
/// year shows none: the asset entered service after the period, left it
/// before the period (一括償却資産 never leaves), or has nothing left to
/// depreciate and no book value.
pub fn depreciation(asset: &FixedAsset, period: Period) -> Option<Depreciation> {
    let (first, last) = (index(period.first_day()), index(period.last_day()));
    let left_before = asset.method != DepreciationMethod::LumpSum
        && asset.disposed_on.is_some_and(|d| index(d) < first);
    if index(asset.in_service_on) > last || left_before {
        return None;
    }
    let before = through(asset, first - 1).depreciated;
    let shown = through(asset, last);
    let amount = shown.depreciated - before;
    let closing = asset.cost.value() - shown.depreciated;
    if amount == 0 && closing == 0 {
        return None;
    }
    let months = asset
        .method
        .useful_life()
        .map(|_| asset.months_in_service(first, last));
    let business = ceil_div(
        i128::from(amount) * i128::from(asset.business_share.percent()),
        100,
    );
    let mut asset = asset.clone();
    asset.disposed_on = asset.disposed_on.filter(|d| index(*d) <= last);
    Some(Depreciation {
        asset,
        guarantee: shown.guarantee,
        base: shown.base,
        rate: shown.rate,
        months,
        amount,
        business,
        closing,
    })
}

/// The 減価償却費の計算 of a fiscal year over `period`: the row of each of
/// `assets` that has one, in register order.
pub fn depreciation_rows(assets: &[FixedAsset], period: Period) -> Vec<Depreciation> {
    let mut assets: Vec<&FixedAsset> = assets.iter().collect();
    assets.sort_by(|a, b| register_order(a, b));
    assets
        .into_iter()
        .filter_map(|asset| depreciation(asset, period))
        .collect()
}

/// The most 少額減価償却資産 costs a full year may expense (措法28の2).
pub const SMALL_AMOUNT_CAP: i64 = 3_000_000;

/// The 少額減価償却資産 entering service in one calendar year cost more than
/// the year's cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmallAmountCapExceededError {
    pub year: i32,
    pub total: i64,
    pub cap: i64,
}

/// Refuses `assets`, a whole register, if the 少額減価償却資産 among them
/// entering service in calendar year `year` cost more than its cap: 3,000,000
/// yen, prorated by month over the months of `periods` in the year when they
/// cover less of it, as in the year a business starts or ends. A year no
/// period covers takes the full cap.
pub fn check_small_amount_cap(
    assets: &[FixedAsset],
    year: i32,
    periods: &[Period],
) -> Result<(), SmallAmountCapExceededError> {
    let months: i64 = periods
        .iter()
        .flat_map(|period| period.months())
        .filter(|month| month.year() == year)
        .count()
        .try_into()
        .expect("a year has 12 months");
    let months = if months == 0 { 12 } else { months };
    let cap = SMALL_AMOUNT_CAP / 12 * months;
    let total: i64 = assets
        .iter()
        .filter(|a| a.method == DepreciationMethod::SmallAmount)
        .filter(|a| a.in_service_on.year() == year)
        .map(|a| a.cost.value())
        .sum();
    if total > cap {
        return Err(SmallAmountCapExceededError { year, total, cap });
    }
    Ok(())
}

/// The content of the depreciation entry of a fiscal year over `period`,
/// dated its last day: a line debiting 減価償却費 by the business parts of
/// `rows`, one debiting 事業主貸 by the household parts, each only if
/// positive, then a line crediting each asset's account title by its whole
/// amount, its memo the asset's name. Every side is 対象外. `None` when
/// nothing depreciates.
pub fn depreciation_entry(
    period: Period,
    rows: &[Depreciation],
) -> Result<Option<TransactionContent>, GeneratedContentError> {
    let rows: Vec<&Depreciation> = rows.iter().filter(|row| row.amount > 0).collect();
    if rows.is_empty() {
        return Ok(None);
    }
    let amount = |value: i64| {
        MonetaryAmount::new(value)
            .map(PositiveMonetaryAmount::new)
            .map_err(GeneratedContentError::AmountOutOfRange)
    };
    let total = |part: fn(&Depreciation) -> i64| {
        rows.iter()
            .fold(0_i64, |sum, row| sum.saturating_add(part(row)))
    };
    let mut lines = Vec::new();
    if let Ok(business) = amount(total(|row| row.business))? {
        lines.push(debit(Side::Expense {
            account_title_id: depreciation_expense(),
            tax_category: PurchaseTaxCategory::OutOfScope,
            amount: business,
        }));
    }
    if let Ok(household) = amount(total(Depreciation::household))? {
        lines.push(debit(Side::Asset {
            account_title_id: owner_drawings(),
            tax_category: PurchaseTaxCategory::OutOfScope,
            amount: household,
        }));
    }
    for row in rows {
        let credit = Side::Asset {
            account_title_id: row.asset.account_title_id.clone(),
            tax_category: PurchaseTaxCategory::OutOfScope,
            amount: amount(row.amount)?.expect("the row depreciates"),
        };
        lines.push(Line {
            sides: LineSides::Credit(credit),
            memo: row.asset.name.as_str().to_owned(),
        });
    }
    let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    TransactionContent::new(period.last_day(), lines, partners, tags, documents)
        .map(Some)
        .map_err(GeneratedContentError::Invalid)
}

fn debit(side: Side) -> Line {
    Line {
        sides: LineSides::Debit(side),
        memo: String::new(),
    }
}

/// 減価償却費, the standard account title the business part is booked to.
fn depreciation_expense() -> ExpenseAccountTitleId {
    ExpenseAccountTitleId::new(AccountTitleIdSuffix::from_static("depreciation"))
}

/// The namespace of the UUIDs that name depreciation entries.
const ENTRY_NAMESPACE: uuid::Uuid =
    uuid::Uuid::from_u128(0x3d0c_9a8e_51f4_4b6a_9e27_c0d5_8b1f_6a42);

/// The ID of depreciation entry `generation` of fiscal year `year`, counting
/// from 0.
pub fn depreciation_entry_id(year: &FiscalYearId, generation: u32) -> TransactionId {
    generated_id(&ENTRY_NAMESPACE, year, generation)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::{AccountTitle, AssetLine};
    use crate::fixtures::{calendar_year, date, standard};
    use crate::household_apportionment::household_transfer_id;
    use crate::ids::AccountTitleId;

    fn life(years: u64) -> UsefulLife {
        UsefulLife::new(years).unwrap()
    }

    fn tools() -> AssetAccountTitleId {
        let AccountTitle::Asset(asset) = standard("工具器具備品") else {
            unreachable!("工具器具備品 is an asset")
        };
        asset.id().clone()
    }

    /// An asset wholly for business, acquired and in service on `in_service`.
    fn asset(cost: i64, method: DepreciationMethod, in_service: NaiveDate) -> FixedAsset {
        FixedAsset {
            id: FixedAssetId::new("00000000-0000-4000-8000-00000000fa01").unwrap(),
            name: Name::new("パソコン").unwrap(),
            account_title_id: tools(),
            acquired_on: in_service,
            in_service_on: in_service,
            cost: PositiveMonetaryAmount::new(MonetaryAmount::new(cost).unwrap()).unwrap(),
            method,
            business_share: BusinessShare::new(100).unwrap(),
            disposed_on: None,
        }
    }

    /// The amount and closing book value of `asset` in each calendar year of
    /// `years`, `None` for a year with no row.
    fn schedule(
        asset: &FixedAsset,
        years: std::ops::RangeInclusive<i32>,
    ) -> Vec<Option<(i64, i64)>> {
        years
            .map(|year| {
                depreciation(asset, calendar_year(year)).map(|row| (row.amount, row.closing))
            })
            .collect()
    }

    #[test]
    fn keeps_the_rate_tables_in_useful_life_order_with_known_rows() {
        for (offset, row) in RATES.iter().enumerate() {
            assert_eq!(usize::from(row.0), offset + 2);
        }
        let rates = |years| {
            let rates = life(years).rates();
            (
                rates.straight_line,
                rates.declining,
                rates.revised,
                rates.guarantee,
            )
        };
        assert_eq!(rates(2), (500, 1000, 0, 0));
        assert_eq!(rates(4), (250, 500, 1000, 12499));
        assert_eq!(rates(5), (200, 400, 500, 10800));
        assert_eq!(rates(10), (100, 200, 250, 6552));
        assert_eq!(rates(22), (46, 91, 100, 3182));
        assert_eq!(rates(47), (22, 43, 44, 1532));
        assert_eq!(rates(50), (20, 40, 42, 1440));
        for years in [0, 1, 51, 256] {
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

        let years = schedule(&pc, 2025..=2037);

        let mut expected = vec![None];
        expected.extend((1..=9).map(|n| Some((100_000, 1_000_000 - 100_000 * n))));
        expected.extend([Some((99_999, 1)), Some((0, 1)), Some((0, 1))]);
        assert_eq!(years, expected);
        let row = depreciation(&pc, calendar_year(2026)).unwrap();
        assert_eq!(
            (row.base, row.rate, row.months),
            (1_000_000, RateColumn::Rate(100), Some(12))
        );
    }

    #[test]
    fn prorates_the_first_year_by_the_months_in_service_and_rounds_up() {
        // In service on 15 June: June to December is 7 months.
        let pc = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 6, 15),
        );

        let first = depreciation(&pc, calendar_year(2026)).unwrap();
        let second = depreciation(&pc, calendar_year(2027)).unwrap();

        assert_eq!(
            (first.months, first.amount, first.closing),
            (Some(7), 58_334, 941_666)
        );
        assert_eq!((second.months, second.amount), (Some(12), 100_000));
    }

    #[test]
    fn prorates_a_short_first_period_over_twelve_months() {
        let pc = asset(
            600_000,
            DepreciationMethod::StraightLine(life(4)),
            date(2026, 10, 1),
        );
        let opening_year = Period::new(date(2026, 10, 1), date(2026, 12, 31)).unwrap();

        let row = depreciation(&pc, opening_year).unwrap();

        assert_eq!((row.months, row.amount), (Some(3), 37_500));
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

        let years = schedule(&machine, 2026..=2036);
        let seventh = depreciation(&machine, calendar_year(2032)).unwrap();
        let sixth = depreciation(&machine, calendar_year(2031)).unwrap();

        let amounts: Vec<_> = years.iter().map(|year| year.unwrap().0).collect();
        assert_eq!(
            amounts,
            [
                200_000, 160_000, 128_000, 102_400, 81_920, 65_536, 65_536, 65_536, 65_536, 65_535,
                0
            ]
        );
        assert_eq!(years[9], Some((65_535, 1)));
        assert_eq!((sixth.base, sixth.rate), (327_680, RateColumn::Rate(200)));
        assert_eq!(
            (seventh.base, seventh.rate),
            (262_144, RateColumn::Revised(250))
        );
        assert_eq!(seventh.guarantee, Some(65_520));
    }

    #[test]
    fn compares_the_full_year_amount_with_the_guarantee_before_prorating() {
        // 決算書の書き方 記載例: 390,000 yen over 5 years, 償却保証額 42,120.
        let car = asset(
            390_000,
            DepreciationMethod::DecliningBalance(life(5)),
            date(2026, 10, 1),
        );

        let row = depreciation(&car, calendar_year(2026)).unwrap();

        assert_eq!(row.guarantee, Some(42_120));
        assert_eq!(
            (row.base, row.months, row.amount),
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

        let years = schedule(&pc, 2026..=2028);
        let disposal = depreciation(&pc, calendar_year(2027)).unwrap();
        let before = depreciation(&pc, calendar_year(2026)).unwrap();

        assert_eq!(
            years,
            [Some((300_000, 600_000)), Some((75_000, 525_000)), None]
        );
        assert_eq!(disposal.months, Some(3));
        assert_eq!(disposal.asset.disposed_on, Some(date(2027, 3, 20)));
        assert_eq!(before.asset.disposed_on, None);
    }

    #[test]
    fn splits_a_calendar_year_between_two_periods_without_counting_it_twice() {
        let pc = asset(
            1_000_000,
            DepreciationMethod::DecliningBalance(life(4)),
            date(2026, 3, 1),
        );
        let spring = Period::new(date(2026, 1, 1), date(2026, 6, 30)).unwrap();

        let spring = depreciation(&pc, spring).unwrap();
        let rest = depreciation(
            &pc,
            Period::new(date(2026, 7, 1), date(2026, 12, 31)).unwrap(),
        )
        .unwrap();
        let whole = depreciation(&pc, calendar_year(2026)).unwrap();

        assert_eq!((spring.months, rest.months), (Some(4), Some(6)));
        assert_eq!(spring.amount + rest.amount, whole.amount);
        assert_eq!(rest.closing, whole.closing);
    }

    #[test]
    fn books_the_months_of_each_calendar_year_a_period_spans() {
        let pc = asset(
            1_200_000,
            DepreciationMethod::StraightLine(life(4)),
            date(2026, 1, 1),
        );
        let april_to_march = |year| Period::new(date(year, 4, 1), date(year + 1, 3, 31)).unwrap();

        let first = depreciation(&pc, april_to_march(2026)).unwrap();
        let second = depreciation(&pc, april_to_march(2027)).unwrap();

        // 300,000 a year: April to December of one year, then January to March
        // of the next.
        assert_eq!(
            (first.months, first.amount, first.closing),
            (Some(12), 300_000, 825_000)
        );
        assert_eq!((second.amount, second.closing), (300_000, 525_000));
    }

    #[test]
    fn expenses_a_lump_sum_asset_by_thirds_even_after_its_disposal() {
        let mut desk = asset(100_000, DepreciationMethod::LumpSum, date(2026, 11, 1));
        desk.disposed_on = Some(date(2027, 2, 1));

        let years = schedule(&desk, 2026..=2029);
        let first = depreciation(&desk, calendar_year(2026)).unwrap();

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
            (first.base, first.rate, first.months),
            (100_000, RateColumn::OneThird, None)
        );
        let shelf = asset(180_000, DepreciationMethod::LumpSum, date(2026, 6, 1));
        assert_eq!(schedule(&shelf, 2026..=2026), [Some((60_000, 120_000))]);
    }

    #[test]
    fn expenses_a_small_amount_asset_whole_in_the_year_it_enters_service() {
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));

        let years = schedule(&fridge, 2025..=2027);
        let row = depreciation(&fridge, calendar_year(2026)).unwrap();

        assert_eq!(years, [None, Some((250_000, 0)), None]);
        assert_eq!(
            (row.rate, row.months, row.guarantee),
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

        let row = depreciation(&car, calendar_year(2026)).unwrap();

        // 58,334 × 60% = 35,000.4
        assert_eq!(
            (row.amount, row.business, row.household()),
            (58_334, 35_001, 23_333)
        );
    }

    #[test]
    fn caps_small_amount_assets_per_year_and_prorates_the_cap_of_a_short_year() {
        let small =
            |cost, month| asset(cost, DepreciationMethod::SmallAmount, date(2026, month, 1));
        let mut register: Vec<_> = (0..10).map(|_| small(290_000, 3)).collect();
        register.push(small(100_000, 4));
        let started = [Period::new(date(2026, 7, 1), date(2026, 12, 31)).unwrap()];
        let exceeded = |total, cap| {
            Err(SmallAmountCapExceededError {
                year: 2026,
                total,
                cap,
            })
        };

        let at_cap = check_small_amount_cap(&register, 2026, &[calendar_year(2026)]);
        let short = check_small_amount_cap(&register[..6], 2026, &started);
        register.push(small(100_000, 5));
        let over = check_small_amount_cap(&register, 2026, &[]);
        let next_year = check_small_amount_cap(&register, 2027, &[]);

        assert_eq!(at_cap, Ok(()));
        assert_eq!(short, exceeded(1_740_000, 1_500_000));
        assert_eq!(over, exceeded(3_100_000, 3_000_000));
        assert_eq!(next_year, Ok(()));
    }

    #[test]
    fn refuses_dates_out_of_order_and_a_method_the_asset_does_not_qualify_for() {
        let check = |cost, method, acquired_on: NaiveDate, in_service_on, disposed_on| {
            let mut asset = asset(cost, method, in_service_on);
            asset.acquired_on = acquired_on;
            asset.disposed_on = disposed_on;
            asset.validate()
        };
        let straight = DepreciationMethod::StraightLine(life(4));
        let declining = DepreciationMethod::DecliningBalance(life(4));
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
        let old = date(2012, 3, 31);
        assert_eq!(
            check(500_000, declining, old, old, None),
            Err(FixedAssetError::MethodNotInForce {
                method: MethodKind::DecliningBalance,
                acquired_on: old,
                from: date(2012, 4, 1),
                until: None,
            })
        );
        let late = date(2029, 4, 1);
        assert!(matches!(
            check(200_000, small, late, late, None),
            Err(FixedAssetError::MethodNotInForce { until: Some(_), .. })
        ));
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
    fn books_the_business_and_household_parts_against_each_assets_whole_amount() {
        let mut car = asset(
            1_000_000,
            DepreciationMethod::StraightLine(life(10)),
            date(2026, 6, 15),
        );
        car.name = Name::new("車").unwrap();
        car.business_share = BusinessShare::new(60).unwrap();
        let fridge = asset(250_000, DepreciationMethod::SmallAmount, date(2026, 5, 1));
        let rows = depreciation_rows(&[fridge.clone(), car], calendar_year(2026));

        let entry = depreciation_entry(calendar_year(2026), &rows)
            .unwrap()
            .unwrap();
        let none = depreciation_entry(
            calendar_year(2040),
            &depreciation_rows(&[fridge], calendar_year(2040)),
        );

        let sides: Vec<_> = entry
            .lines()
            .iter()
            .map(|line| {
                let (side, debit) = match &line.sides {
                    LineSides::Debit(side) => (side, true),
                    LineSides::Credit(side) => (side, false),
                    LineSides::Both { .. } => unreachable!(),
                };
                (
                    debit,
                    side.account_title_id(),
                    side.amount().value(),
                    line.memo.as_str(),
                )
            })
            .collect();
        let id = |name| standard(name).id();
        assert_eq!(entry.date(), date(2026, 12, 31));
        assert_eq!(
            sides,
            [
                (true, id("減価償却費"), 285_001, ""),
                (true, id("事業主貸"), 23_333, ""),
                (false, AccountTitleId::Asset(tools()), 250_000, "パソコン"),
                (false, AccountTitleId::Asset(tools()), 58_334, "車"),
            ]
        );
        assert!(entry.lines().iter().all(|line| {
            [line.sides.debit(), line.sides.credit()]
                .into_iter()
                .flatten()
                .all(|side| side.tax_category() == crate::account_title::TaxCategory::OutOfScope)
        }));
        assert_eq!(none, Ok(None));
    }

    #[test]
    fn books_to_the_standard_depreciation_expense_and_names_entries_apart_from_transfers() {
        let year = FiscalYearId::new("00000000-0000-4000-8000-000000002026").unwrap();
        assert_eq!(
            AccountTitleId::Expense(depreciation_expense()),
            standard("減価償却費").id()
        );
        assert_eq!(
            depreciation_entry_id(&year, 0),
            depreciation_entry_id(&year, 0)
        );
        assert_ne!(
            depreciation_entry_id(&year, 0),
            depreciation_entry_id(&year, 1)
        );
        assert_ne!(
            depreciation_entry_id(&year, 0),
            household_transfer_id(&year, 0)
        );
        let AccountTitle::Asset(asset) = standard("工具器具備品") else {
            unreachable!("工具器具備品 is an asset")
        };
        assert_eq!(asset.line(), AssetLine::Depreciation);
    }
}
