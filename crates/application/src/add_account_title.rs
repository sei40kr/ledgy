use domain::account_title::{
    AccountTitle, Asset, AssetLine, Category, Equity, EquityLine, Expense, ExpenseLine, Liability,
    LiabilityLine, PurchaseTaxCategory, Revenue, RevenueLine, TaxCategory,
};
use domain::ids::{AccountTitleId, TenantId};
use domain::name::Name;
use domain::standard_account_titles::standard_account_titles;

use crate::ports::{AddError, Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// A standard account title or another of the tenant's own that is not
/// deleted already has the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleNameTakenError {
    pub name: Name,
}

/// `line` spells no 青色申告決算書 line the category reports on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineNotAllowedError {
    pub category: Category,
    pub line: String,
}

/// The category does not allow the tax category: 免税 on an asset or an
/// expense, or anything but 対象外 on a liability or equity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTaxCategoryNotAllowedError {
    pub category: Category,
    pub tax_category: TaxCategory,
}

/// An asset, revenue, or expense account title names no default tax
/// category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTaxCategoryMissingError {
    pub category: Category,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountTitleError {
    LineNotAllowed(LineNotAllowedError),
    DefaultTaxCategoryNotAllowed(DefaultTaxCategoryNotAllowedError),
    DefaultTaxCategoryMissing(DefaultTaxCategoryMissingError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddAccountTitleError {
    NotAMember(NotAMemberError),
    Invalid(AccountTitleError),
    NameTaken(AccountTitleNameTakenError),
    Storage(StorageError),
}

/// Adds an account title of the tenant's own, refusing a name a standard
/// account title or another of its own has.
pub async fn add_account_title<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: AccountTitleId,
    name: Name,
    line: &str,
    default_tax_category: Option<TaxCategory>,
) -> Result<AccountTitle, AddAccountTitleError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(AddAccountTitleError::NotAMember)?;
    let account_title = account_title(id, name.clone(), line, default_tax_category)
        .map_err(AddAccountTitleError::Invalid)?;
    let name_taken = || AddAccountTitleError::NameTaken(AccountTitleNameTakenError { name });
    if is_standard_name(account_title.name()) {
        return Err(name_taken());
    }
    let books = ledger
        .open(&access)
        .await
        .map_err(AddAccountTitleError::Storage)?;
    books
        .add_account_title(&account_title)
        .await
        .map_err(|error| match error {
            AddError::NameTaken => name_taken(),
            AddError::Storage(error) => AddAccountTitleError::Storage(error),
        })?;
    Ok(account_title)
}

pub(crate) fn is_standard_name(name: &str) -> bool {
    standard_account_titles()
        .iter()
        .any(|standard| standard.name() == name)
}

/// The account title with ID `id`, reported on the line spelled `line`, if
/// the category the ID carries allows that line and `default_tax_category`.
/// An asset, revenue, or expense must name a default; a liability or equity
/// takes none, so 対象外 is the only one it accepts.
pub fn account_title(
    id: AccountTitleId,
    name: Name,
    line: &str,
    default_tax_category: Option<TaxCategory>,
) -> Result<AccountTitle, AccountTitleError> {
    let category = id.category();
    let not_allowed = |tax_category| {
        AccountTitleError::DefaultTaxCategoryNotAllowed(DefaultTaxCategoryNotAllowedError {
            category,
            tax_category,
        })
    };
    let default = || {
        default_tax_category.ok_or(AccountTitleError::DefaultTaxCategoryMissing(
            DefaultTaxCategoryMissingError { category },
        ))
    };
    let purchase = || match default()? {
        TaxCategory::Taxable10 => Ok(PurchaseTaxCategory::Taxable10),
        TaxCategory::Taxable8 => Ok(PurchaseTaxCategory::Taxable8),
        TaxCategory::NonTaxable => Ok(PurchaseTaxCategory::NonTaxable),
        TaxCategory::OutOfScope => Ok(PurchaseTaxCategory::OutOfScope),
        t @ TaxCategory::TaxExempt => Err(not_allowed(t)),
    };
    let none = || match default_tax_category {
        None | Some(TaxCategory::OutOfScope) => Ok(()),
        Some(t) => Err(not_allowed(t)),
    };
    Ok(match id {
        AccountTitleId::Asset(id) => AccountTitle::Asset(Asset::new(
            id,
            name,
            true,
            line_of(category, line, AssetLine::from_spelling)?,
            purchase()?,
        )),
        AccountTitleId::Liability(id) => {
            let line = line_of(category, line, LiabilityLine::from_spelling)?;
            none()?;
            AccountTitle::Liability(Liability::new(id, name, true, line))
        }
        AccountTitleId::Equity(id) => {
            line_of(category, line, EquityLine::from_spelling)?;
            none()?;
            AccountTitle::Equity(Equity::new(id, name, true))
        }
        AccountTitleId::Revenue(id) => AccountTitle::Revenue(Revenue::new(
            id,
            name,
            true,
            line_of(category, line, RevenueLine::from_spelling)?,
            default()?.into(),
        )),
        AccountTitleId::Expense(id) => AccountTitle::Expense(Expense::new(
            id,
            name,
            true,
            line_of(category, line, ExpenseLine::from_spelling)?,
            purchase()?,
        )),
    })
}

/// The line `line` spells among those `from_spelling` reads.
fn line_of<T>(
    category: Category,
    line: &str,
    from_spelling: fn(&str) -> Option<T>,
) -> Result<T, AccountTitleError> {
    from_spelling(line).ok_or_else(|| {
        AccountTitleError::LineNotAllowed(LineNotAllowedError {
            category,
            line: line.to_owned(),
        })
    })
}

#[cfg(test)]
mod tests {
    use domain::ids::AccountTitleIdSuffix;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_account_titles::list_account_titles;

    fn id(category: Category, suffix: &str) -> AccountTitleId {
        AccountTitleId::new(category, AccountTitleIdSuffix::new(suffix).unwrap())
    }

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    async fn add(
        ledger: &InMemoryLedger,
        tenant_id: &str,
        id: AccountTitleId,
        name: &str,
        line: &str,
        default_tax_category: Option<TaxCategory>,
    ) -> Result<AccountTitle, AddAccountTitleError> {
        add_account_title(
            ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(tenant_id),
            id,
            Name::new(name).unwrap(),
            line,
            default_tax_category,
        )
        .await
    }

    fn _is_send<L: Ledger>(ledger: &L, principal: &Principal, tenant_id: &TenantId) -> impl Send {
        let id = id(Category::Asset, "a");
        add_account_title(ledger, principal, tenant_id, id, name("a"), "x", None)
    }

    #[test]
    fn builds_each_category_with_its_line_and_default() {
        let cases = [
            (
                Category::Asset,
                "depreciation",
                Some(TaxCategory::Taxable10),
                Some(TaxCategory::Taxable10),
            ),
            (Category::Liability, "ownerContributions", None, None),
            (
                Category::Equity,
                "capital",
                Some(TaxCategory::OutOfScope),
                None,
            ),
            (
                Category::Revenue,
                "miscIncome",
                Some(TaxCategory::TaxExempt),
                Some(TaxCategory::TaxExempt),
            ),
            (
                Category::Expense,
                "otherExpenses",
                Some(TaxCategory::NonTaxable),
                Some(TaxCategory::NonTaxable),
            ),
        ];
        for (category, line, given, default) in cases {
            let account_title =
                account_title(id(category, "x"), name("科目"), line, given).unwrap();
            assert_eq!(account_title.category(), category);
            assert_eq!(account_title.line().spelling(), line);
            assert_eq!(
                account_title.default_tax_category(),
                default,
                "{category:?}"
            );
        }
    }

    #[test]
    fn refuses_a_line_of_another_category_or_none_at_all() {
        for (category, line) in [
            (Category::Asset, "sales"),
            (Category::Liability, "capital"),
            (Category::Equity, "balanceSheet"),
            (Category::Expense, "Supplies"),
        ] {
            assert_eq!(
                account_title(
                    id(category, "x"),
                    name("科目"),
                    line,
                    Some(TaxCategory::OutOfScope)
                ),
                Err(AccountTitleError::LineNotAllowed(LineNotAllowedError {
                    category,
                    line: line.to_owned()
                }))
            );
        }
    }

    #[test]
    fn refuses_a_default_tax_category_the_category_does_not_allow() {
        for (category, line, tax_category) in [
            (Category::Asset, "balanceSheet", TaxCategory::TaxExempt),
            (Category::Expense, "supplies", TaxCategory::TaxExempt),
            (Category::Liability, "balanceSheet", TaxCategory::Taxable10),
            (Category::Equity, "capital", TaxCategory::NonTaxable),
        ] {
            assert_eq!(
                account_title(id(category, "x"), name("科目"), line, Some(tax_category)),
                Err(AccountTitleError::DefaultTaxCategoryNotAllowed(
                    DefaultTaxCategoryNotAllowedError {
                        category,
                        tax_category
                    }
                ))
            );
        }
    }

    #[test]
    fn requires_a_default_on_an_asset_a_revenue_and_an_expense() {
        for (category, line) in [
            (Category::Asset, "balanceSheet"),
            (Category::Revenue, "sales"),
            (Category::Expense, "supplies"),
        ] {
            assert_eq!(
                account_title(id(category, "x"), name("科目"), line, None),
                Err(AccountTitleError::DefaultTaxCategoryMissing(
                    DefaultTaxCategoryMissingError { category }
                ))
            );
        }
    }

    #[tokio::test]
    async fn adds_an_account_title_the_tenant_then_lists() {
        let ledger = InMemoryLedger::default();
        let id = id(Category::Expense, "books");

        let added = add(
            &ledger,
            TENANT_A,
            id.clone(),
            "書籍代",
            "otherExpenses",
            Some(TaxCategory::Taxable8),
        )
        .await
        .unwrap();

        assert_eq!(added.id(), id);
        let chart = list_account_titles(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_A))
            .await
            .unwrap();
        assert_eq!(chart.own, [added]);
    }

    #[tokio::test]
    async fn refuses_a_name_a_standard_or_another_own_account_title_has() {
        let ledger = InMemoryLedger::default();
        add(
            &ledger,
            TENANT_A,
            id(Category::Expense, "a"),
            "書籍代",
            "otherExpenses",
            Some(TaxCategory::Taxable8),
        )
        .await
        .unwrap();

        let own = add(
            &ledger,
            TENANT_A,
            id(Category::Asset, "b"),
            "書籍代",
            "balanceSheet",
            Some(TaxCategory::OutOfScope),
        )
        .await;
        let standard = add(
            &ledger,
            TENANT_A,
            id(Category::Asset, "c"),
            "現金",
            "balanceSheet",
            Some(TaxCategory::OutOfScope),
        )
        .await;
        let other_tenant = add(
            &ledger,
            TENANT_B,
            id(Category::Expense, "d"),
            "書籍代",
            "otherExpenses",
            Some(TaxCategory::Taxable8),
        )
        .await;

        let taken = |name: &str| {
            Err(AddAccountTitleError::NameTaken(
                AccountTitleNameTakenError {
                    name: Name::new(name).unwrap(),
                },
            ))
        };
        assert_eq!(own, taken("書籍代"));
        assert_eq!(standard, taken("現金"));
        assert!(other_tenant.is_ok());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = add_account_title(
            &ledger,
            &member_of(&[TENANT_A]),
            &tenant(TENANT_B),
            id(Category::Asset, "a"),
            name("預け金"),
            "balanceSheet",
            Some(TaxCategory::OutOfScope),
        )
        .await;

        assert_eq!(
            result,
            Err(AddAccountTitleError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
