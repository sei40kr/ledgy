//! The standard chart of accounts a tenant's books start with: the account
//! titles of the 青色申告決算書 (一般用), in chart order.

use crate::account_title::PurchaseTaxCategory::*;
use crate::account_title::{
    AccountTitle, Asset, AssetLine, Equity, Expense, ExpenseLine, Liability, LiabilityLine,
    PurchaseTaxCategory, Revenue, RevenueLine, SalesTaxCategory,
};
use crate::ids::{
    AccountTitleIdSuffix, AssetAccountTitleId, EquityAccountTitleId, ExpenseAccountTitleId,
    LiabilityAccountTitleId, RevenueAccountTitleId,
};

/// The standard chart of accounts, every account title active and identified
/// by its category and what `suffix` returns for its name.
pub fn standard_account_titles(
    mut suffix: impl FnMut(&str) -> AccountTitleIdSuffix,
) -> Vec<AccountTitle> {
    let mut named = |name: &str| (suffix(name), name.to_owned());
    vec![
        asset(named("現金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("小口現金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("当座預金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("普通預金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("定期預金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("受取手形"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("売掛金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("有価証券"), AssetLine::BalanceSheet, NonTaxable),
        asset(named("商品"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("前払金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("貸付金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("建物"), AssetLine::Depreciation, Taxable10),
        asset(named("建物附属設備"), AssetLine::Depreciation, Taxable10),
        asset(named("機械装置"), AssetLine::Depreciation, Taxable10),
        asset(named("車両運搬具"), AssetLine::Depreciation, Taxable10),
        asset(named("工具器具備品"), AssetLine::Depreciation, Taxable10),
        asset(named("土地"), AssetLine::BalanceSheet, NonTaxable),
        asset(named("敷金・保証金"), AssetLine::BalanceSheet, OutOfScope),
        asset(named("事業主貸"), AssetLine::OwnerDrawings, OutOfScope),
        liability(named("支払手形"), LiabilityLine::BalanceSheet),
        liability(named("買掛金"), LiabilityLine::BalanceSheet),
        liability(named("借入金"), LiabilityLine::BalanceSheet),
        liability(named("未払金"), LiabilityLine::BalanceSheet),
        liability(named("前受金"), LiabilityLine::BalanceSheet),
        liability(named("預り金"), LiabilityLine::BalanceSheet),
        liability(named("未払費用"), LiabilityLine::BalanceSheet),
        liability(named("未払消費税等"), LiabilityLine::BalanceSheet),
        liability(named("事業主借"), LiabilityLine::OwnerContributions),
        equity(named("元入金")),
        revenue(
            named("売上高"),
            RevenueLine::Sales,
            SalesTaxCategory::Taxable10,
        ),
        revenue(
            named("家事消費等"),
            RevenueLine::HouseholdConsumption,
            SalesTaxCategory::Taxable10,
        ),
        revenue(
            named("雑収入"),
            RevenueLine::MiscIncome,
            SalesTaxCategory::Taxable10,
        ),
        expense(named("仕入高"), ExpenseLine::Purchases, Taxable10),
        expense(named("租税公課"), ExpenseLine::TaxesAndDues, OutOfScope),
        expense(named("荷造運賃"), ExpenseLine::PackingAndFreight, Taxable10),
        expense(named("水道光熱費"), ExpenseLine::Utilities, Taxable10),
        expense(named("旅費交通費"), ExpenseLine::Travel, Taxable10),
        expense(named("通信費"), ExpenseLine::Communication, Taxable10),
        expense(named("広告宣伝費"), ExpenseLine::Advertising, Taxable10),
        expense(named("接待交際費"), ExpenseLine::Entertainment, Taxable10),
        expense(named("損害保険料"), ExpenseLine::Insurance, NonTaxable),
        expense(named("修繕費"), ExpenseLine::Repairs, Taxable10),
        expense(named("消耗品費"), ExpenseLine::Supplies, Taxable10),
        expense(
            named("減価償却費"),
            ExpenseLine::DepreciationExpense,
            OutOfScope,
        ),
        expense(named("福利厚生費"), ExpenseLine::Welfare, Taxable10),
        expense(named("給料賃金"), ExpenseLine::Wages, OutOfScope),
        expense(named("外注工賃"), ExpenseLine::Outsourcing, Taxable10),
        expense(
            named("利子割引料"),
            ExpenseLine::InterestAndDiscount,
            NonTaxable,
        ),
        expense(named("地代家賃"), ExpenseLine::Rent, Taxable10),
        expense(named("貸倒金"), ExpenseLine::BadDebts, OutOfScope),
        expense(named("支払手数料"), ExpenseLine::OtherExpenses, Taxable10),
        expense(named("車両費"), ExpenseLine::OtherExpenses, Taxable10),
        expense(named("新聞図書費"), ExpenseLine::OtherExpenses, Taxable10),
        expense(named("会議費"), ExpenseLine::OtherExpenses, Taxable10),
        expense(
            named("専従者給与"),
            ExpenseLine::FamilyEmployeeSalary,
            OutOfScope,
        ),
        expense(named("雑費"), ExpenseLine::MiscExpenses, Taxable10),
    ]
}

type Named = (AccountTitleIdSuffix, String);

fn asset(
    (suffix, name): Named,
    line: AssetLine,
    default_tax_category: PurchaseTaxCategory,
) -> AccountTitle {
    let id = AssetAccountTitleId::new(suffix);
    AccountTitle::Asset(Asset::new(id, name, true, line, default_tax_category))
}

fn liability((suffix, name): Named, line: LiabilityLine) -> AccountTitle {
    let id = LiabilityAccountTitleId::new(suffix);
    AccountTitle::Liability(Liability::new(id, name, true, line))
}

fn equity((suffix, name): Named) -> AccountTitle {
    AccountTitle::Equity(Equity::new(EquityAccountTitleId::new(suffix), name, true))
}

fn revenue(
    (suffix, name): Named,
    line: RevenueLine,
    default_tax_category: SalesTaxCategory,
) -> AccountTitle {
    let id = RevenueAccountTitleId::new(suffix);
    AccountTitle::Revenue(Revenue::new(id, name, true, line, default_tax_category))
}

fn expense(
    (suffix, name): Named,
    line: ExpenseLine,
    default_tax_category: PurchaseTaxCategory,
) -> AccountTitle {
    let id = ExpenseAccountTitleId::new(suffix);
    AccountTitle::Expense(Expense::new(id, name, true, line, default_tax_category))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::account_title::TaxCategory;
    use crate::ids::AccountTitleId;

    fn chart() -> Vec<AccountTitle> {
        standard_account_titles(|name| AccountTitleIdSuffix::new(format!("id-{name}")).unwrap())
    }

    fn find(name: &str) -> AccountTitle {
        chart().into_iter().find(|t| t.name() == name).unwrap()
    }

    #[test]
    fn builds_every_standard_account_title_active_with_the_suffix_given_for_its_name() {
        for account_title in chart() {
            let suffix = format!("_id-{}", account_title.name());
            assert!(account_title.id().to_string().ends_with(&suffix));
            assert!(account_title.is_active());
        }
        assert_eq!(
            find("現金").id(),
            "asset_id-現金".parse::<AccountTitleId>().unwrap()
        );
    }

    #[test]
    fn names_each_standard_account_title_once() {
        let chart = chart();
        let names: BTreeSet<_> = chart.iter().map(AccountTitle::name).collect();
        assert_eq!(names.len(), chart.len());
    }

    #[test]
    fn reports_the_owner_accounts_on_their_own_lines() {
        assert!(matches!(
            find("事業主貸"),
            AccountTitle::Asset(t) if t.line() == AssetLine::OwnerDrawings
        ));
        assert!(matches!(
            find("事業主借"),
            AccountTitle::Liability(t) if t.line() == LiabilityLine::OwnerContributions
        ));
        assert!(matches!(find("元入金"), AccountTitle::Equity(_)));
    }

    #[test]
    fn covers_every_category() {
        let chart = chart();
        let has = |is: fn(&AccountTitle) -> bool| chart.iter().any(is);
        assert!(has(|t| matches!(t, AccountTitle::Asset(_))));
        assert!(has(|t| matches!(t, AccountTitle::Liability(_))));
        assert!(has(|t| matches!(t, AccountTitle::Equity(_))));
        assert!(has(|t| matches!(t, AccountTitle::Revenue(_))));
        assert!(has(|t| matches!(t, AccountTitle::Expense(_))));
    }

    #[test]
    fn defaults_each_asset_revenue_and_expense_to_its_usual_tax_category() {
        let expected: [(TaxCategory, &[&str]); 7] = [
            (
                TaxCategory::OutOfScope,
                &[
                    "現金",
                    "小口現金",
                    "当座預金",
                    "普通預金",
                    "定期預金",
                    "受取手形",
                    "売掛金",
                    "商品",
                    "前払金",
                    "貸付金",
                    "敷金・保証金",
                    "事業主貸",
                ],
            ),
            (TaxCategory::NonTaxable, &["有価証券", "土地"]),
            (
                TaxCategory::Taxable10,
                &[
                    "建物",
                    "建物附属設備",
                    "機械装置",
                    "車両運搬具",
                    "工具器具備品",
                ],
            ),
            (TaxCategory::Taxable10, &["売上高", "家事消費等", "雑収入"]),
            (
                TaxCategory::Taxable10,
                &[
                    "仕入高",
                    "荷造運賃",
                    "水道光熱費",
                    "旅費交通費",
                    "通信費",
                    "広告宣伝費",
                    "接待交際費",
                    "修繕費",
                    "消耗品費",
                    "福利厚生費",
                    "外注工賃",
                    "地代家賃",
                    "支払手数料",
                    "車両費",
                    "新聞図書費",
                    "会議費",
                    "雑費",
                ],
            ),
            (
                TaxCategory::OutOfScope,
                &["租税公課", "減価償却費", "給料賃金", "専従者給与", "貸倒金"],
            ),
            (TaxCategory::NonTaxable, &["損害保険料", "利子割引料"]),
        ];
        let expected: BTreeMap<&str, TaxCategory> = expected
            .into_iter()
            .flat_map(|(tax_category, names)| names.iter().map(move |&name| (name, tax_category)))
            .collect();
        let chart = chart();
        let defaults: BTreeMap<&str, TaxCategory> = chart
            .iter()
            .filter_map(|account_title| match account_title {
                AccountTitle::Asset(t) => Some((t.name(), t.default_tax_category().into())),
                AccountTitle::Revenue(t) => Some((t.name(), t.default_tax_category().into())),
                AccountTitle::Expense(t) => Some((t.name(), t.default_tax_category().into())),
                AccountTitle::Liability(_) | AccountTitle::Equity(_) => None,
            })
            .collect();
        assert_eq!(defaults, expected);
    }
}
