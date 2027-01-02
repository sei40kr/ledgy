use chrono::{DateTime, Utc};

use crate::concurrency::{ConcurrencyVersion, Versioned};
use crate::household_apportionment::HouseholdApportionments;
use crate::ids::{FiscalYearId, UserId};
use crate::spelling::spellings;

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
    version: ConcurrencyVersion,
    consumption_tax_method: ConsumptionTaxMethod,
    household_apportionments: HouseholdApportionments,
    closing_records: Vec<ClosingRecord>,
}

/// A closed fiscal year: its transactions and settings do not change until it
/// is reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedFiscalYear {
    id: FiscalYearId,
    version: ConcurrencyVersion,
    consumption_tax_method: ConsumptionTaxMethod,
    household_apportionments: HouseholdApportionments,
    closing_records: Vec<ClosingRecord>,
}

/// A stored fiscal year, open or closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FiscalYear {
    Open(OpenFiscalYear),
    Closed(ClosedFiscalYear),
}

/// The year is not from [`OpenFiscalYear::MIN_YEAR`] to
/// [`OpenFiscalYear::MAX_YEAR`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearOutOfRangeError {
    pub id: FiscalYearId,
}

/// The fiscal year is closed, so it cannot be closed again or have its
/// settings changed.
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
    pub fn id(&self) -> FiscalYearId {
        match self {
            Self::Open(year) => year.id(),
            Self::Closed(year) => year.id(),
        }
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        match self {
            Self::Open(year) => year.consumption_tax_method(),
            Self::Closed(year) => year.consumption_tax_method(),
        }
    }

    pub fn household_apportionments(&self) -> &HouseholdApportionments {
        match self {
            Self::Open(year) => year.household_apportionments(),
            Self::Closed(year) => year.household_apportionments(),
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
            Self::Closed(year) => Err(FiscalYearClosedError { id: year.id() }),
        }
    }

    pub fn into_closed(self) -> Result<ClosedFiscalYear, FiscalYearOpenError> {
        match self {
            Self::Open(year) => Err(FiscalYearOpenError { id: year.id() }),
            Self::Closed(year) => Ok(year),
        }
    }

    pub fn at_version(self, version: ConcurrencyVersion) -> Self {
        match self {
            Self::Open(year) => Self::Open(year.at_version(version)),
            Self::Closed(year) => Self::Closed(year.at_version(version)),
        }
    }
}

impl Versioned for OpenFiscalYear {
    fn version(&self) -> ConcurrencyVersion {
        self.version
    }
}

impl Versioned for ClosedFiscalYear {
    fn version(&self) -> ConcurrencyVersion {
        self.version
    }
}

impl Versioned for FiscalYear {
    fn version(&self) -> ConcurrencyVersion {
        match self {
            Self::Open(year) => year.version(),
            Self::Closed(year) => year.version(),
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
    /// 青色申告 began with the 1950 tax reform.
    pub const MIN_YEAR: i32 = 1950;
    pub const MAX_YEAR: i32 = 2100;

    pub fn new(
        id: FiscalYearId,
        consumption_tax_method: ConsumptionTaxMethod,
    ) -> Result<Self, FiscalYearOutOfRangeError> {
        if !(Self::MIN_YEAR..=Self::MAX_YEAR).contains(&id.year()) {
            return Err(FiscalYearOutOfRangeError { id });
        }
        Ok(Self {
            id,
            version: ConcurrencyVersion::UNVERSIONED,
            consumption_tax_method,
            household_apportionments: HouseholdApportionments::default(),
            closing_records: Vec::new(),
        })
    }

    pub fn id(&self) -> FiscalYearId {
        self.id
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        self.consumption_tax_method
    }

    pub fn household_apportionments(&self) -> &HouseholdApportionments {
        &self.household_apportionments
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
            version: self.version,
            consumption_tax_method: self.consumption_tax_method,
            household_apportionments: self.household_apportionments,
            closing_records: self.closing_records,
        }
    }

    pub fn set_consumption_tax_method(&mut self, method: ConsumptionTaxMethod) {
        self.consumption_tax_method = method;
    }

    pub fn household_apportionments_mut(&mut self) -> &mut HouseholdApportionments {
        &mut self.household_apportionments
    }

    pub fn at_version(self, version: ConcurrencyVersion) -> Self {
        Self { version, ..self }
    }
}

impl ClosedFiscalYear {
    pub fn id(&self) -> FiscalYearId {
        self.id
    }

    pub fn consumption_tax_method(&self) -> ConsumptionTaxMethod {
        self.consumption_tax_method
    }

    pub fn household_apportionments(&self) -> &HouseholdApportionments {
        &self.household_apportionments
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
            version: self.version,
            consumption_tax_method: self.consumption_tax_method,
            household_apportionments: self.household_apportionments,
            closing_records: self.closing_records,
        }
    }

    fn at_version(self, version: ConcurrencyVersion) -> Self {
        Self { version, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{at, user};

    fn year() -> OpenFiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap()
    }

    #[test]
    fn takes_only_the_years_1950_to_2100() {
        let new = |year| OpenFiscalYear::new(FiscalYearId::new(year), ConsumptionTaxMethod::Exempt);
        for year in [1950, 2100] {
            assert_eq!(new(year).unwrap().id(), FiscalYearId::new(year));
        }
        for year in [i32::MIN, 1949, 2101, i32::MAX] {
            let id = FiscalYearId::new(year);
            assert_eq!(new(year), Err(FiscalYearOutOfRangeError { id }));
        }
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
        assert_eq!(year.id(), FiscalYearId::new(2026));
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
        let id = FiscalYearId::new(2026);

        assert_eq!(open.clone().into_open(), Ok(year()));
        assert_eq!(open.into_closed(), Err(FiscalYearOpenError { id }));
        assert_eq!(
            closed.clone().into_open(),
            Err(FiscalYearClosedError { id })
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
