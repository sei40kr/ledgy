use crate::ids::{
    AccountTitleId, AccountTitleIdSuffix, AssetAccountTitleId, EquityAccountTitleId,
    ExpenseAccountTitleId, LiabilityAccountTitleId, RevenueAccountTitleId,
};
use crate::name::Name;
use crate::spelling::spellings;

/// What an account title records, which its ID's prefix also tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Asset,
    Liability,
    Equity,
    Revenue,
    Expense,
}

spellings!(Category {
    Asset => "asset",
    Liability => "liability",
    Equity => "equity",
    Revenue => "revenue",
    Expense => "expense",
});

/// The line of the 青色申告決算書 (一般用) an asset is reported on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetLine {
    /// 減価償却費の計算, for an asset that is depreciated.
    Depreciation,
    /// 貸借対照表, except 事業主貸.
    BalanceSheet,
    /// 貸借対照表 · 事業主貸
    OwnerDrawings,
}

spellings!(AssetLine {
    Depreciation => "depreciation",
    BalanceSheet => "balanceSheet",
    OwnerDrawings => "ownerDrawings",
});

/// The line of the 青色申告決算書 (一般用) a liability is reported on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LiabilityLine {
    /// 貸借対照表, except 事業主借.
    BalanceSheet,
    /// 貸借対照表 · 事業主借
    OwnerContributions,
}

spellings!(LiabilityLine {
    BalanceSheet => "balanceSheet",
    OwnerContributions => "ownerContributions",
});

/// The line of the 青色申告決算書 (一般用) equity is reported on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EquityLine {
    /// 貸借対照表 · 元入金
    Capital,
}

spellings!(EquityLine {
    Capital => "capital",
});

/// The line of the 青色申告決算書 (一般用) a revenue is reported on, declared
/// in the order the form prints them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RevenueLine {
    /// 売上(収入)金額
    Sales,
    /// 家事消費
    HouseholdConsumption,
    /// 雑収入
    MiscIncome,
}

spellings!(RevenueLine {
    Sales => "sales",
    HouseholdConsumption => "householdConsumption",
    MiscIncome => "miscIncome",
});

/// The line of the 青色申告決算書 (一般用) an expense is reported on, declared
/// in the order the form prints them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ExpenseLine {
    /// 売上原価 · 仕入金額
    Purchases,
    /// 経費 · 租税公課
    TaxesAndDues,
    /// 経費 · 荷造運賃
    PackingAndFreight,
    /// 経費 · 水道光熱費
    Utilities,
    /// 経費 · 旅費交通費
    Travel,
    /// 経費 · 通信費
    Communication,
    /// 経費 · 広告宣伝費
    Advertising,
    /// 経費 · 接待交際費
    Entertainment,
    /// 経費 · 損害保険料
    Insurance,
    /// 経費 · 修繕費
    Repairs,
    /// 経費 · 消耗品費
    Supplies,
    /// 経費 · 減価償却費
    DepreciationExpense,
    /// 経費 · 福利厚生費
    Welfare,
    /// 経費 · 給料賃金
    Wages,
    /// 経費 · 外注工賃
    Outsourcing,
    /// 経費 · 利子割引料
    InterestAndDiscount,
    /// 経費 · 地代家賃
    Rent,
    /// 経費 · 貸倒金
    BadDebts,
    /// 経費 · その他, named after the account title.
    OtherExpenses,
    /// 経費 · 雑費
    MiscExpenses,
    /// 専従者給与
    FamilyEmployeeSalary,
}

spellings!(ExpenseLine {
    Purchases => "purchases",
    TaxesAndDues => "taxesAndDues",
    PackingAndFreight => "packingAndFreight",
    Utilities => "utilities",
    Travel => "travel",
    Communication => "communication",
    Advertising => "advertising",
    Entertainment => "entertainment",
    Insurance => "insurance",
    Repairs => "repairs",
    Supplies => "supplies",
    DepreciationExpense => "depreciationExpense",
    Welfare => "welfare",
    Wages => "wages",
    Outsourcing => "outsourcing",
    InterestAndDiscount => "interestAndDiscount",
    Rent => "rent",
    BadDebts => "badDebts",
    OtherExpenses => "otherExpenses",
    MiscExpenses => "miscExpenses",
    FamilyEmployeeSalary => "familyEmployeeSalary",
});

/// The line of the 青色申告決算書 (一般用) an account title is reported on,
/// one its category allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Line {
    Asset(AssetLine),
    Liability(LiabilityLine),
    Equity(EquityLine),
    Revenue(RevenueLine),
    Expense(ExpenseLine),
}

impl Line {
    pub fn spelling(self) -> &'static str {
        match self {
            Self::Asset(line) => line.spelling(),
            Self::Liability(line) => line.spelling(),
            Self::Equity(line) => line.spelling(),
            Self::Revenue(line) => line.spelling(),
            Self::Expense(line) => line.spelling(),
        }
    }
}

/// A consumption tax category (消費税区分): the nature and the rate only.
/// Whether it is a sale or a purchase follows from the account title's
/// category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TaxCategory {
    /// 課税 10%
    Taxable10,
    /// 課税 8% (軽減税率)
    Taxable8,
    /// 非課税
    NonTaxable,
    /// 免税, an export sale.
    TaxExempt,
    /// 対象外 (不課税)
    OutOfScope,
}

spellings!(TaxCategory {
    Taxable10 => "taxable10",
    Taxable8 => "taxable8",
    NonTaxable => "nonTaxable",
    TaxExempt => "taxExempt",
    OutOfScope => "outOfScope",
});

/// A tax category on a purchase, which is never 免税.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PurchaseTaxCategory {
    /// 課税 10%
    Taxable10,
    /// 課税 8% (軽減税率)
    Taxable8,
    /// 非課税
    NonTaxable,
    /// 対象外 (不課税)
    OutOfScope,
}

/// A tax category on a sale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SalesTaxCategory {
    /// 課税 10%
    Taxable10,
    /// 課税 8% (軽減税率)
    Taxable8,
    /// 非課税
    NonTaxable,
    /// 免税, an export sale.
    TaxExempt,
    /// 対象外 (不課税)
    OutOfScope,
}

impl From<PurchaseTaxCategory> for TaxCategory {
    fn from(tax_category: PurchaseTaxCategory) -> Self {
        match tax_category {
            PurchaseTaxCategory::Taxable10 => Self::Taxable10,
            PurchaseTaxCategory::Taxable8 => Self::Taxable8,
            PurchaseTaxCategory::NonTaxable => Self::NonTaxable,
            PurchaseTaxCategory::OutOfScope => Self::OutOfScope,
        }
    }
}

impl From<TaxCategory> for SalesTaxCategory {
    fn from(tax_category: TaxCategory) -> Self {
        match tax_category {
            TaxCategory::Taxable10 => Self::Taxable10,
            TaxCategory::Taxable8 => Self::Taxable8,
            TaxCategory::NonTaxable => Self::NonTaxable,
            TaxCategory::TaxExempt => Self::TaxExempt,
            TaxCategory::OutOfScope => Self::OutOfScope,
        }
    }
}

impl From<SalesTaxCategory> for TaxCategory {
    fn from(tax_category: SalesTaxCategory) -> Self {
        match tax_category {
            SalesTaxCategory::Taxable10 => Self::Taxable10,
            SalesTaxCategory::Taxable8 => Self::Taxable8,
            SalesTaxCategory::NonTaxable => Self::NonTaxable,
            SalesTaxCategory::TaxExempt => Self::TaxExempt,
            SalesTaxCategory::OutOfScope => Self::OutOfScope,
        }
    }
}

/// An asset account title, with its 青色申告決算書 line and the tax category
/// its sides take when given none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    id: AssetAccountTitleId,
    name: Name,
    active: bool,
    line: AssetLine,
    default_tax_category: PurchaseTaxCategory,
}

impl Asset {
    pub fn new(
        id: AssetAccountTitleId,
        name: Name,
        active: bool,
        line: AssetLine,
        default_tax_category: PurchaseTaxCategory,
    ) -> Self {
        Self {
            id,
            name,
            active,
            line,
            default_tax_category,
        }
    }

    pub fn id(&self) -> &AssetAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn line(&self) -> AssetLine {
        self.line
    }

    pub fn default_tax_category(&self) -> PurchaseTaxCategory {
        self.default_tax_category
    }
}

/// A liability account title, with its 青色申告決算書 line. Its sides carry
/// nothing but 対象外.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Liability {
    id: LiabilityAccountTitleId,
    name: Name,
    active: bool,
    line: LiabilityLine,
}

impl Liability {
    pub fn new(id: LiabilityAccountTitleId, name: Name, active: bool, line: LiabilityLine) -> Self {
        Self {
            id,
            name,
            active,
            line,
        }
    }

    pub fn id(&self) -> &LiabilityAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn line(&self) -> LiabilityLine {
        self.line
    }
}

/// 元入金, reported on 貸借対照表 · 元入金. Its sides carry nothing but 対象外.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Equity {
    id: EquityAccountTitleId,
    name: Name,
    active: bool,
}

impl Equity {
    pub fn new(id: EquityAccountTitleId, name: Name, active: bool) -> Self {
        Self { id, name, active }
    }

    pub fn id(&self) -> &EquityAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn line(&self) -> EquityLine {
        EquityLine::Capital
    }
}

/// A revenue account title, with its 青色申告決算書 line and the tax category
/// its sides take when given none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revenue {
    id: RevenueAccountTitleId,
    name: Name,
    active: bool,
    line: RevenueLine,
    default_tax_category: SalesTaxCategory,
}

impl Revenue {
    pub fn new(
        id: RevenueAccountTitleId,
        name: Name,
        active: bool,
        line: RevenueLine,
        default_tax_category: SalesTaxCategory,
    ) -> Self {
        Self {
            id,
            name,
            active,
            line,
            default_tax_category,
        }
    }

    pub fn id(&self) -> &RevenueAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn line(&self) -> RevenueLine {
        self.line
    }

    pub fn default_tax_category(&self) -> SalesTaxCategory {
        self.default_tax_category
    }
}

/// An expense account title, with its 青色申告決算書 line and the tax category
/// its sides take when given none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expense {
    id: ExpenseAccountTitleId,
    name: Name,
    active: bool,
    line: ExpenseLine,
    default_tax_category: PurchaseTaxCategory,
}

impl Expense {
    pub fn new(
        id: ExpenseAccountTitleId,
        name: Name,
        active: bool,
        line: ExpenseLine,
        default_tax_category: PurchaseTaxCategory,
    ) -> Self {
        Self {
            id,
            name,
            active,
            line,
            default_tax_category,
        }
    }

    pub fn id(&self) -> &ExpenseAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn line(&self) -> ExpenseLine {
        self.line
    }

    pub fn default_tax_category(&self) -> PurchaseTaxCategory {
        self.default_tax_category
    }
}

/// A named category a line's side is booked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountTitle {
    Asset(Asset),
    Liability(Liability),
    Equity(Equity),
    Revenue(Revenue),
    Expense(Expense),
}

impl AccountTitle {
    pub fn id(&self) -> AccountTitleId {
        match self {
            Self::Asset(asset) => AccountTitleId::Asset(asset.id().clone()),
            Self::Liability(liability) => AccountTitleId::Liability(liability.id().clone()),
            Self::Equity(equity) => AccountTitleId::Equity(equity.id().clone()),
            Self::Revenue(revenue) => AccountTitleId::Revenue(revenue.id().clone()),
            Self::Expense(expense) => AccountTitleId::Expense(expense.id().clone()),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Asset(asset) => asset.name(),
            Self::Liability(liability) => liability.name(),
            Self::Equity(equity) => equity.name(),
            Self::Revenue(revenue) => revenue.name(),
            Self::Expense(expense) => expense.name(),
        }
    }

    pub fn is_active(&self) -> bool {
        match self {
            Self::Asset(asset) => asset.is_active(),
            Self::Liability(liability) => liability.is_active(),
            Self::Equity(equity) => equity.is_active(),
            Self::Revenue(revenue) => revenue.is_active(),
            Self::Expense(expense) => expense.is_active(),
        }
    }
}

impl AccountTitle {
    pub fn category(&self) -> Category {
        self.id().category()
    }

    pub fn line(&self) -> Line {
        match self {
            Self::Asset(asset) => Line::Asset(asset.line()),
            Self::Liability(liability) => Line::Liability(liability.line()),
            Self::Equity(equity) => Line::Equity(equity.line()),
            Self::Revenue(revenue) => Line::Revenue(revenue.line()),
            Self::Expense(expense) => Line::Expense(expense.line()),
        }
    }

    /// The tax category a side takes when given none. A liability or equity
    /// has none, since its sides carry nothing but 対象外.
    pub fn default_tax_category(&self) -> Option<TaxCategory> {
        match self {
            Self::Asset(asset) => Some(asset.default_tax_category().into()),
            Self::Revenue(revenue) => Some(revenue.default_tax_category().into()),
            Self::Expense(expense) => Some(expense.default_tax_category().into()),
            Self::Liability(_) | Self::Equity(_) => None,
        }
    }

    pub fn renamed(self, name: Name) -> Self {
        match self {
            Self::Asset(asset) => Self::Asset(Asset { name, ..asset }),
            Self::Liability(liability) => Self::Liability(Liability { name, ..liability }),
            Self::Equity(equity) => Self::Equity(Equity { name, ..equity }),
            Self::Revenue(revenue) => Self::Revenue(Revenue { name, ..revenue }),
            Self::Expense(expense) => Self::Expense(Expense { name, ..expense }),
        }
    }
}

impl AccountTitleId {
    pub fn new(category: Category, suffix: AccountTitleIdSuffix) -> Self {
        match category {
            Category::Asset => Self::Asset(AssetAccountTitleId::new(suffix)),
            Category::Liability => Self::Liability(LiabilityAccountTitleId::new(suffix)),
            Category::Equity => Self::Equity(EquityAccountTitleId::new(suffix)),
            Category::Revenue => Self::Revenue(RevenueAccountTitleId::new(suffix)),
            Category::Expense => Self::Expense(ExpenseAccountTitleId::new(suffix)),
        }
    }

    pub fn category(&self) -> Category {
        match self {
            Self::Asset(_) => Category::Asset,
            Self::Liability(_) => Category::Liability,
            Self::Equity(_) => Category::Equity,
            Self::Revenue(_) => Category::Revenue,
            Self::Expense(_) => Category::Expense,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spellings<T: Copy>(all: &[T], spelling: impl Fn(T) -> &'static str) -> Vec<&'static str> {
        all.iter().map(|&variant| spelling(variant)).collect()
    }

    #[test]
    fn spells_every_category_line_and_tax_category() {
        assert_eq!(
            spellings(Category::ALL, Category::spelling),
            ["asset", "liability", "equity", "revenue", "expense"]
        );
        assert_eq!(
            spellings(AssetLine::ALL, AssetLine::spelling),
            ["depreciation", "balanceSheet", "ownerDrawings"]
        );
        assert_eq!(
            spellings(LiabilityLine::ALL, LiabilityLine::spelling),
            ["balanceSheet", "ownerContributions"]
        );
        assert_eq!(
            spellings(EquityLine::ALL, EquityLine::spelling),
            ["capital"]
        );
        assert_eq!(
            spellings(RevenueLine::ALL, RevenueLine::spelling),
            ["sales", "householdConsumption", "miscIncome"]
        );
        assert_eq!(
            spellings(ExpenseLine::ALL, ExpenseLine::spelling),
            [
                "purchases",
                "taxesAndDues",
                "packingAndFreight",
                "utilities",
                "travel",
                "communication",
                "advertising",
                "entertainment",
                "insurance",
                "repairs",
                "supplies",
                "depreciationExpense",
                "welfare",
                "wages",
                "outsourcing",
                "interestAndDiscount",
                "rent",
                "badDebts",
                "otherExpenses",
                "miscExpenses",
                "familyEmployeeSalary",
            ]
        );
        assert_eq!(
            spellings(TaxCategory::ALL, TaxCategory::spelling),
            [
                "taxable10",
                "taxable8",
                "nonTaxable",
                "taxExempt",
                "outOfScope"
            ]
        );
    }

    #[test]
    fn reads_the_category_from_the_id_and_keeps_all_but_the_name_on_rename() {
        let suffix = AccountTitleIdSuffix::new("x").unwrap();
        let id = AccountTitleId::new(Category::Expense, suffix.clone());
        let expense = AccountTitle::Expense(Expense::new(
            ExpenseAccountTitleId::new(suffix),
            Name::new("書籍代").unwrap(),
            true,
            ExpenseLine::OtherExpenses,
            PurchaseTaxCategory::Taxable8,
        ));

        let renamed = expense.clone().renamed(Name::new("新聞図書費2").unwrap());

        assert_eq!(id.to_string(), "expense_x");
        assert_eq!(renamed.id(), id);
        assert_eq!(renamed.category(), Category::Expense);
        assert_eq!(renamed.name(), "新聞図書費2");
        assert_eq!(renamed.line(), expense.line());
        assert_eq!(renamed.default_tax_category(), Some(TaxCategory::Taxable8));
    }
}
