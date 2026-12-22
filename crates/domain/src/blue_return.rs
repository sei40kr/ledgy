//! The 青色申告決算書 (一般用) of a fiscal year: its 損益計算書 and 貸借対照表,
//! each line the sum of the balances of the account titles reported on it,
//! and its 減価償却費の計算, a row per fixed asset.
//!
//! Ledgy records no stock count and no 引当金 or 準備金, so the form's
//! 期首・期末商品棚卸高 and 各種引当金・準備金等 lines are left out. It stops at
//! 青色申告特別控除前の所得金額 and computes no deduction or tax.

use std::collections::BTreeMap;
use std::ops::AddAssign;

use crate::account_title::{AccountTitle, AssetLine, ExpenseLine, LiabilityLine, RevenueLine};
use crate::balances::TrialBalanceRow;
use crate::fixed_asset::Depreciation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueReturn {
    pub income_statement: IncomeStatement,
    pub balance_sheet: BalanceSheet,
    /// 減価償却費の計算, computed from the fixed asset register.
    pub depreciation: Vec<Depreciation>,
}

/// The 損益計算書, every amount in yen as the form prints it: a revenue as
/// credits minus debits, an expense as debits minus credits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomeStatement {
    /// The parts of 売上(収入)金額: every revenue line, in form order.
    pub revenues: Vec<(RevenueLine, i64)>,
    /// 仕入金額, the whole of 売上原価 without stock counts.
    pub purchases: i64,
    /// 経費 from 租税公課 to 雑費, in form order.
    pub expenses: Vec<(ExpenseItem, i64)>,
    /// 専従者給与
    pub family_employee_salaries: i64,
}

/// A line of 経費.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpenseItem {
    /// A line the form prints.
    Line(ExpenseLine),
    /// A line of 経費 · その他, named after the account title reported on it.
    Other(AccountTitle),
}

impl IncomeStatement {
    /// 売上(収入)金額, 雑収入 included.
    pub fn sales_total(&self) -> i64 {
        self.revenues.iter().map(|(_, amount)| amount).sum()
    }

    /// 差引金額: 売上(収入)金額 minus 売上原価.
    pub fn gross_profit(&self) -> i64 {
        self.sales_total() - self.purchases
    }

    /// 経費 · 計
    pub fn expenses_total(&self) -> i64 {
        self.expenses.iter().map(|(_, amount)| amount).sum()
    }

    /// 差引金額: the gross profit minus 経費.
    pub fn net_profit(&self) -> i64 {
        self.gross_profit() - self.expenses_total()
    }

    /// 青色申告特別控除前の所得金額: the net profit minus 専従者給与.
    pub fn income(&self) -> i64 {
        self.net_profit() - self.family_employee_salaries
    }
}

/// A 貸借対照表 line's 期首 and 期末 columns, in yen as the form prints it: an
/// asset as debits minus credits, the rest as credits minus debits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Columns {
    pub opening: i64,
    pub closing: i64,
}

impl AddAssign for Columns {
    fn add_assign(&mut self, other: Self) {
        self.opening += other.opening;
        self.closing += other.closing;
    }
}

/// The 貸借対照表.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BalanceSheet {
    /// 資産の部 above 事業主貸: each asset account title with a balance at
    /// either end, depreciated ones included, in the order of the rows.
    pub assets: Vec<(AccountTitle, Columns)>,
    /// 事業主貸, which opens every year at zero.
    pub owner_drawings: Columns,
    /// 負債・資本の部 above 事業主借: each liability account title with a
    /// balance at either end, in the order of the rows.
    pub liabilities: Vec<(AccountTitle, Columns)>,
    /// 事業主借, which opens every year at zero.
    pub owner_contributions: Columns,
    /// 元入金
    pub capital: Columns,
    /// 青色申告特別控除前の所得金額, which has nothing at 期首.
    pub income: Columns,
}

impl BalanceSheet {
    /// 資産の部 · 合計
    pub fn assets_total(&self) -> Columns {
        let mut total = self.owner_drawings;
        for (_, columns) in &self.assets {
            total += *columns;
        }
        total
    }

    /// 負債・資本の部 · 合計
    pub fn liabilities_and_capital_total(&self) -> Columns {
        let mut total = self.owner_contributions;
        for columns in [self.capital, self.income] {
            total += columns;
        }
        for (_, columns) in &self.liabilities {
            total += *columns;
        }
        total
    }
}

/// The 青色申告決算書 (一般用) of a year from its trial balance: `rows`, each
/// beside its account title, in chart order, and its `depreciation` rows.
pub fn blue_return<'a>(
    rows: impl IntoIterator<Item = &'a (AccountTitle, TrialBalanceRow)>,
    depreciation: Vec<Depreciation>,
) -> BlueReturn {
    let mut revenues: BTreeMap<RevenueLine, i64> = BTreeMap::new();
    let mut expenses: BTreeMap<ExpenseLine, i64> = BTreeMap::new();
    let mut other_expenses = Vec::new();
    let mut sheet = BalanceSheet::default();
    for (account_title, row) in rows {
        let (opening, closing) = (row.opening.value(), row.closing.value());
        let debit = Columns { opening, closing };
        let credit = Columns {
            opening: -opening,
            closing: -closing,
        };
        let listed = |columns| (account_title.clone(), columns);
        match account_title {
            AccountTitle::Asset(asset) => match asset.line() {
                AssetLine::OwnerDrawings => sheet.owner_drawings += debit,
                AssetLine::BalanceSheet | AssetLine::Depreciation => {
                    if debit != Columns::default() {
                        sheet.assets.push(listed(debit));
                    }
                }
            },
            AccountTitle::Liability(liability) => match liability.line() {
                LiabilityLine::OwnerContributions => sheet.owner_contributions += credit,
                LiabilityLine::BalanceSheet => {
                    if credit != Columns::default() {
                        sheet.liabilities.push(listed(credit));
                    }
                }
            },
            AccountTitle::Equity(_) => sheet.capital += credit,
            AccountTitle::Revenue(revenue) => {
                *revenues.entry(revenue.line()).or_default() -= closing;
            }
            AccountTitle::Expense(expense) => match expense.line() {
                ExpenseLine::OtherExpenses => {
                    if closing != 0 {
                        other_expenses.push((ExpenseItem::Other(account_title.clone()), closing));
                    }
                }
                line => *expenses.entry(line).or_default() += closing,
            },
        }
    }
    let expense = |line| expenses.get(&line).copied().unwrap_or_default();
    let mut items = Vec::new();
    for &line in ExpenseLine::ALL {
        match line {
            ExpenseLine::Purchases | ExpenseLine::FamilyEmployeeSalary => {}
            ExpenseLine::OtherExpenses => items.append(&mut other_expenses),
            line => items.push((ExpenseItem::Line(line), expense(line))),
        }
    }
    let income_statement = IncomeStatement {
        revenues: RevenueLine::ALL
            .iter()
            .map(|&line| (line, revenues.get(&line).copied().unwrap_or_default()))
            .collect(),
        purchases: expense(ExpenseLine::Purchases),
        expenses: items,
        family_employee_salaries: expense(ExpenseLine::FamilyEmployeeSalary),
    };
    sheet.income = Columns {
        opening: 0,
        closing: income_statement.income(),
    };
    BlueReturn {
        income_statement,
        balance_sheet: sheet,
        depreciation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::standard;
    use crate::money::Balance;

    /// Account title `name`'s trial balance row, opening and closing at the
    /// given balances.
    fn row(name: &str, opening: i64, closing: i64) -> (AccountTitle, TrialBalanceRow) {
        let account_title = standard(name);
        let change = closing - opening;
        let row = TrialBalanceRow {
            account_title_id: account_title.id(),
            opening: Balance::new(opening),
            debit: change.max(0),
            credit: (-change).max(0),
            closing: Balance::new(closing),
        };
        (account_title, row)
    }

    /// A year that opens with 1,000,000 yen of 元入金 in cash and 200,000 yen
    /// of tools on credit, then sells and spends in cash, pays the credit,
    /// draws 100,000 yen, and pays 専従者給与 from the owner's own money.
    fn year() -> BlueReturn {
        blue_return(
            &[
                row("現金", 1_000_000, 1_235_000),
                row("普通預金", 0, 0),
                row("工具器具備品", 200_000, 200_000),
                row("事業主貸", 0, 100_000),
                row("未払金", -200_000, 0),
                row("事業主借", 0, -30_000),
                row("元入金", -1_000_000, -1_000_000),
                row("売上高", 0, -700_000),
                row("雑収入", 0, -100_000),
                row("仕入高", 0, 200_000),
                row("消耗品費", 0, 50_000),
                row("支払手数料", 0, 10_000),
                row("新聞図書費", 0, 0),
                row("雑費", 0, 5_000),
                row("専従者給与", 0, 30_000),
            ],
            Vec::new(),
        )
    }

    #[test]
    fn sums_each_line_of_the_income_statement_down_to_income() {
        let statement = year().income_statement;

        let lines: Vec<_> = statement.expenses.iter().map(|(item, _)| item).collect();
        let fixed = |line| ExpenseItem::Line(line);
        let amounts: Vec<_> = statement
            .expenses
            .iter()
            .filter(|(_, amount)| *amount != 0)
            .cloned()
            .collect();
        assert_eq!(
            statement.revenues,
            [
                (RevenueLine::Sales, 700_000),
                (RevenueLine::HouseholdConsumption, 0),
                (RevenueLine::MiscIncome, 100_000),
            ]
        );
        assert_eq!(lines.len(), 19);
        assert_eq!(lines[0], &fixed(ExpenseLine::TaxesAndDues));
        assert_eq!(lines[16], &fixed(ExpenseLine::BadDebts));
        assert_eq!(
            amounts,
            [
                (fixed(ExpenseLine::Supplies), 50_000),
                (ExpenseItem::Other(standard("支払手数料")), 10_000),
                (fixed(ExpenseLine::MiscExpenses), 5_000),
            ]
        );
        assert_eq!(lines[17..], [&amounts[1].0, &amounts[2].0]);
        assert_eq!(
            [
                statement.sales_total(),
                statement.purchases,
                statement.gross_profit(),
                statement.expenses_total(),
                statement.net_profit(),
                statement.family_employee_salaries,
                statement.income(),
            ],
            [800_000, 200_000, 600_000, 65_000, 535_000, 30_000, 505_000]
        );
    }

    #[test]
    fn lists_the_balance_sheet_by_account_title_and_balances_both_columns() {
        let sheet = year().balance_sheet;

        let columns = |opening, closing| Columns { opening, closing };
        assert_eq!(
            sheet,
            BalanceSheet {
                assets: vec![
                    (standard("現金"), columns(1_000_000, 1_235_000)),
                    (standard("工具器具備品"), columns(200_000, 200_000)),
                ],
                owner_drawings: columns(0, 100_000),
                liabilities: vec![(standard("未払金"), columns(200_000, 0))],
                owner_contributions: columns(0, 30_000),
                capital: columns(1_000_000, 1_000_000),
                income: columns(0, 505_000),
            }
        );
        assert_eq!(sheet.assets_total(), columns(1_200_000, 1_535_000));
        assert_eq!(sheet.liabilities_and_capital_total(), sheet.assets_total());
    }
}
