//! The standard chart of accounts every tenant shares: the account titles of
//! the 青色申告決算書 (一般用), in chart order. It lives in code and is never
//! stored. A tenant's own account titles are stored in its books beside it.
//!
//! The list only grows. Every tenant's transactions, closed years included,
//! refer to its entries, so an entry is never removed, and its ID, category,
//! and line never change.

use crate::account_title::PurchaseTaxCategory::*;
use crate::account_title::{
    AccountTitle, Asset, AssetLine, Equity, Expense, ExpenseLine, Liability, LiabilityLine,
    PurchaseTaxCategory, Revenue, RevenueLine, SalesTaxCategory,
};
use crate::ids::{
    AccountTitleIdSuffix, AssetAccountTitleId, EquityAccountTitleId, ExpenseAccountTitleId,
    LiabilityAccountTitleId, RevenueAccountTitleId,
};
use crate::name::Name;

const OWNER_DRAWINGS: &str = "owner_drawings";
const DEPRECIATION: &str = "depreciation";

pub(crate) fn owner_drawings_id() -> AssetAccountTitleId {
    AssetAccountTitleId::new(AccountTitleIdSuffix::from_static(OWNER_DRAWINGS))
}

pub(crate) fn depreciation_expense_id() -> ExpenseAccountTitleId {
    ExpenseAccountTitleId::new(AccountTitleIdSuffix::from_static(DEPRECIATION))
}

/// The standard chart of accounts, every account title active.
pub fn standard_account_titles() -> Vec<AccountTitle> {
    vec![
        asset("cash", "現金", AssetLine::BalanceSheet, OutOfScope),
        asset(
            "petty_cash",
            "小口現金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "checking_deposit",
            "当座預金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "ordinary_deposit",
            "普通預金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "time_deposit",
            "定期預金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "notes_receivable",
            "受取手形",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "accounts_receivable",
            "売掛金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "securities",
            "有価証券",
            AssetLine::BalanceSheet,
            NonTaxable,
        ),
        asset("merchandise", "商品", AssetLine::BalanceSheet, OutOfScope),
        asset(
            "advance_payments",
            "前払金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            "loans_receivable",
            "貸付金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset("buildings", "建物", AssetLine::Depreciation, Taxable10),
        asset(
            "building_improvements",
            "建物附属設備",
            AssetLine::Depreciation,
            Taxable10,
        ),
        asset("machinery", "機械装置", AssetLine::Depreciation, Taxable10),
        asset("vehicles", "車両運搬具", AssetLine::Depreciation, Taxable10),
        asset(
            "tools_and_equipment",
            "工具器具備品",
            AssetLine::Depreciation,
            Taxable10,
        ),
        asset("land", "土地", AssetLine::BalanceSheet, NonTaxable),
        asset(
            "security_deposits",
            "敷金・保証金",
            AssetLine::BalanceSheet,
            OutOfScope,
        ),
        asset(
            OWNER_DRAWINGS,
            "事業主貸",
            AssetLine::OwnerDrawings,
            OutOfScope,
        ),
        liability("notes_payable", "支払手形", LiabilityLine::BalanceSheet),
        liability("accounts_payable", "買掛金", LiabilityLine::BalanceSheet),
        liability("borrowings", "借入金", LiabilityLine::BalanceSheet),
        liability("other_payables", "未払金", LiabilityLine::BalanceSheet),
        liability("advances_received", "前受金", LiabilityLine::BalanceSheet),
        liability("deposits_received", "預り金", LiabilityLine::BalanceSheet),
        liability("accrued_expenses", "未払費用", LiabilityLine::BalanceSheet),
        liability(
            "consumption_tax_payable",
            "未払消費税等",
            LiabilityLine::BalanceSheet,
        ),
        liability(
            "owner_contributions",
            "事業主借",
            LiabilityLine::OwnerContributions,
        ),
        equity("capital", "元入金"),
        revenue(
            "sales",
            "売上高",
            RevenueLine::Sales,
            SalesTaxCategory::Taxable10,
        ),
        revenue(
            "household_consumption",
            "家事消費等",
            RevenueLine::HouseholdConsumption,
            SalesTaxCategory::Taxable10,
        ),
        revenue(
            "misc_income",
            "雑収入",
            RevenueLine::MiscIncome,
            SalesTaxCategory::Taxable10,
        ),
        expense("purchases", "仕入高", ExpenseLine::Purchases, Taxable10),
        expense(
            "taxes_and_dues",
            "租税公課",
            ExpenseLine::TaxesAndDues,
            OutOfScope,
        ),
        expense(
            "packing_and_freight",
            "荷造運賃",
            ExpenseLine::PackingAndFreight,
            Taxable10,
        ),
        expense("utilities", "水道光熱費", ExpenseLine::Utilities, Taxable10),
        expense("travel", "旅費交通費", ExpenseLine::Travel, Taxable10),
        expense(
            "communication",
            "通信費",
            ExpenseLine::Communication,
            Taxable10,
        ),
        expense(
            "advertising",
            "広告宣伝費",
            ExpenseLine::Advertising,
            Taxable10,
        ),
        expense(
            "entertainment",
            "接待交際費",
            ExpenseLine::Entertainment,
            Taxable10,
        ),
        expense(
            "insurance",
            "損害保険料",
            ExpenseLine::Insurance,
            NonTaxable,
        ),
        expense("repairs", "修繕費", ExpenseLine::Repairs, Taxable10),
        expense("supplies", "消耗品費", ExpenseLine::Supplies, Taxable10),
        expense(
            DEPRECIATION,
            "減価償却費",
            ExpenseLine::DepreciationExpense,
            OutOfScope,
        ),
        expense("welfare", "福利厚生費", ExpenseLine::Welfare, Taxable10),
        expense("wages", "給料賃金", ExpenseLine::Wages, OutOfScope),
        expense(
            "outsourcing",
            "外注工賃",
            ExpenseLine::Outsourcing,
            Taxable10,
        ),
        expense(
            "interest_and_discounts",
            "利子割引料",
            ExpenseLine::InterestAndDiscount,
            NonTaxable,
        ),
        expense("rent", "地代家賃", ExpenseLine::Rent, Taxable10),
        expense("bad_debts", "貸倒金", ExpenseLine::BadDebts, OutOfScope),
        expense("fees", "支払手数料", ExpenseLine::OtherExpenses, Taxable10),
        expense(
            "vehicle_expenses",
            "車両費",
            ExpenseLine::OtherExpenses,
            Taxable10,
        ),
        expense(
            "books_and_subscriptions",
            "新聞図書費",
            ExpenseLine::OtherExpenses,
            Taxable10,
        ),
        expense("meetings", "会議費", ExpenseLine::OtherExpenses, Taxable10),
        expense(
            "family_employee_salaries",
            "専従者給与",
            ExpenseLine::FamilyEmployeeSalary,
            OutOfScope,
        ),
        expense(
            "misc_expenses",
            "雑費",
            ExpenseLine::MiscExpenses,
            Taxable10,
        ),
    ]
}

fn asset(
    suffix: &'static str,
    name: &'static str,
    line: AssetLine,
    default_tax_category: PurchaseTaxCategory,
) -> AccountTitle {
    let id = AssetAccountTitleId::new(AccountTitleIdSuffix::from_static(suffix));
    AccountTitle::Asset(Asset::new(
        id,
        Name::from_static(name),
        true,
        line,
        default_tax_category,
    ))
}

fn liability(suffix: &'static str, name: &'static str, line: LiabilityLine) -> AccountTitle {
    let id = LiabilityAccountTitleId::new(AccountTitleIdSuffix::from_static(suffix));
    AccountTitle::Liability(Liability::new(id, Name::from_static(name), true, line))
}

fn equity(suffix: &'static str, name: &'static str) -> AccountTitle {
    let id = EquityAccountTitleId::new(AccountTitleIdSuffix::from_static(suffix));
    AccountTitle::Equity(Equity::new(id, Name::from_static(name), true))
}

fn revenue(
    suffix: &'static str,
    name: &'static str,
    line: RevenueLine,
    default_tax_category: SalesTaxCategory,
) -> AccountTitle {
    let id = RevenueAccountTitleId::new(AccountTitleIdSuffix::from_static(suffix));
    AccountTitle::Revenue(Revenue::new(
        id,
        Name::from_static(name),
        true,
        line,
        default_tax_category,
    ))
}

fn expense(
    suffix: &'static str,
    name: &'static str,
    line: ExpenseLine,
    default_tax_category: PurchaseTaxCategory,
) -> AccountTitle {
    let id = ExpenseAccountTitleId::new(AccountTitleIdSuffix::from_static(suffix));
    AccountTitle::Expense(Expense::new(
        id,
        Name::from_static(name),
        true,
        line,
        default_tax_category,
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn identifies_and_names_each_standard_account_title_once() {
        let chart = standard_account_titles();
        let ids: BTreeSet<_> = chart.iter().map(AccountTitle::id).collect();
        let names: BTreeSet<_> = chart.iter().map(AccountTitle::name).collect();
        assert_eq!(ids.len(), chart.len());
        assert_eq!(names.len(), chart.len());
    }
}
