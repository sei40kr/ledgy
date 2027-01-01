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
use crate::transaction::{
    Line, LineSides, MAX_LINES, Side, TransactionContent, TransactionContentError,
};

/// The business shares a fiscal year sets. An expense with none is wholly
/// business.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BusinessShares(BTreeMap<ExpenseAccountTitleId, BusinessShare>);

/// More expenses have a household share than the entry has lines for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyApportionedExpensesError {
    pub count: usize,
}

/// 減価償却費 is apportioned asset by asset, in its own entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepreciationExpenseError {
    pub id: ExpenseAccountTitleId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusinessSharesError {
    DepreciationExpense(DepreciationExpenseError),
    TooMany(TooManyApportionedExpensesError),
}

impl BusinessShares {
    pub fn new(
        shares: BTreeMap<ExpenseAccountTitleId, BusinessShare>,
    ) -> Result<Self, TooManyApportionedExpensesError> {
        let shares = Self(shares);
        let count = shares.0.keys().filter(|id| shares.apportions(id)).count();
        if count > MAX_LINES {
            return Err(TooManyApportionedExpensesError { count });
        }
        Ok(shares)
    }

    pub fn with(
        &self,
        expense: &Expense,
        share: BusinessShare,
    ) -> Result<Self, BusinessSharesError> {
        let id = expense.id().clone();
        if expense.line() == ExpenseLine::DepreciationExpense {
            return Err(BusinessSharesError::DepreciationExpense(
                DepreciationExpenseError { id },
            ));
        }
        let mut shares = self.0.clone();
        shares.insert(id, share);
        Self::new(shares).map_err(BusinessSharesError::TooMany)
    }

    /// Whether part of expense `id` is the household's.
    pub fn apportions(&self, id: &ExpenseAccountTitleId) -> bool {
        self.0.get(id).is_some_and(|share| share.percent() < 100)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ExpenseAccountTitleId, BusinessShare)> {
        self.0.iter().map(|(id, share)| (id, *share))
    }
}

/// An expense's balance over a fiscal year before the household share is taken
/// out, and the business share that splits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apportionment {
    pub expense: Expense,
    pub business_share: BusinessShare,
    pub balance: Balance,
}

impl Apportionment {
    pub fn business_amount(&self) -> i64 {
        match self.balance.value() {
            balance if balance > 0 => self.business_share.business_part(balance),
            balance => balance,
        }
    }

    pub fn household_amount(&self) -> i64 {
        self.balance.value() - self.business_amount()
    }
}

/// `totals` are those of the summaries, and of whatever is to be added to or
/// taken out of them. Months outside `year` are ignored.
pub fn apportion<'a>(
    year: FiscalYearId,
    expenses: impl IntoIterator<Item = (Expense, BusinessShare)>,
    totals: impl IntoIterator<Item = (Month, &'a AccountTitleTotals)>,
) -> Vec<Apportionment> {
    let mut balances: BTreeMap<&AccountTitleId, Balance> = BTreeMap::new();
    for (month, totals) in totals {
        if month.fiscal_year() != year {
            continue;
        }
        for (id, totals) in totals {
            let balance = balances.entry(id).or_default();
            *balance = balance.after(totals.debit, totals.credit);
        }
    }
    expenses
        .into_iter()
        .map(|(expense, business_share)| {
            let balance = balances.get(&AccountTitleId::Expense(expense.id().clone()));
            Apportionment {
                balance: balance.copied().unwrap_or_default(),
                expense,
                business_share,
            }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApportionmentEntryError {
    AmountOutOfRange(MonetaryAmountOutOfRangeError),
    Invalid(TransactionContentError),
}

/// `None` when no expense has a household amount.
pub fn apportionment_entry(
    year: FiscalYearId,
    apportionments: &[Apportionment],
) -> Result<Option<TransactionContent>, ApportionmentEntryError> {
    let mut lines = Vec::new();
    for apportionment in apportionments {
        let amount = MonetaryAmount::new(apportionment.household_amount())
            .map_err(ApportionmentEntryError::AmountOutOfRange)?;
        let Ok(amount) = PositiveMonetaryAmount::new(amount) else {
            continue;
        };
        let expense = &apportionment.expense;
        lines.push(Line {
            sides: LineSides::Both {
                debit: Side::Asset {
                    account_title_id: owner_drawings_id(),
                    tax_category: PurchaseTaxCategory::OutOfScope,
                    amount,
                },
                credit: Side::Expense {
                    account_title_id: expense.id().clone(),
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
    let last_day =
        NaiveDate::from_ymd_opt(year.year(), 12, 31).expect("a fiscal year is in chrono's range");
    let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    TransactionContent::new(last_day, lines, partners, tags, documents)
        .map(Some)
        .map_err(ApportionmentEntryError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fixtures::{cash, content, date, journal, rent, supplies};
    use crate::ids::AccountTitleIdSuffix;
    use crate::monthly_summary::summary_deltas;
    use crate::name::Name;
    use crate::standard_account_titles::standard_account_titles;

    const YEAR: i32 = 2026;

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

    fn apportioned(balance: i64, percent: u64) -> Apportionment {
        Apportionment {
            expense: expense(rent()),
            business_share: share(percent),
            balance: Balance::new(balance),
        }
    }

    #[test]
    fn splits_a_balance_and_leaves_a_fraction_of_a_yen_to_the_business() {
        let cases = [
            (10_000, 60, 6_000, 4_000),
            (101, 50, 51, 50),
            (1, 1, 1, 0),
            (100, 0, 0, 100),
            (100, 100, 100, 0),
            (0, 60, 0, 0),
            (crate::money::MAX_SAFE_YEN, 0, 0, crate::money::MAX_SAFE_YEN),
        ];
        for (balance, percent, business, household) in cases {
            let split = apportioned(balance, percent);
            assert_eq!(
                (split.business_amount(), split.household_amount()),
                (business, household),
                "{balance} at {percent}%"
            );
        }
    }

    #[test]
    fn gives_the_household_nothing_of_a_credit_balance() {
        let refunded = apportioned(-500, 60);

        assert_eq!(refunded.household_amount(), 0);
        assert_eq!(
            apportionment_entry(FiscalYearId::new(YEAR), &[refunded]),
            Ok(None)
        );
    }

    #[test]
    fn sums_an_expense_over_the_months_of_its_year_alone() {
        let paid = |year, month, amount| {
            let line = journal(&rent(), &cash(), amount);
            summary_deltas(None, Some(&content(date(year, month, 1), vec![line])))
        };
        let refund = summary_deltas(
            None,
            Some(&content(
                date(YEAR, 7, 1),
                vec![journal(&cash(), &rent(), 50)],
            )),
        );
        let months = [
            paid(YEAR - 1, 12, 7),
            paid(YEAR, 1, 1_000),
            paid(YEAR, 12, 300),
            paid(YEAR + 1, 1, 9),
            refund,
        ];
        let totals = months
            .iter()
            .flatten()
            .map(|(month, totals)| (*month, totals));
        let expenses = [
            (expense(rent()), share(60)),
            (expense(supplies()), share(50)),
        ];

        let apportionments = apportion(FiscalYearId::new(YEAR), expenses, totals);

        let balances: Vec<_> = apportionments.iter().map(|a| a.balance.value()).collect();
        assert_eq!(balances, [1_250, 0]);
    }

    #[test]
    fn moves_each_household_amount_to_owner_drawings_on_the_last_day() {
        let wholly_business = Apportionment {
            expense: expense(supplies()),
            ..apportioned(800, 100)
        };

        let entry = apportionment_entry(
            FiscalYearId::new(YEAR),
            &[apportioned(10_000, 60), wholly_business],
        )
        .unwrap()
        .unwrap();

        assert_eq!(entry.date(), date(YEAR, 12, 31));
        let [line] = entry.lines() else {
            panic!("{entry:?}");
        };
        let (debit, credit) = (line.sides.debit().unwrap(), line.sides.credit().unwrap());
        assert_eq!(
            debit.account_title_id(),
            crate::fixtures::account_title_id("事業主貸")
        );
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
            let refused = BusinessShares::default().with(&depreciation, share(50));
            let id = depreciation.id().clone();
            assert_eq!(
                refused,
                Err(BusinessSharesError::DepreciationExpense(
                    DepreciationExpenseError { id }
                ))
            );
        }
    }

    #[test]
    fn apportions_no_more_expenses_than_the_entry_has_lines() {
        let mut shares = BusinessShares::default();
        for n in 0..MAX_LINES {
            shares = shares
                .with(&own(n, ExpenseLine::OtherExpenses), share(50))
                .unwrap();
        }
        let one_more = own(MAX_LINES, ExpenseLine::OtherExpenses);

        assert!(shares.with(&one_more, share(100)).is_ok());
        assert_eq!(
            shares.with(&one_more, share(99)),
            Err(BusinessSharesError::TooMany(
                TooManyApportionedExpensesError {
                    count: MAX_LINES + 1
                }
            ))
        );
    }
}
