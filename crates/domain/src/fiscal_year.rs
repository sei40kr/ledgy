use chrono::{DateTime, Utc};

use crate::ids::{FiscalYearId, UserId};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClosingAction {
    Close,
    Reopen,
}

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
    consumption_tax_method: ConsumptionTaxMethod,
    closing_records: Vec<ClosingRecord>,
}

/// A closed fiscal year: its transactions and settings do not change until it
/// is reopened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedFiscalYear {
    id: FiscalYearId,
    consumption_tax_method: ConsumptionTaxMethod,
    closing_records: Vec<ClosingRecord>,
}

impl OpenFiscalYear {
    pub fn new(id: FiscalYearId, consumption_tax_method: ConsumptionTaxMethod) -> Self {
        Self {
            id,
            consumption_tax_method,
            closing_records: Vec::new(),
        }
    }

    pub fn id(&self) -> FiscalYearId {
        self.id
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
            consumption_tax_method: self.consumption_tax_method,
            closing_records: self.closing_records,
        }
    }

    pub fn set_consumption_tax_method(&mut self, method: ConsumptionTaxMethod) {
        self.consumption_tax_method = method;
    }
}

impl ClosedFiscalYear {
    pub fn id(&self) -> FiscalYearId {
        self.id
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
            consumption_tax_method: self.consumption_tax_method,
            closing_records: self.closing_records,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{at, user};

    fn year() -> OpenFiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt)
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
