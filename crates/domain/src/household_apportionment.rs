use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use crate::account_title::{Expense, ExpenseLine, PurchaseTaxCategory};
use crate::business_share::BusinessShare;
use crate::fiscal_year::OpenFiscalYear;
use crate::ids::{AccountTitleId, ExpenseAccountTitleId};
use crate::money::{
    Balance, MonetaryAmount, MonetaryAmountOutOfRangeError, PositiveMonetaryAmount,
};
use crate::monthly_summary::{AccountTitleTotals, Month};
use crate::standard_account_titles::owner_drawings_id;
use crate::transaction::{Line, LineSides, MAX_LINES, Side, TransactionContent};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionment {
    expense_id: ExpenseAccountTitleId,
    business_share: BusinessShare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdApportionmentError {
    DepreciationExpense { id: ExpenseAccountTitleId },
    NoHouseholdPart { id: ExpenseAccountTitleId },
}

impl HouseholdApportionment {
    pub fn new(
        expense: &Expense,
        business_share: BusinessShare,
    ) -> Result<Self, HouseholdApportionmentError> {
        let id = expense.id().clone();
        if expense.line() == ExpenseLine::DepreciationExpense {
            return Err(HouseholdApportionmentError::DepreciationExpense { id });
        }
        Self::restored(id, business_share)
    }

    pub fn restored(
        expense_id: ExpenseAccountTitleId,
        business_share: BusinessShare,
    ) -> Result<Self, HouseholdApportionmentError> {
        if business_share.percent() == 100 {
            return Err(HouseholdApportionmentError::NoHouseholdPart { id: expense_id });
        }
        Ok(Self {
            expense_id,
            business_share,
        })
    }

    pub fn expense_id(&self) -> &ExpenseAccountTitleId {
        &self.expense_id
    }

    pub fn business_share(&self) -> BusinessShare {
        self.business_share
    }

    fn household_part_of(&self, balance: Balance) -> i64 {
        balance.value() - self.business_share.business_part_of(balance.value())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HouseholdApportionments(BTreeMap<ExpenseAccountTitleId, HouseholdApportionment>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyHouseholdApportionmentsError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionmentNotFoundError {
    pub expense_id: ExpenseAccountTitleId,
}

impl HouseholdApportionments {
    pub fn set(
        &mut self,
        apportionment: HouseholdApportionment,
    ) -> Result<(), TooManyHouseholdApportionmentsError> {
        let expense_id = apportionment.expense_id.clone();
        if self.0.len() == MAX_LINES && !self.0.contains_key(&expense_id) {
            return Err(TooManyHouseholdApportionmentsError);
        }
        self.0.insert(expense_id, apportionment);
        Ok(())
    }

    pub fn delete(
        &mut self,
        expense_id: &ExpenseAccountTitleId,
    ) -> Result<(), HouseholdApportionmentNotFoundError> {
        match self.0.remove(expense_id) {
            Some(_) => Ok(()),
            None => Err(HouseholdApportionmentNotFoundError {
                expense_id: expense_id.clone(),
            }),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &HouseholdApportionment> {
        self.0.values()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdApportionmentEntryError {
    AmountOutOfRange(MonetaryAmountOutOfRangeError),
    UnknownExpense { id: ExpenseAccountTitleId },
}

pub fn household_apportionment_entry<'a>(
    year: &OpenFiscalYear,
    expenses: &[Expense],
    totals: impl IntoIterator<Item = (Month, &'a AccountTitleTotals)>,
) -> Result<Option<TransactionContent>, HouseholdApportionmentEntryError> {
    use HouseholdApportionmentEntryError as E;
    let mut balances: BTreeMap<&AccountTitleId, Balance> = BTreeMap::new();
    let in_year = totals
        .into_iter()
        .filter(|(month, _)| month.fiscal_year() == year.id());
    for (id, totals) in in_year.flat_map(|(_, totals)| totals) {
        let balance = balances.entry(id).or_default();
        *balance = balance.after(totals.debit, totals.credit);
    }
    let mut lines = Vec::new();
    for apportionment in year.household_apportionments().iter() {
        let id = apportionment.expense_id();
        let expense = expenses
            .iter()
            .find(|expense| expense.id() == id)
            .ok_or_else(|| E::UnknownExpense { id: id.clone() })?;
        let balance = balances.get(&AccountTitleId::Expense(id.clone()));
        let household_part = apportionment.household_part_of(balance.copied().unwrap_or_default());
        let amount = household_part.saturating_abs();
        let amount = MonetaryAmount::new(amount).map_err(E::AmountOutOfRange)?;
        let Ok(amount) = PositiveMonetaryAmount::new(amount) else {
            continue;
        };
        let drawings = Side::Asset {
            account_title_id: owner_drawings_id(),
            tax_category: PurchaseTaxCategory::OutOfScope,
            amount,
        };
        let expense = Side::Expense {
            account_title_id: id.clone(),
            tax_category: expense.default_tax_category(),
            amount,
        };
        let (debit, credit) = if household_part > 0 {
            (drawings, expense)
        } else {
            (expense, drawings)
        };
        lines.push(Line {
            sides: LineSides::Both { debit, credit },
            memo: String::new(),
        });
    }
    if lines.is_empty() {
        return Ok(None);
    }
    let last_day = NaiveDate::from_ymd_opt(year.id().year(), 12, 31)
        .expect("a fiscal year is in chrono's range");
    let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let content = TransactionContent::new(last_day, lines, partners, tags, documents)
        .expect("each line balances, and a year apportions no more expenses than lines allowed");
    Ok(Some(content))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fiscal_year::ConsumptionTaxMethod;
    use crate::fixtures::{content, date, drawings, journal, rent};
    use crate::ids::{AccountTitleIdSuffix, FiscalYearId};
    use crate::monthly_summary::SideTotals;
    use crate::name::Name;
    use crate::standard_account_titles::standard_account_titles;

    fn expense(account_title: AccountTitle) -> Expense {
        let AccountTitle::Expense(expense) = account_title else {
            unreachable!("{account_title:?} is no expense")
        };
        expense
    }

    fn newspapers() -> AccountTitle {
        AccountTitle::Expense(Expense::new(
            ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("newspapers").unwrap()),
            Name::new("新聞代").unwrap(),
            true,
            ExpenseLine::OtherExpenses,
            PurchaseTaxCategory::Taxable8,
        ))
    }

    fn apportionment(
        expense: &Expense,
        percent: u64,
    ) -> Result<HouseholdApportionment, HouseholdApportionmentError> {
        HouseholdApportionment::new(expense, BusinessShare::new(percent).unwrap())
    }

    fn entry_of_2026(expenses: &[(AccountTitle, u64, SideTotals)]) -> Option<TransactionContent> {
        let id = FiscalYearId::new(2026);
        let mut year = OpenFiscalYear::new(id, ConsumptionTaxMethod::Exempt).unwrap();
        let (mut titles, mut totals) = (Vec::new(), AccountTitleTotals::new());
        for (title, percent, booked) in expenses {
            let expense = expense(title.clone());
            year.household_apportionments_mut()
                .set(apportionment(&expense, *percent).unwrap())
                .unwrap();
            titles.push(expense);
            totals.insert(title.id(), *booked);
        }
        let january = Month::of(date(2026, 1, 1));
        household_apportionment_entry(&year, &titles, [(january, &totals)]).unwrap()
    }

    #[test]
    fn moves_the_household_part_of_each_expense_to_owner_drawings_on_december_31() {
        let side = |debit| SideTotals { debit, credit: 0 };

        let entry = entry_of_2026(&[(rent(), 60, side(10_000)), (newspapers(), 25, side(800))]);

        let lines = vec![
            journal(&drawings(), &newspapers(), 600),
            journal(&drawings(), &rent(), 4_000),
        ];
        assert_eq!(entry, Some(content(date(2026, 12, 31), lines)));
    }

    #[test]
    fn moves_the_household_part_back_when_refunds_exceed_the_payments() {
        let booked = SideTotals {
            debit: 500,
            credit: 1_000,
        };

        let entry = entry_of_2026(&[(rent(), 60, booked)]);

        let lines = vec![journal(&rent(), &drawings(), 200)];
        assert_eq!(entry, Some(content(date(2026, 12, 31), lines)));
    }

    #[test]
    fn refuses_depreciation() {
        let depreciation = standard_account_titles()
            .into_iter()
            .find(|title| title.name() == "減価償却費");
        let depreciation = expense(depreciation.unwrap());

        let id = depreciation.id().clone();
        assert_eq!(
            apportionment(&depreciation, 50),
            Err(HouseholdApportionmentError::DepreciationExpense { id })
        );
    }

    #[test]
    fn refuses_a_business_share_of_100_percent() {
        let rent = expense(rent());

        let id = rent.id().clone();
        assert_eq!(
            apportionment(&rent, 100),
            Err(HouseholdApportionmentError::NoHouseholdPart { id })
        );
    }

    fn nth(n: usize, percent: u64) -> HouseholdApportionment {
        let id = AccountTitleIdSuffix::new(format!("own-{n:02}")).unwrap();
        let share = BusinessShare::new(percent).unwrap();
        HouseholdApportionment::restored(ExpenseAccountTitleId::new(id), share).unwrap()
    }

    #[test]
    fn replaces_the_one_an_expense_already_has() {
        let mut apportionments = HouseholdApportionments::default();
        for (n, percent) in [(1, 60), (2, 50), (1, 30)] {
            apportionments.set(nth(n, percent)).unwrap();
        }

        let set: Vec<_> = apportionments.iter().cloned().collect();
        assert_eq!(set, [nth(1, 30), nth(2, 50)]);
    }

    #[test]
    fn takes_no_more_expenses_than_a_transaction_has_lines() {
        let mut apportionments = HouseholdApportionments::default();
        for n in 0..MAX_LINES {
            apportionments.set(nth(n, 50)).unwrap();
        }

        assert_eq!(
            apportionments.set(nth(MAX_LINES, 50)),
            Err(TooManyHouseholdApportionmentsError)
        );
        assert_eq!(apportionments.set(nth(0, 40)), Ok(()));
    }
}
