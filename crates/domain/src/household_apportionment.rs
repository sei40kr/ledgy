use std::collections::{BTreeMap, BTreeSet};

use crate::account_title::{Expense, ExpenseLine, PurchaseTaxCategory};
use crate::business_share::BusinessShare;
use crate::fiscal_year::{OpenFiscalYear, Period};
use crate::ids::{AccountTitleId, ExpenseAccountTitleId};
use crate::money::{
    Balance, MonetaryAmount, MonetaryAmountOutOfRangeError, PositiveMonetaryAmount,
};
use crate::monthly_summary::{AccountTitleTotals, Month, MonthlySummary, summary_deltas};
use crate::standard_account_titles::owner_drawings_id;
use crate::transaction::{Line, LineSides, MAX_LINES, Side, TransactionContent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionment {
    account_title_id: ExpenseAccountTitleId,
    business_share: BusinessShare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoHouseholdPartError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdApportionmentError {
    DepreciationExpense {
        account_title_id: ExpenseAccountTitleId,
    },
    NoHouseholdPart(NoHouseholdPartError),
}

impl HouseholdApportionment {
    pub fn new(
        expense: &Expense,
        business_share: BusinessShare,
    ) -> Result<Self, HouseholdApportionmentError> {
        let account_title_id = expense.id().clone();
        if expense.line() == ExpenseLine::DepreciationExpense {
            return Err(HouseholdApportionmentError::DepreciationExpense { account_title_id });
        }
        Self::restore(account_title_id, business_share)
            .map_err(HouseholdApportionmentError::NoHouseholdPart)
    }

    /// Rebuilds one that was stored, whose account title [`Self::new`] checked.
    pub fn restore(
        account_title_id: ExpenseAccountTitleId,
        business_share: BusinessShare,
    ) -> Result<Self, NoHouseholdPartError> {
        if business_share.percent() == 100 {
            return Err(NoHouseholdPartError);
        }
        Ok(Self {
            account_title_id,
            business_share,
        })
    }

    pub fn account_title_id(&self) -> &ExpenseAccountTitleId {
        &self.account_title_id
    }

    pub fn business_share(&self) -> BusinessShare {
        self.business_share
    }

    fn household_part_of(&self, balance: Balance) -> Balance {
        let balance = balance.value();
        Balance::new(balance - self.business_share.business_part_of(balance))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HouseholdApportionments(BTreeMap<ExpenseAccountTitleId, HouseholdApportionment>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyHouseholdApportionmentsError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionmentNotFoundError {
    pub account_title_id: ExpenseAccountTitleId,
}

impl HouseholdApportionments {
    pub const MAX: usize = MAX_LINES;

    pub fn set(
        &mut self,
        apportionment: HouseholdApportionment,
    ) -> Result<(), TooManyHouseholdApportionmentsError> {
        let id = apportionment.account_title_id.clone();
        if self.0.len() == Self::MAX && !self.0.contains_key(&id) {
            return Err(TooManyHouseholdApportionmentsError);
        }
        self.0.insert(id, apportionment);
        Ok(())
    }

    pub fn delete(
        &mut self,
        account_title_id: &ExpenseAccountTitleId,
    ) -> Result<(), HouseholdApportionmentNotFoundError> {
        match self.0.remove(account_title_id) {
            Some(_) => Ok(()),
            None => Err(HouseholdApportionmentNotFoundError {
                account_title_id: account_title_id.clone(),
            }),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &HouseholdApportionment> {
        self.0.values()
    }

    fn apportions(&self, id: &AccountTitleId) -> bool {
        matches!(id, AccountTitleId::Expense(id) if self.0.contains_key(id))
    }
}

pub fn books_to_an_apportioned_expense(
    deltas: &BTreeMap<Month, AccountTitleTotals>,
    year: &OpenFiscalYear,
) -> bool {
    let apportionments = year.household_apportionments();
    deltas
        .iter()
        .filter(|(month, _)| year.period().contains_month(**month))
        .flat_map(|(_, totals)| totals.keys())
        .any(|id| apportionments.apportions(id))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdPartOutOfRangeError {
    pub account_title_id: ExpenseAccountTitleId,
    pub error: MonetaryAmountOutOfRangeError,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdApportionmentTransactionError {
    HouseholdPartOutOfRange(HouseholdPartOutOfRangeError),
    UnknownExpense {
        account_title_id: ExpenseAccountTitleId,
    },
}

/// `summaries` still count `previous`, the system transaction this one
/// replaces, and do not count `deltas` yet.
pub fn household_apportionment_transaction(
    year: &OpenFiscalYear,
    expenses: &[Expense],
    summaries: &[MonthlySummary],
    deltas: &BTreeMap<Month, AccountTitleTotals>,
    previous: Option<&TransactionContent>,
) -> Result<Option<TransactionContent>, HouseholdApportionmentTransactionError> {
    let without_previous = summary_deltas(previous, None);
    let stored = summaries
        .iter()
        .map(|summary| (&summary.month, &summary.totals));
    let balances = balances(year.period(), stored.chain(deltas).chain(&without_previous));
    let mut lines = Vec::new();
    for apportionment in year.household_apportionments().iter() {
        let id = AccountTitleId::Expense(apportionment.account_title_id.clone());
        let balance = balances.get(&id).copied().unwrap_or_default();
        lines.extend(line(apportionment, balance, expenses)?);
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let last_day = year.period().last_day();
    let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let content = TransactionContent::new(last_day, lines, partners, tags, documents)
        .expect("each line balances, and a year has no more apportionments than lines allowed");
    Ok(Some(content))
}

fn balances<'a>(
    period: Period,
    totals: impl Iterator<Item = (&'a Month, &'a AccountTitleTotals)>,
) -> BTreeMap<&'a AccountTitleId, Balance> {
    let mut balances: BTreeMap<_, Balance> = BTreeMap::new();
    let in_period = totals.filter(|(month, _)| period.contains_month(**month));
    for (id, totals) in in_period.flat_map(|(_, totals)| totals) {
        let balance = balances.entry(id).or_default();
        *balance = balance.after(totals.debit, totals.credit);
    }
    balances
}

fn line(
    apportionment: &HouseholdApportionment,
    balance: Balance,
    expenses: &[Expense],
) -> Result<Option<Line>, HouseholdApportionmentTransactionError> {
    use HouseholdApportionmentTransactionError as E;
    let id = &apportionment.account_title_id;
    let household_part = apportionment.household_part_of(balance);
    let amount = MonetaryAmount::new(household_part.value().saturating_abs()).map_err(|error| {
        E::HouseholdPartOutOfRange(HouseholdPartOutOfRangeError {
            account_title_id: id.clone(),
            error,
        })
    })?;
    let Ok(amount) = PositiveMonetaryAmount::new(amount) else {
        return Ok(None);
    };
    let expense = expenses
        .iter()
        .find(|expense| expense.id() == id)
        .ok_or_else(|| E::UnknownExpense {
            account_title_id: id.clone(),
        })?;
    let expense = Side::Expense {
        account_title_id: id.clone(),
        tax_category: expense.default_tax_category(),
        amount,
    };
    let drawings = Side::Asset {
        account_title_id: owner_drawings_id(),
        tax_category: PurchaseTaxCategory::OutOfScope,
        amount,
    };
    let (debit, credit) = if household_part > Balance::ZERO {
        (drawings, expense)
    } else {
        (expense, drawings)
    };
    Ok(Some(Line {
        sides: LineSides::Both { debit, credit },
        memo: String::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fiscal_year::ConsumptionTaxMethod;
    use crate::fixtures::{
        calendar_year, cash, content, date, drawings, fiscal_year_id, journal, rent,
    };
    use crate::ids::AccountTitleIdSuffix;
    use crate::name::Name;

    fn rent_expense() -> Expense {
        let AccountTitle::Expense(rent) = rent() else {
            unreachable!("地代家賃 is an expense")
        };
        rent
    }

    fn own(name: &str, line: ExpenseLine) -> Expense {
        Expense::new(
            ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own").unwrap()),
            Name::new(name).unwrap(),
            true,
            line,
            PurchaseTaxCategory::Taxable8,
        )
    }

    fn apportionment(
        expense: &Expense,
        percent: u64,
    ) -> Result<HouseholdApportionment, HouseholdApportionmentError> {
        HouseholdApportionment::new(expense, BusinessShare::new(percent).unwrap())
    }

    fn year_2026(apportioned: &[(&Expense, u64)]) -> OpenFiscalYear {
        year_over(calendar_year(2026), apportioned)
    }

    fn year_over(period: Period, apportioned: &[(&Expense, u64)]) -> OpenFiscalYear {
        let mut year = OpenFiscalYear::new(fiscal_year_id(1), period, ConsumptionTaxMethod::Exempt);
        for (expense, percent) in apportioned {
            let apportionment = apportionment(expense, *percent).unwrap();
            year.household_apportionments_mut()
                .set(apportionment)
                .unwrap();
        }
        year
    }

    fn summaries(booked: &[TransactionContent]) -> Vec<MonthlySummary> {
        let booked = booked
            .iter()
            .map(|content| summary_deltas(None, Some(content)));
        let months = booked.flatten().map(|(month, totals)| MonthlySummary {
            totals,
            ..MonthlySummary::empty(month)
        });
        months.collect()
    }

    fn paid(year: i32, month: u32, amount: i64) -> TransactionContent {
        content(
            date(year, month, 25),
            vec![journal(&rent(), &cash(), amount)],
        )
    }

    fn refunded(month: u32, amount: i64) -> TransactionContent {
        content(
            date(2026, month, 25),
            vec![journal(&cash(), &rent(), amount)],
        )
    }

    fn on_december_31(lines: Vec<Line>) -> TransactionContent {
        content(date(2026, 12, 31), lines)
    }

    fn of_rent(
        percent: u64,
        booked: &[TransactionContent],
        deltas: &BTreeMap<Month, AccountTitleTotals>,
        previous: Option<&TransactionContent>,
    ) -> Option<TransactionContent> {
        let rent = rent_expense();
        let year = year_2026(&[(&rent, percent)]);
        household_apportionment_transaction(&year, &[rent], &summaries(booked), deltas, previous)
            .unwrap()
    }

    #[test]
    fn moves_the_household_part_of_each_expense_to_owner_drawings_on_december_31() {
        let (rent_expense, newspapers) =
            (rent_expense(), own("新聞代", ExpenseLine::OtherExpenses));
        let year = year_2026(&[(&rent_expense, 60), (&newspapers, 25)]);
        let expenses = [rent_expense, newspapers.clone()];
        let newspapers = AccountTitle::Expense(newspapers);
        let bought = journal(&newspapers, &cash(), 800);
        let booked = summaries(&[
            paid(2026, 1, 10_000),
            content(date(2026, 1, 5), vec![bought]),
        ]);

        let made =
            household_apportionment_transaction(&year, &expenses, &booked, &BTreeMap::new(), None);

        let lines = vec![
            journal(&drawings(), &newspapers, 600),
            journal(&drawings(), &rent(), 4_000),
        ];
        assert_eq!(made, Ok(Some(on_december_31(lines))));
    }

    #[test]
    fn apportions_the_balance_left_after_refunds() {
        let made = of_rent(
            60,
            &[paid(2026, 1, 10_000), refunded(2, 5_000)],
            &BTreeMap::new(),
            None,
        );

        let line = journal(&drawings(), &rent(), 2_000);
        assert_eq!(made, Some(on_december_31(vec![line])));
    }

    #[test]
    fn moves_the_household_part_back_when_refunds_exceed_the_payments() {
        let made = of_rent(
            60,
            &[paid(2026, 1, 500), refunded(2, 1_000)],
            &BTreeMap::new(),
            None,
        );

        let line = journal(&rent(), &drawings(), 200);
        assert_eq!(made, Some(on_december_31(vec![line])));
    }

    #[test]
    fn makes_no_transaction_when_the_household_part_rounds_to_zero() {
        assert_eq!(
            of_rent(99, &[paid(2026, 1, 1)], &BTreeMap::new(), None),
            None
        );
    }

    #[test]
    fn makes_no_transaction_when_nothing_is_booked_to_the_expense() {
        assert_eq!(of_rent(60, &[], &BTreeMap::new(), None), None);
    }

    #[test]
    fn apportions_only_what_is_booked_in_the_fiscal_year() {
        let booked = [
            paid(2025, 12, 1),
            paid(2026, 1, 10),
            paid(2026, 12, 100),
            paid(2027, 1, 1_000),
        ];

        let made = of_rent(0, &booked, &BTreeMap::new(), None);

        let line = journal(&drawings(), &rent(), 110);
        assert_eq!(made, Some(on_december_31(vec![line])));
    }

    #[test]
    fn apportions_a_period_across_december_on_its_last_day() {
        let rent_expense = rent_expense();
        let period = Period::new(date(2025, 7, 1), date(2026, 6, 30)).unwrap();
        let year = year_over(period, &[(&rent_expense, 0)]);
        let booked = summaries(&[
            paid(2025, 6, 1),
            paid(2025, 7, 10),
            paid(2026, 6, 100),
            paid(2026, 7, 1_000),
        ]);

        let made = household_apportionment_transaction(
            &year,
            &[rent_expense],
            &booked,
            &BTreeMap::new(),
            None,
        );

        let line = journal(&drawings(), &rent(), 110);
        assert_eq!(made, Ok(Some(content(date(2026, 6, 30), vec![line]))));
    }

    #[test]
    fn includes_the_transaction_being_recorded_in_the_balance() {
        let deltas = summary_deltas(None, Some(&paid(2026, 3, 5_000)));

        let made = of_rent(60, &[paid(2026, 1, 10_000)], &deltas, None);

        let line = journal(&drawings(), &rent(), 6_000);
        assert_eq!(made, Some(on_december_31(vec![line])));
    }

    #[test]
    fn apportions_the_balance_without_the_household_part_already_moved() {
        let previous = on_december_31(vec![journal(&drawings(), &rent(), 4_000)]);
        let booked = [paid(2026, 1, 10_000), previous.clone()];

        let made = of_rent(60, &booked, &BTreeMap::new(), Some(&previous));

        assert_eq!(made, Some(previous));
    }

    #[test]
    fn finds_an_apportioned_expense_only_in_the_year_of_its_household_apportionment() {
        let year = year_2026(&[(&rent_expense(), 60)]);
        let books =
            |content| books_to_an_apportioned_expense(&summary_deltas(None, Some(&content)), &year);

        assert!(books(paid(2026, 1, 1)));
        assert!(!books(paid(2025, 12, 1)));
    }

    #[test]
    fn finds_no_apportioned_expense_in_a_transaction_of_another_expense() {
        let year = year_2026(&[(&rent_expense(), 60)]);
        let newspapers = AccountTitle::Expense(own("新聞代", ExpenseLine::OtherExpenses));
        let bought = content(date(2026, 1, 1), vec![journal(&newspapers, &cash(), 1)]);

        let deltas = summary_deltas(None, Some(&bought));

        assert!(!books_to_an_apportioned_expense(&deltas, &year));
    }

    #[test]
    fn refuses_an_expense_reported_as_depreciation() {
        let depreciation = own("建物の償却", ExpenseLine::DepreciationExpense);

        let account_title_id = depreciation.id().clone();
        assert_eq!(
            apportionment(&depreciation, 50),
            Err(HouseholdApportionmentError::DepreciationExpense { account_title_id })
        );
    }

    #[test]
    fn refuses_a_household_apportionment_with_a_business_share_of_100_percent() {
        assert_eq!(
            apportionment(&rent_expense(), 100),
            Err(HouseholdApportionmentError::NoHouseholdPart(
                NoHouseholdPartError
            ))
        );
    }

    fn nth(n: usize, percent: u64) -> HouseholdApportionment {
        let id = AccountTitleIdSuffix::new(format!("own-{n:02}")).unwrap();
        let share = BusinessShare::new(percent).unwrap();
        HouseholdApportionment::restore(ExpenseAccountTitleId::new(id), share).unwrap()
    }

    fn full() -> HouseholdApportionments {
        let mut apportionments = HouseholdApportionments::default();
        for n in 0..50 {
            apportionments.set(nth(n, 50)).unwrap();
        }
        apportionments
    }

    #[test]
    fn replaces_the_household_apportionment_an_expense_already_has() {
        let mut apportionments = HouseholdApportionments::default();
        for (n, percent) in [(1, 60), (2, 50), (1, 30)] {
            apportionments.set(nth(n, percent)).unwrap();
        }

        let set: Vec<_> = apportionments.iter().cloned().collect();
        assert_eq!(set, [nth(1, 30), nth(2, 50)]);
    }

    #[test]
    fn refuses_a_fifty_first_household_apportionment() {
        assert_eq!(
            full().set(nth(50, 50)),
            Err(TooManyHouseholdApportionmentsError)
        );
    }

    #[test]
    fn replaces_a_household_apportionment_when_fifty_are_set() {
        assert_eq!(full().set(nth(0, 40)), Ok(()));
    }

    #[test]
    fn deletes_only_the_household_apportionment_of_the_given_expense() {
        let mut apportionments = HouseholdApportionments::default();
        for n in [1, 2] {
            apportionments.set(nth(n, 50)).unwrap();
        }

        let deleted = apportionments.delete(nth(1, 50).account_title_id());

        assert_eq!(deleted, Ok(()));
        let left: Vec<_> = apportionments.iter().cloned().collect();
        assert_eq!(left, [nth(2, 50)]);
    }

    #[test]
    fn refuses_to_delete_a_household_apportionment_that_is_not_set() {
        let account_title_id = nth(1, 50).account_title_id().clone();

        let refused = HouseholdApportionments::default().delete(&account_title_id);

        assert_eq!(
            refused,
            Err(HouseholdApportionmentNotFoundError { account_title_id })
        );
    }
}
