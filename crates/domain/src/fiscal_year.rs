use chrono::{DateTime, NaiveDate, Utc};

use crate::ids::{FiscalYearId, UserId};
use crate::monthly_summary::Month;
use crate::spelling::spellings;

/// The most months a fiscal year's period spans.
pub const MAX_MONTHS: u32 = 12;

/// The days a fiscal year covers: whole calendar months, from the first day
/// of one month to the last day of a month at most [`MAX_MONTHS`] later, so a
/// monthly summary falls in exactly one period. It never changes once the
/// year is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Period {
    first: Month,
    last: Month,
}

/// Why a period was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeriodError {
    /// The first day is not the 1st of its month.
    FirstDayMidMonth { first_day: NaiveDate },
    /// The last day is not the last day of its month.
    LastDayMidMonth { last_day: NaiveDate },
    /// The last day is before the first day.
    EndsBeforeStart,
    /// The period spans more than [`MAX_MONTHS`] months.
    TooLong { months: u32 },
}

impl Period {
    pub fn new(first_day: NaiveDate, last_day: NaiveDate) -> Result<Self, PeriodError> {
        let (first, last) = (Month::of(first_day), Month::of(last_day));
        if first_day != first.first_day() {
            return Err(PeriodError::FirstDayMidMonth { first_day });
        }
        if last_day != last.last_day() {
            return Err(PeriodError::LastDayMidMonth { last_day });
        }
        if last < first {
            return Err(PeriodError::EndsBeforeStart);
        }
        let months = 12 * (last.year() - first.year()) + i32::from(last.month())
            - i32::from(first.month())
            + 1;
        let months = u32::try_from(months).expect("the last month is not before the first");
        if months > MAX_MONTHS {
            return Err(PeriodError::TooLong { months });
        }
        Ok(Self { first, last })
    }

    pub fn first_day(self) -> NaiveDate {
        self.first.first_day()
    }

    pub fn last_day(self) -> NaiveDate {
        self.last.last_day()
    }

    /// Every month of the period, oldest first.
    pub fn months(self) -> impl Iterator<Item = Month> {
        std::iter::successors(Some(self.first), move |month| {
            Some(month.next()).filter(|next| *next <= self.last)
        })
    }

    pub fn contains(self, date: NaiveDate) -> bool {
        self.contains_month(Month::of(date))
    }

    pub fn contains_month(self, month: Month) -> bool {
        self.first <= month && month <= self.last
    }

    /// Whether the two periods share a day.
    pub fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }
}

/// How the business stands toward consumption tax (消費税の課税方式) for a
/// year. Ledgy records it but does not compute the tax due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConsumptionTaxMethod {
    /// 免税事業者
    Exempt,
    /// 原則課税
    General,
    /// 簡易課税
    Simplified,
    /// 2割特例
    TwoTenthsSpecial,
}

spellings!(ConsumptionTaxMethod {
    Exempt => "exempt",
    General => "general",
    Simplified => "simplified",
    TwoTenthsSpecial => "twoTenthsSpecial",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClosingAction {
    Close,
    Reopen,
}

spellings!(ClosingAction {
    Close => "close",
    Reopen => "reopen",
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosingRecord {
    pub action: ClosingAction,
    pub by: UserId,
    pub at: DateTime<Utc>,
}

/// A fiscal year open for change. A new year starts open; a stored year is
/// rebuilt by replaying its closing records through
/// [`OpenFiscalYear::close`] and [`ClosedFiscalYear::reopen`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFiscalYear {
    id: FiscalYearId,
    period: Period,
    consumption_tax_method: ConsumptionTaxMethod,
    closing_records: Vec<ClosingRecord>,
}

/// A closed fiscal year: its transactions and settings do not change until it
/// is reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedFiscalYear {
    id: FiscalYearId,
    period: Period,
    consumption_tax_method: ConsumptionTaxMethod,
    closing_records: Vec<ClosingRecord>,
}

/// A stored fiscal year, open or closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FiscalYear {
    Open(OpenFiscalYear),
    Closed(ClosedFiscalYear),
}

/// The fiscal year is closed, so it cannot be closed again or have its
/// consumption tax method changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearClosedError {
    pub id: FiscalYearId,
}

/// The fiscal year is open, so it cannot be reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearOpenError {
    pub id: FiscalYearId,
}

impl FiscalYear {
    pub fn id(&self) -> &FiscalYearId {
        match self {
            Self::Open(year) => year.id(),
            Self::Closed(year) => year.id(),
        }
    }

    pub fn period(&self) -> Period {
        match self {
            Self::Open(year) => year.period(),
            Self::Closed(year) => year.period(),
        }
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        match self {
            Self::Open(year) => year.consumption_tax_method(),
            Self::Closed(year) => year.consumption_tax_method(),
        }
    }

    /// Every closing and reopening, oldest first.
    pub fn closing_records(&self) -> &[ClosingRecord] {
        match self {
            Self::Open(year) => year.closing_records(),
            Self::Closed(year) => year.closing_records(),
        }
    }

    pub fn into_open(self) -> Result<OpenFiscalYear, FiscalYearClosedError> {
        match self {
            Self::Open(year) => Ok(year),
            Self::Closed(year) => Err(FiscalYearClosedError { id: year.id }),
        }
    }

    pub fn into_closed(self) -> Result<ClosedFiscalYear, FiscalYearOpenError> {
        match self {
            Self::Open(year) => Err(FiscalYearOpenError { id: year.id }),
            Self::Closed(year) => Ok(year),
        }
    }
}

impl From<OpenFiscalYear> for FiscalYear {
    fn from(year: OpenFiscalYear) -> Self {
        Self::Open(year)
    }
}

impl From<ClosedFiscalYear> for FiscalYear {
    fn from(year: ClosedFiscalYear) -> Self {
        Self::Closed(year)
    }
}

impl OpenFiscalYear {
    pub fn new(
        id: FiscalYearId,
        period: Period,
        consumption_tax_method: ConsumptionTaxMethod,
    ) -> Self {
        Self {
            id,
            period,
            consumption_tax_method,
            closing_records: Vec::new(),
        }
    }

    pub fn id(&self) -> &FiscalYearId {
        &self.id
    }

    pub fn period(&self) -> Period {
        self.period
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        self.consumption_tax_method
    }

    /// Every closing and reopening, oldest first.
    pub fn closing_records(&self) -> &[ClosingRecord] {
        &self.closing_records
    }

    pub fn close(mut self, by: UserId, at: DateTime<Utc>) -> ClosedFiscalYear {
        self.closing_records.push(ClosingRecord {
            action: ClosingAction::Close,
            by,
            at,
        });
        ClosedFiscalYear {
            id: self.id,
            period: self.period,
            consumption_tax_method: self.consumption_tax_method,
            closing_records: self.closing_records,
        }
    }

    pub fn set_consumption_tax_method(&mut self, method: ConsumptionTaxMethod) {
        self.consumption_tax_method = method;
    }
}

impl ClosedFiscalYear {
    pub fn id(&self) -> &FiscalYearId {
        &self.id
    }

    pub fn period(&self) -> Period {
        self.period
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        self.consumption_tax_method
    }

    /// Every closing and reopening, oldest first.
    pub fn closing_records(&self) -> &[ClosingRecord] {
        &self.closing_records
    }

    pub fn reopen(mut self, by: UserId, at: DateTime<Utc>) -> OpenFiscalYear {
        self.closing_records.push(ClosingRecord {
            action: ClosingAction::Reopen,
            by,
            at,
        });
        OpenFiscalYear {
            id: self.id,
            period: self.period,
            consumption_tax_method: self.consumption_tax_method,
            closing_records: self.closing_records,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{at, calendar_year, date, user};

    fn id() -> FiscalYearId {
        FiscalYearId::new("00000000-0000-4000-8000-000000002026").unwrap()
    }

    fn year() -> OpenFiscalYear {
        OpenFiscalYear::new(id(), calendar_year(2026), ConsumptionTaxMethod::Exempt)
    }

    fn period(first: (i32, u32, u32), last: (i32, u32, u32)) -> Result<Period, PeriodError> {
        Period::new(
            date(first.0, first.1, first.2),
            date(last.0, last.1, last.2),
        )
    }

    #[test]
    fn spans_whole_months_up_to_twelve() {
        let one = period((2024, 2, 1), (2024, 2, 29)).unwrap();
        let period = period((2025, 7, 1), (2026, 6, 30)).unwrap();

        assert_eq!(period.first_day(), date(2025, 7, 1));
        assert_eq!(period.last_day(), date(2026, 6, 30));
        let months: Vec<_> = period.months().map(|m| (m.year(), m.month())).collect();
        assert_eq!(months.len(), 12);
        assert_eq!(months[..2], [(2025, 7), (2025, 8)]);
        assert_eq!(months[5..7], [(2025, 12), (2026, 1)]);
        assert_eq!(months[11], (2026, 6));
        assert_eq!(one.months().count(), 1);
        assert!(period.contains(date(2025, 7, 1)) && period.contains(date(2026, 6, 30)));
        assert!(!period.contains(date(2025, 6, 30)) && !period.contains(date(2026, 7, 1)));
    }

    #[test]
    fn refuses_a_period_of_part_months_backwards_or_over_twelve_months() {
        assert_eq!(
            period((2026, 1, 2), (2026, 12, 31)),
            Err(PeriodError::FirstDayMidMonth {
                first_day: date(2026, 1, 2)
            })
        );
        assert_eq!(
            period((2026, 1, 1), (2026, 2, 27)),
            Err(PeriodError::LastDayMidMonth {
                last_day: date(2026, 2, 27)
            })
        );
        assert_eq!(
            period((2026, 2, 1), (2026, 1, 31)),
            Err(PeriodError::EndsBeforeStart)
        );
        assert_eq!(
            period((2025, 1, 1), (2026, 1, 31)),
            Err(PeriodError::TooLong { months: 13 })
        );
    }

    #[test]
    fn overlaps_a_period_sharing_a_month_only() {
        let year = period((2025, 4, 1), (2026, 3, 31)).unwrap();
        let before = period((2024, 4, 1), (2025, 3, 31)).unwrap();
        let shared = period((2026, 3, 1), (2027, 2, 28)).unwrap();
        let inside = period((2025, 6, 1), (2025, 6, 30)).unwrap();

        assert!(!year.overlaps(before) && !before.overlaps(year));
        assert!(year.overlaps(shared) && shared.overlaps(year));
        assert!(year.overlaps(inside) && inside.overlaps(year));
        assert!(year.overlaps(year));
    }

    #[test]
    fn starts_open_with_no_closing_records() {
        assert!(year().closing_records().is_empty());
    }

    #[test]
    fn records_every_closing_and_reopening() {
        let year = year()
            .close(user("alice"), at(1))
            .reopen(user("bob"), at(2))
            .close(user("bob"), at(3));

        let record = |action, by, seconds| ClosingRecord {
            action,
            by: user(by),
            at: at(seconds),
        };
        assert_eq!(year.id(), &id());
        assert_eq!(year.period(), calendar_year(2026));
        assert_eq!(
            year.closing_records(),
            [
                record(ClosingAction::Close, "alice", 1),
                record(ClosingAction::Reopen, "bob", 2),
                record(ClosingAction::Close, "bob", 3),
            ]
        );
    }

    #[test]
    fn refuses_to_reopen_an_open_year_or_take_a_closed_one_as_open() {
        let open = FiscalYear::from(year());
        let closed = FiscalYear::from(year().close(user("alice"), at(1)));
        assert_eq!(open.clone().into_open(), Ok(year()));
        assert_eq!(open.into_closed(), Err(FiscalYearOpenError { id: id() }));
        assert_eq!(
            closed.clone().into_open(),
            Err(FiscalYearClosedError { id: id() })
        );
        assert_eq!(closed.into_closed().unwrap().closing_records().len(), 1);
    }

    #[test]
    fn spells_every_consumption_tax_method_and_closing_action() {
        let methods: Vec<_> = ConsumptionTaxMethod::ALL
            .iter()
            .map(|method| method.spelling())
            .collect();
        let actions: Vec<_> = ClosingAction::ALL
            .iter()
            .map(|action| action.spelling())
            .collect();
        assert_eq!(
            methods,
            ["exempt", "general", "simplified", "twoTenthsSpecial"]
        );
        assert_eq!(actions, ["close", "reopen"]);
        assert_eq!(
            ConsumptionTaxMethod::from_spelling("twoTenthsSpecial"),
            Some(ConsumptionTaxMethod::TwoTenthsSpecial)
        );
        assert_eq!(
            ConsumptionTaxMethod::from_spelling("TwoTenthsSpecial"),
            None
        );
    }

    #[test]
    fn keeps_the_consumption_tax_method_across_closing_and_reopening() {
        let mut year = year();
        year.set_consumption_tax_method(ConsumptionTaxMethod::General);
        let closed = year.close(user("alice"), at(1));
        assert_eq!(
            closed.consumption_tax_method(),
            ConsumptionTaxMethod::General
        );

        let mut reopened = closed.reopen(user("alice"), at(2));
        assert_eq!(
            reopened.consumption_tax_method(),
            ConsumptionTaxMethod::General
        );
        reopened.set_consumption_tax_method(ConsumptionTaxMethod::TwoTenthsSpecial);
        assert_eq!(
            reopened.consumption_tax_method(),
            ConsumptionTaxMethod::TwoTenthsSpecial
        );
    }
}
