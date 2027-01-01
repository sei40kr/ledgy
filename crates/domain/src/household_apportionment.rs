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
use crate::transaction::{Line, LineSides, Side, TransactionContent};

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
    for apportionment in year.household_apportionments() {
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
    use crate::fixtures::{cash, content, date, drawings, journal, rent, supplies};
    use crate::ids::{AccountTitleIdSuffix, FiscalYearId};
    use crate::money::MAX_SAFE_YEN;
    use crate::monthly_summary::{SideTotals, summary_deltas};
    use crate::name::Name;
    use crate::standard_account_titles::standard_account_titles;

    fn year(apportionments: &[(AccountTitle, u64)]) -> OpenFiscalYear {
        let id = FiscalYearId::new(2026);
        let mut year = OpenFiscalYear::new(id, ConsumptionTaxMethod::Exempt).unwrap();
        for (title, percent) in apportionments {
            let apportionment =
                HouseholdApportionment::new(&expense(title.clone()), share(*percent)).unwrap();
            year.set_household_apportionment(apportionment).unwrap();
        }
        year
    }

    fn share(percent: u64) -> BusinessShare {
        BusinessShare::new(percent).unwrap()
    }

    fn expense(account_title: AccountTitle) -> Expense {
        let AccountTitle::Expense(expense) = account_title else {
            unreachable!("{account_title:?} is no expense")
        };
        expense
    }

    fn own_expense(line: ExpenseLine, default_tax_category: PurchaseTaxCategory) -> Expense {
        Expense::new(
            ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own-1").unwrap()),
            Name::new("独自の科目").unwrap(),
            true,
            line,
            default_tax_category,
        )
    }

    fn spent(balances: &[(AccountTitle, i64)]) -> AccountTitleTotals {
        let totals = balances.iter().map(|(title, debit)| {
            let (debit, credit) = (*debit, 0);
            (title.id(), SideTotals { debit, credit })
        });
        totals.collect()
    }

    fn entry(
        apportionments: &[(AccountTitle, u64)],
        totals: &AccountTitleTotals,
    ) -> Result<Option<TransactionContent>, HouseholdApportionmentEntryError> {
        let titles = apportionments.iter().map(|(title, _)| title.clone());
        let expenses: Vec<Expense> = titles.map(expense).collect();
        let january = Month::of(date(2026, 1, 1));
        household_apportionment_entry(&year(apportionments), &expenses, [(january, totals)])
    }

    fn rent_entry() -> TransactionContent {
        let entry = entry(&[(rent(), 60)], &spent(&[(rent(), 10_000)]));
        entry.unwrap().unwrap()
    }

    fn credited(entry: &TransactionContent) -> Vec<(AccountTitleId, i64)> {
        let credits = entry
            .lines()
            .iter()
            .map(|line| line.sides.credit().unwrap());
        credits
            .map(|credit| (credit.account_title_id(), credit.amount().value()))
            .collect()
    }

    fn moved_to_drawings(rent_percent: u64, totals: &AccountTitleTotals) -> i64 {
        let entry = entry(&[(rent(), rent_percent)], totals).unwrap();
        entry.map_or(0, |entry| credited(&entry)[0].1)
    }

    #[test]
    fn moves_the_household_part_and_leaves_a_fraction_of_a_yen_to_the_business() {
        let cases = [
            (10_000, 60, 4_000),
            (101, 50, 50),
            (1, 1, 0),
            (100, 0, 100),
            (0, 60, 0),
            (MAX_SAFE_YEN, 0, MAX_SAFE_YEN),
        ];
        for (balance, percent, household) in cases {
            assert_eq!(
                moved_to_drawings(percent, &spent(&[(rent(), balance)])),
                household,
                "{balance} at {percent}%"
            );
        }
    }

    #[test]
    fn moves_the_household_part_back_when_refunds_exceed_the_payments() {
        let refunded = SideTotals {
            debit: 500,
            credit: 1_000,
        };
        let totals = AccountTitleTotals::from([(rent().id(), refunded)]);

        let entry = entry(&[(rent(), 60)], &totals).unwrap().unwrap();

        assert_eq!(entry.lines(), [journal(&rent(), &drawings(), 200)]);
    }

    #[test]
    fn refuses_a_household_part_too_large_for_a_line() {
        let refused = entry(&[(rent(), 0)], &spent(&[(rent(), MAX_SAFE_YEN + 1)]));

        assert_eq!(
            refused,
            Err(HouseholdApportionmentEntryError::AmountOutOfRange(
                MonetaryAmountOutOfRangeError {
                    value: MAX_SAFE_YEN + 1
                }
            ))
        );
    }

    #[test]
    fn sums_an_expense_over_the_months_of_its_year_alone() {
        let booked = |year, month, line| {
            summary_deltas(None, Some(&content(date(year, month, 1), vec![line])))
        };
        let paid = |amount| journal(&rent(), &cash(), amount);
        let months = [
            booked(2025, 12, paid(7)),
            booked(2026, 1, paid(1_000)),
            booked(2026, 7, journal(&cash(), &rent(), 50)),
            booked(2026, 12, paid(300)),
            booked(2027, 1, paid(9)),
        ];
        let totals = months
            .iter()
            .flatten()
            .map(|(month, totals)| (*month, totals));

        let content =
            household_apportionment_entry(&year(&[(rent(), 0)]), &[expense(rent())], totals)
                .unwrap()
                .unwrap();

        assert_eq!(credited(&content), [(rent().id(), 1_250)]);
    }

    #[test]
    fn dates_the_entry_on_the_last_day_of_the_year() {
        assert_eq!(rent_entry().date(), date(2026, 12, 31));
    }

    #[test]
    fn moves_the_household_part_from_the_expense_to_owner_drawings() {
        let entry = rent_entry();

        let debit = entry.lines()[0].sides.debit().unwrap();
        assert_eq!(debit.account_title_id(), drawings().id());
        assert_eq!(credited(&entry), [(rent().id(), 4_000)]);
    }

    #[test]
    fn apportions_each_expense_by_its_own_share() {
        let totals = spent(&[(rent(), 10_000), (supplies(), 800)]);

        let entry = entry(&[(rent(), 60), (supplies(), 25)], &totals)
            .unwrap()
            .unwrap();

        assert_eq!(
            credited(&entry),
            [(rent().id(), 4_000), (supplies().id(), 600)]
        );
    }

    #[test]
    fn gives_each_side_the_default_consumption_tax_category_of_its_account_title() {
        let own = own_expense(ExpenseLine::OtherExpenses, PurchaseTaxCategory::Taxable8);
        let own = AccountTitle::Expense(own);

        let entry = entry(&[(own.clone(), 60)], &spent(&[(own.clone(), 1_000)]))
            .unwrap()
            .unwrap();

        let sides = &entry.lines()[0].sides;
        let tax_category = |side: Option<&Side>| side.map(Side::tax_category);
        assert_eq!(
            tax_category(sides.debit()),
            drawings().default_tax_category()
        );
        assert_eq!(tax_category(sides.credit()), own.default_tax_category());
    }

    #[test]
    fn refuses_a_year_that_apportions_an_expense_missing_from_the_account_titles() {
        let year = year(&[(rent(), 60)]);

        let refused = household_apportionment_entry(&year, &[expense(supplies())], []);

        let id = expense(rent()).id().clone();
        assert_eq!(
            refused,
            Err(HouseholdApportionmentEntryError::UnknownExpense { id })
        );
    }

    #[test]
    fn refuses_an_expense_reported_as_depreciation() {
        let standard = standard_account_titles()
            .into_iter()
            .find(|title| title.name() == "減価償却費");
        let own = own_expense(
            ExpenseLine::DepreciationExpense,
            PurchaseTaxCategory::OutOfScope,
        );
        for depreciation in [expense(standard.unwrap()), own] {
            let id = depreciation.id().clone();
            assert_eq!(
                HouseholdApportionment::new(&depreciation, share(50)),
                Err(HouseholdApportionmentError::DepreciationExpense { id })
            );
        }
    }

    #[test]
    fn refuses_a_business_share_of_100_percent() {
        let rent = expense(rent());

        let refused = HouseholdApportionment::new(&rent, share(100));

        let id = rent.id().clone();
        assert_eq!(
            refused,
            Err(HouseholdApportionmentError::NoHouseholdPart { id })
        );
    }
}
