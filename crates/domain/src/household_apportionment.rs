use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;

use crate::account_title::{Expense, ExpenseLine, PurchaseTaxCategory};
use crate::business_share::BusinessShare;
use crate::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};
use crate::money::{
    Balance, MonetaryAmount, MonetaryAmountOutOfRangeError, PositiveMonetaryAmount,
};
use crate::monthly_summary::{AccountTitleTotals, Month};
use crate::standard_account_titles::owner_drawings_id;
use crate::transaction::{Line, LineSides, MAX_LINES, Side, TransactionContent};

/// How a fiscal year splits its expenses between the business and the
/// household. An expense with no business share is wholly business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionment {
    year: FiscalYearId,
    business_shares: BTreeMap<ExpenseAccountTitleId, BusinessShare>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseholdApportionmentError {
    /// 減価償却費 is split asset by asset, by the depreciation.
    DepreciationExpense { id: ExpenseAccountTitleId },
    /// The transaction takes a line for each expense split.
    TooManyExpenses { count: usize },
}

impl HouseholdApportionment {
    pub fn new(
        year: FiscalYearId,
        business_shares: BTreeMap<ExpenseAccountTitleId, BusinessShare>,
    ) -> Result<Self, HouseholdApportionmentError> {
        let apportionment = Self {
            year,
            business_shares,
        };
        let ids = apportionment.business_shares.keys();
        let count = ids.filter(|id| apportionment.splits(id)).count();
        if count > MAX_LINES {
            return Err(HouseholdApportionmentError::TooManyExpenses { count });
        }
        Ok(apportionment)
    }

    pub fn empty(year: FiscalYearId) -> Self {
        Self {
            year,
            business_shares: BTreeMap::new(),
        }
    }

    pub fn with(
        &self,
        expense: &Expense,
        business_share: BusinessShare,
    ) -> Result<Self, HouseholdApportionmentError> {
        let id = expense.id().clone();
        if expense.line() == ExpenseLine::DepreciationExpense {
            return Err(HouseholdApportionmentError::DepreciationExpense { id });
        }
        let mut business_shares = self.business_shares.clone();
        business_shares.insert(id, business_share);
        Self::new(self.year, business_shares)
    }

    pub fn year(&self) -> FiscalYearId {
        self.year
    }

    pub fn business_shares(&self) -> &BTreeMap<ExpenseAccountTitleId, BusinessShare> {
        &self.business_shares
    }

    /// Whether part of expense `id` is the household's.
    pub fn splits(&self, id: &ExpenseAccountTitleId) -> bool {
        let business_share = self.business_shares.get(id);
        business_share.is_some_and(|share| share.percent() < 100)
    }

    /// The transaction that moves the household part of each balance to
    /// 事業主貸, or `None` when there is nothing to move. `totals` may list a
    /// month more than once, and leave out what the transaction itself booked.
    ///
    /// # Panics
    ///
    /// If `expenses` lacks an expense with something to move.
    pub fn transaction_content<'a>(
        &self,
        expenses: &[Expense],
        totals: impl IntoIterator<Item = (Month, &'a AccountTitleTotals)>,
    ) -> Result<Option<TransactionContent>, MonetaryAmountOutOfRangeError> {
        let mut balances: BTreeMap<&AccountTitleId, Balance> = BTreeMap::new();
        let in_year = totals
            .into_iter()
            .filter(|(month, _)| month.fiscal_year() == self.year);
        for (id, totals) in in_year.flat_map(|(_, totals)| totals) {
            let balance = balances.entry(id).or_default();
            *balance = balance.after(totals.debit, totals.credit);
        }
        let mut lines = Vec::new();
        for (id, business_share) in &self.business_shares {
            let balance = balances.get(&AccountTitleId::Expense(id.clone()));
            let balance = balance.map_or(0, |balance| balance.value().max(0));
            let household = MonetaryAmount::new(balance - business_share.business_part(balance))?;
            let Ok(amount) = PositiveMonetaryAmount::new(household) else {
                continue;
            };
            let expense = expenses
                .iter()
                .find(|expense| expense.id() == id)
                .expect("every expense split is given");
            lines.push(Line {
                sides: LineSides::Both {
                    debit: Side::Asset {
                        account_title_id: owner_drawings_id(),
                        tax_category: PurchaseTaxCategory::OutOfScope,
                        amount,
                    },
                    credit: Side::Expense {
                        account_title_id: id.clone(),
                        tax_category: expense.default_tax_category(),
                        amount,
                    },
                },
                memo: String::new(),
            });
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let last_day = NaiveDate::from_ymd_opt(self.year.year(), 12, 31)
            .expect("a fiscal year is in chrono's range");
        let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let content = TransactionContent::new(last_day, lines, partners, tags, documents)
            .expect("each line balances and no more expenses are split than lines allowed");
        Ok(Some(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fixtures::{account_title_id, cash, content, date, journal, rent, supplies};
    use crate::ids::AccountTitleIdSuffix;
    use crate::money::MAX_SAFE_YEN;
    use crate::monthly_summary::{SideTotals, summary_deltas};
    use crate::name::Name;
    use crate::standard_account_titles::standard_account_titles;

    fn year() -> FiscalYearId {
        FiscalYearId::new(2026)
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

    fn own(n: usize, line: ExpenseLine) -> Expense {
        Expense::new(
            ExpenseAccountTitleId::new(AccountTitleIdSuffix::new(format!("own-{n}")).unwrap()),
            Name::new(format!("科目{n}")).unwrap(),
            true,
            line,
            PurchaseTaxCategory::Taxable10,
        )
    }

    fn rent_at(percent: u64) -> HouseholdApportionment {
        HouseholdApportionment::empty(year())
            .with(&expense(rent()), share(percent))
            .unwrap()
    }

    fn rent_totals(debit: i64, credit: i64) -> AccountTitleTotals {
        AccountTitleTotals::from([(rent().id(), SideTotals { debit, credit })])
    }

    /// The yen moved to 事業主貸 from 地代家賃.
    fn moved(apportionment: &HouseholdApportionment, totals: &AccountTitleTotals) -> i64 {
        let january = Month::of(date(2026, 1, 1));
        let content = apportionment
            .transaction_content(&[expense(rent())], [(january, totals)])
            .unwrap();
        content.map_or(0, |content| {
            let credit = content.lines()[0].sides.credit().unwrap();
            credit.amount().value()
        })
    }

    #[test]
    fn moves_the_household_part_and_leaves_a_fraction_of_a_yen_to_the_business() {
        let cases = [
            (10_000, 60, 4_000),
            (101, 50, 50),
            (1, 1, 0),
            (100, 0, 100),
            (100, 100, 0),
            (0, 60, 0),
            (MAX_SAFE_YEN, 0, MAX_SAFE_YEN),
        ];
        for (balance, percent, household) in cases {
            assert_eq!(
                moved(&rent_at(percent), &rent_totals(balance, 0)),
                household,
                "{balance} at {percent}%"
            );
        }
    }

    #[test]
    fn moves_nothing_of_a_credit_balance() {
        assert_eq!(moved(&rent_at(60), &rent_totals(500, 1_000)), 0);
    }

    #[test]
    fn refuses_a_household_part_too_large_for_a_line() {
        let january = Month::of(date(2026, 1, 1));
        let totals = rent_totals(MAX_SAFE_YEN + 1, 0);

        let refused = rent_at(0).transaction_content(&[expense(rent())], [(january, &totals)]);

        assert_eq!(
            refused,
            Err(MonetaryAmountOutOfRangeError {
                value: MAX_SAFE_YEN + 1
            })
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

        let content = rent_at(0)
            .transaction_content(&[expense(rent())], totals)
            .unwrap()
            .unwrap();

        let credit = content.lines()[0].sides.credit().unwrap();
        assert_eq!(credit.amount().value(), 1_250);
    }

    #[test]
    fn debits_owner_drawings_for_each_expense_split_on_the_last_day() {
        let apportionment = rent_at(60).with(&expense(supplies()), share(100)).unwrap();
        let mut totals = rent_totals(10_000, 0);
        let bought = SideTotals {
            debit: 800,
            credit: 0,
        };
        totals.insert(supplies().id(), bought);
        let january = Month::of(date(2026, 1, 1));

        let content = apportionment
            .transaction_content(&[expense(rent())], [(january, &totals)])
            .unwrap()
            .unwrap();

        assert_eq!(content.date(), date(2026, 12, 31));
        let [line] = content.lines() else {
            panic!("{content:?}");
        };
        let (debit, credit) = (line.sides.debit().unwrap(), line.sides.credit().unwrap());
        assert_eq!(debit.account_title_id(), account_title_id("事業主貸"));
        assert_eq!(credit.account_title_id(), rent().id());
        assert_eq!(debit.amount().value(), 4_000);
        assert_eq!(Some(credit.tax_category()), rent().default_tax_category());
    }

    #[test]
    fn refuses_a_share_of_an_expense_reported_as_depreciation() {
        let standard = standard_account_titles()
            .into_iter()
            .find(|title| title.name() == "減価償却費");
        for depreciation in [
            expense(standard.unwrap()),
            own(1, ExpenseLine::DepreciationExpense),
        ] {
            let refused = HouseholdApportionment::empty(year()).with(&depreciation, share(50));
            let id = depreciation.id().clone();
            assert_eq!(
                refused,
                Err(HouseholdApportionmentError::DepreciationExpense { id })
            );
        }
    }

    #[test]
    fn splits_no_more_expenses_than_a_transaction_has_lines() {
        let mut apportionment = HouseholdApportionment::empty(year());
        for n in 0..MAX_LINES {
            apportionment = apportionment
                .with(&own(n, ExpenseLine::OtherExpenses), share(50))
                .unwrap();
        }
        let one_more = own(MAX_LINES, ExpenseLine::OtherExpenses);

        assert!(apportionment.with(&one_more, share(100)).is_ok());
        assert_eq!(
            apportionment.with(&one_more, share(99)),
            Err(HouseholdApportionmentError::TooManyExpenses {
                count: MAX_LINES + 1
            })
        );
    }
}
