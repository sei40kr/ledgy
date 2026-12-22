//! 家事按分: the household share of expenses paid partly for the household,
//! booked to 事業主貸 once a fiscal year by one transfer. Recorded
//! transactions never change for it.

use std::collections::{BTreeMap, BTreeSet};

use crate::account_title::{Expense, PurchaseTaxCategory};
use crate::fiscal_year::Period;
use crate::ids::{
    AccountTitleId, AccountTitleIdSuffix, AssetAccountTitleId, ExpenseAccountTitleId, FiscalYearId,
    TransactionId,
};
use crate::money::{
    Balance, MonetaryAmount, MonetaryAmountOutOfRangeError, PositiveMonetaryAmount,
};
use crate::monthly_summary::{MonthlySummary, summary_deltas};
use crate::transaction::{Line, LineSides, Side, TransactionContent, TransactionContentError};

/// The percent of an expense account title's balance a fiscal year counts as
/// business, from 0 to 100. An expense account title with none is wholly
/// business.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BusinessShare(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusinessShareOutOfRangeError {
    pub percent: u64,
}

impl BusinessShare {
    pub fn new(percent: u64) -> Result<Self, BusinessShareOutOfRangeError> {
        u8::try_from(percent)
            .ok()
            .filter(|percent| *percent <= 100)
            .map(Self)
            .ok_or(BusinessShareOutOfRangeError { percent })
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

/// The business share of each expense account title a fiscal year sets one
/// for.
pub type BusinessShares = BTreeMap<ExpenseAccountTitleId, BusinessShare>;

/// An expense account title's balance over a fiscal year, without the year's
/// transfer, and the business share that splits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apportionment {
    pub expense: Expense,
    pub business_share: BusinessShare,
    pub balance: Balance,
}

impl Apportionment {
    /// The part of the balance the transfer moves to 事業主貸: the balance
    /// less floor(balance × share / 100), so the business part is never
    /// overstated. Nothing when the balance is not positive.
    pub fn household(&self) -> i64 {
        let balance = self.balance.value();
        if balance <= 0 {
            return 0;
        }
        let business = i128::from(balance) * i128::from(self.business_share.0) / 100;
        balance - i64::try_from(business).expect("the business part is at most the balance")
    }

    /// The part of the balance that stays a business expense.
    pub fn business(&self) -> i64 {
        self.balance.value() - self.household()
    }
}

/// Each of `expenses` with its balance over the months of `period` in
/// `summaries`, less what `transfer`, the content the year's transfer has
/// now, books to it.
pub fn apportion(
    period: Period,
    expenses: Vec<(Expense, BusinessShare)>,
    summaries: &[MonthlySummary],
    transfer: Option<&TransactionContent>,
) -> Vec<Apportionment> {
    let undone = summary_deltas(transfer, None);
    let mut balances: BTreeMap<AccountTitleId, Balance> = BTreeMap::new();
    let months = summaries
        .iter()
        .map(|summary| (summary.month, &summary.totals))
        .chain(undone.iter().map(|(month, totals)| (*month, totals)));
    for (_, totals) in months.filter(|(month, _)| period.contains_month(*month)) {
        for (id, totals) in totals {
            let balance = balances.entry(id.clone()).or_default();
            *balance = balance.after(totals.debit, totals.credit);
        }
    }
    expenses
        .into_iter()
        .map(|(expense, business_share)| Apportionment {
            balance: balances
                .get(&AccountTitleId::Expense(expense.id().clone()))
                .copied()
                .unwrap_or_default(),
            expense,
            business_share,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HouseholdTransferError {
    /// A household share is more yen than a side carries.
    AmountOutOfRange(MonetaryAmountOutOfRangeError),
    Invalid(TransactionContentError),
}

/// The content of the transfer of a year over `period`: dated its last day,
/// with a line for each of `apportionments` that has a household share,
/// debiting 事業主貸 and crediting the expense at its default tax category.
/// `None` when none has one.
pub fn household_transfer(
    period: Period,
    apportionments: &[Apportionment],
) -> Result<Option<TransactionContent>, HouseholdTransferError> {
    let mut lines = Vec::new();
    for apportionment in apportionments.iter().filter(|a| a.household() > 0) {
        let amount = MonetaryAmount::new(apportionment.household())
            .map_err(HouseholdTransferError::AmountOutOfRange)?;
        let amount = PositiveMonetaryAmount::new(amount).expect("the household share is positive");
        let expense = &apportionment.expense;
        lines.push(Line {
            sides: LineSides::Both {
                debit: Side::Asset {
                    account_title_id: owner_drawings(),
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
    let (partners, tags, documents) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    TransactionContent::new(period.last_day(), lines, partners, tags, documents)
        .map(Some)
        .map_err(HouseholdTransferError::Invalid)
}

/// 事業主貸, the standard account title the household share is booked to.
fn owner_drawings() -> AssetAccountTitleId {
    AssetAccountTitleId::new(AccountTitleIdSuffix::from_static("owner_drawings"))
}

/// The namespace of the UUIDs that name transfers.
const TRANSFER_NAMESPACE: uuid::Uuid =
    uuid::Uuid::from_u128(0x7acf65a2_f35a_46ce_ad8f_3bab47d8f0fa);

/// The ID of transfer `generation` of fiscal year `year`, counting from 0: a
/// UUID v5 of both, so every run finds the same transfers. Each generation
/// starts only once the one before it is deleted, so a year has at most one
/// live transfer.
pub fn household_transfer_id(year: &FiscalYearId, generation: u32) -> TransactionId {
    let name = format!("{}#{generation}", year.as_str());
    let id = uuid::Uuid::new_v5(&TRANSFER_NAMESPACE, name.as_bytes());
    TransactionId::new(id.to_string()).expect("a UUID is canonical")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fixtures::*;
    use crate::money::MAX_SAFE_YEN;
    use crate::monthly_summary::{Month, SideTotals};

    fn share(percent: u64) -> BusinessShare {
        BusinessShare::new(percent).unwrap()
    }

    fn expense(account_title: AccountTitle) -> Expense {
        let AccountTitle::Expense(expense) = account_title else {
            panic!("{account_title:?} is no expense")
        };
        expense
    }

    fn split(balance: i64, percent: u64) -> (i64, i64) {
        let apportionment = Apportionment {
            expense: expense(rent()),
            business_share: share(percent),
            balance: Balance::new(balance),
        };
        (apportionment.business(), apportionment.household())
    }

    #[test]
    fn accepts_a_business_share_from_zero_to_one_hundred_percent() {
        assert_eq!(share(0).percent(), 0);
        assert_eq!(share(100).percent(), 100);
        for percent in [101, 256, u64::MAX] {
            assert_eq!(
                BusinessShare::new(percent),
                Err(BusinessShareOutOfRangeError { percent })
            );
        }
    }

    #[test]
    fn rounds_the_business_part_down_so_the_household_takes_the_fraction() {
        assert_eq!(split(1_001, 50), (500, 501));
        assert_eq!(split(999, 33), (329, 670));
        assert_eq!(split(1, 99), (0, 1));
        assert_eq!(split(120_000, 60), (72_000, 48_000));
    }

    #[test]
    fn moves_everything_at_zero_percent_and_nothing_at_one_hundred() {
        assert_eq!(split(80_000, 0), (0, 80_000));
        assert_eq!(split(80_000, 100), (80_000, 0));
    }

    #[test]
    fn moves_nothing_from_a_balance_that_is_zero_or_negative() {
        assert_eq!(split(0, 50), (0, 0));
        assert_eq!(split(-3_000, 50), (-3_000, 0));
    }

    #[test]
    fn splits_a_balance_too_large_for_i64_arithmetic_on_the_share() {
        assert_eq!(split(i64::MAX, 50), (i64::MAX / 2, i64::MAX / 2 + 1));
    }

    fn summary(month: Month, entries: &[(AccountTitle, i64, i64)]) -> MonthlySummary {
        MonthlySummary {
            month,
            totals: entries
                .iter()
                .map(|(title, debit, credit)| {
                    let (debit, credit) = (*debit, *credit);
                    (title.id(), SideTotals { debit, credit })
                })
                .collect(),
        }
    }

    #[test]
    fn apportions_the_years_balance_without_its_transfer() {
        let month = |year, month| Month::of(date(year, month, 1));
        let transfer = content(date(2026, 12, 31), vec![journal(&drawings(), &rent(), 600)]);
        let summaries = [
            summary(month(2025, 12), &[(rent(), 9_000, 0), (cash(), 0, 9_000)]),
            summary(month(2026, 1), &[(rent(), 1_000, 0), (cash(), 0, 1_000)]),
            summary(month(2026, 6), &[(rent(), 1_000, 100), (supplies(), 50, 0)]),
            summary(
                month(2026, 12),
                &[(rent(), 1_000, 600), (drawings(), 600, 0)],
            ),
        ];

        let apportionments = apportion(
            calendar_year(2026),
            vec![
                (expense(rent()), share(40)),
                (expense(supplies()), share(100)),
            ],
            &summaries,
            Some(&transfer),
        );

        let balances: Vec<_> = apportionments
            .iter()
            .map(|a| {
                (
                    a.expense.name().to_owned(),
                    a.balance.value(),
                    a.household(),
                )
            })
            .collect();
        assert_eq!(
            balances,
            [
                ("地代家賃".to_owned(), 2_900, 1_740),
                ("消耗品費".to_owned(), 50, 0)
            ]
        );
    }

    #[test]
    fn transfers_each_household_share_from_its_expense_to_owner_drawings_on_the_last_day() {
        let apportionment = |title, percent, balance| Apportionment {
            expense: expense(title),
            business_share: share(percent),
            balance: Balance::new(balance),
        };
        let period = calendar_year(2026);

        let transfer = household_transfer(
            period,
            &[
                apportionment(rent(), 60, 120_000),
                apportionment(supplies(), 100, 5_000),
            ],
        );
        let nothing = household_transfer(period, &[apportionment(rent(), 50, -1)]);

        assert_eq!(
            transfer,
            Ok(Some(content(
                date(2026, 12, 31),
                vec![journal(&drawings(), &rent(), 48_000)]
            )))
        );
        assert_eq!(nothing, Ok(None));
    }

    #[test]
    fn refuses_a_household_share_no_side_can_carry() {
        let apportionment = Apportionment {
            expense: expense(rent()),
            business_share: share(0),
            balance: Balance::new(MAX_SAFE_YEN + 1),
        };

        let transfer = household_transfer(calendar_year(2026), &[apportionment]);

        assert_eq!(
            transfer,
            Err(HouseholdTransferError::AmountOutOfRange(
                MonetaryAmountOutOfRangeError {
                    value: MAX_SAFE_YEN + 1
                }
            ))
        );
    }

    #[test]
    fn names_each_transfer_by_its_year_and_generation() {
        let year =
            |n: u8| FiscalYearId::new(format!("00000000-0000-4000-8000-0000000020{n:02}")).unwrap();

        let first = household_transfer_id(&year(26), 0);

        assert_eq!(first, household_transfer_id(&year(26), 0));
        assert_ne!(first, household_transfer_id(&year(26), 1));
        assert_ne!(first, household_transfer_id(&year(25), 0));
    }

    #[test]
    fn books_the_household_share_to_the_standard_owner_drawings() {
        assert_eq!(AccountTitleId::Asset(owner_drawings()), drawings().id());
        assert_eq!(drawings().name(), "事業主貸");
    }
}
