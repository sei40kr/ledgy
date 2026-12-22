use crate::ids::{
    AccountTitleId, AssetAccountTitleId, EquityAccountTitleId, ExpenseAccountTitleId,
    LiabilityAccountTitleId, RevenueAccountTitleId,
};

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

/// The line of the 青色申告決算書 (一般用) a liability is reported on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LiabilityLine {
    /// 貸借対照表, except 事業主借.
    BalanceSheet,
    /// 貸借対照表 · 事業主借
    OwnerContributions,
}

/// The line of the 青色申告決算書 (一般用) a revenue is reported on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RevenueLine {
    /// 売上(収入)金額
    Sales,
    /// 家事消費
    HouseholdConsumption,
    /// 雑収入
    MiscIncome,
}

/// The line of the 青色申告決算書 (一般用) an expense is reported on.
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
    name: String,
    active: bool,
    line: AssetLine,
    default_tax_category: PurchaseTaxCategory,
}

impl Asset {
    pub fn new(
        id: AssetAccountTitleId,
        name: String,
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
        &self.name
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
    name: String,
    active: bool,
    line: LiabilityLine,
}

impl Liability {
    pub fn new(
        id: LiabilityAccountTitleId,
        name: String,
        active: bool,
        line: LiabilityLine,
    ) -> Self {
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
        &self.name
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
    name: String,
    active: bool,
}

impl Equity {
    pub fn new(id: EquityAccountTitleId, name: String, active: bool) -> Self {
        Self { id, name, active }
    }

    pub fn id(&self) -> &EquityAccountTitleId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_active(&self) -> bool {
        self.active
    }
}

/// A revenue account title, with its 青色申告決算書 line and the tax category
/// its sides take when given none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revenue {
    id: RevenueAccountTitleId,
    name: String,
    active: bool,
    line: RevenueLine,
    default_tax_category: SalesTaxCategory,
}

impl Revenue {
    pub fn new(
        id: RevenueAccountTitleId,
        name: String,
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
        &self.name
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
    name: String,
    active: bool,
    line: ExpenseLine,
    default_tax_category: PurchaseTaxCategory,
}

impl Expense {
    pub fn new(
        id: ExpenseAccountTitleId,
        name: String,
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
        &self.name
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
