use domain::account_title::{AccountTitle, PurchaseTaxCategory, SalesTaxCategory, TaxCategory};
use domain::ids::AccountTitleId;
use domain::money::PositiveMonetaryAmount;
use domain::transaction::Side;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxCategoryNotAllowedError {
    pub account_title_id: AccountTitleId,
    pub tax_category: TaxCategory,
}

/// A side booked to `account_title`, with the tax category the client named
/// parsed into the type the account title's category allows, or the account
/// title's default when the client named none. Refuses 免税 on an asset or an
/// expense, and anything but 対象外 on a liability or equity.
pub fn parse_side(
    account_title: &AccountTitle,
    amount: PositiveMonetaryAmount,
    tax_category: Option<TaxCategory>,
) -> Result<Side, TaxCategoryNotAllowedError> {
    let not_allowed = |tax_category| TaxCategoryNotAllowedError {
        account_title_id: account_title.id(),
        tax_category,
    };
    let purchase = |default| match tax_category {
        None => Ok(default),
        Some(TaxCategory::Taxable10) => Ok(PurchaseTaxCategory::Taxable10),
        Some(TaxCategory::Taxable8) => Ok(PurchaseTaxCategory::Taxable8),
        Some(TaxCategory::NonTaxable) => Ok(PurchaseTaxCategory::NonTaxable),
        Some(TaxCategory::OutOfScope) => Ok(PurchaseTaxCategory::OutOfScope),
        Some(t @ TaxCategory::TaxExempt) => Err(not_allowed(t)),
    };
    let out_of_scope = || match tax_category {
        None | Some(TaxCategory::OutOfScope) => Ok(()),
        Some(t) => Err(not_allowed(t)),
    };
    Ok(match account_title {
        AccountTitle::Asset(asset) => Side::Asset {
            account_title_id: asset.id().clone(),
            tax_category: purchase(asset.default_tax_category())?,
            amount,
        },
        AccountTitle::Liability(liability) => {
            out_of_scope()?;
            Side::Liability {
                account_title_id: liability.id().clone(),
                amount,
            }
        }
        AccountTitle::Equity(equity) => {
            out_of_scope()?;
            Side::Equity {
                account_title_id: equity.id().clone(),
                amount,
            }
        }
        AccountTitle::Revenue(revenue) => Side::Revenue {
            account_title_id: revenue.id().clone(),
            tax_category: tax_category
                .map_or(revenue.default_tax_category(), SalesTaxCategory::from),
            amount,
        },
        AccountTitle::Expense(expense) => Side::Expense {
            account_title_id: expense.id().clone(),
            tax_category: purchase(expense.default_tax_category())?,
            amount,
        },
    })
}

#[cfg(test)]
mod tests {
    use domain::money::MonetaryAmount;

    use super::*;
    use crate::fixtures::{account_title, chart};

    fn side(
        account_title: &AccountTitle,
        tax_category: Option<TaxCategory>,
    ) -> Result<Side, TaxCategoryNotAllowedError> {
        let amount = PositiveMonetaryAmount::new(MonetaryAmount::new(1_000).unwrap()).unwrap();
        parse_side(account_title, amount, tax_category)
    }

    #[test]
    fn books_the_side_to_the_account_title() {
        let cash = account_title("現金");
        let side = side(&cash, None).unwrap();
        assert_eq!(side.account_title_id(), cash.id());
        assert_eq!(side.amount().value(), 1_000);
    }

    #[test]
    fn holds_the_account_title_default_when_the_client_names_none() {
        for (name, default) in [
            ("有価証券", TaxCategory::NonTaxable),
            ("売上高", TaxCategory::Taxable10),
            ("租税公課", TaxCategory::OutOfScope),
            ("消耗品費", TaxCategory::Taxable10),
        ] {
            let side = side(&account_title(name), None).unwrap();
            assert_eq!(side.tax_category(), default, "{name}");
        }
    }

    #[test]
    fn allows_tax_exempt_on_revenue_only() {
        for account_title in chart() {
            let side = side(&account_title, Some(TaxCategory::TaxExempt));
            if matches!(account_title, AccountTitle::Revenue(_)) {
                assert_eq!(side.unwrap().tax_category(), TaxCategory::TaxExempt);
            } else {
                assert_eq!(
                    side,
                    Err(TaxCategoryNotAllowedError {
                        account_title_id: account_title.id(),
                        tax_category: TaxCategory::TaxExempt,
                    }),
                    "{}",
                    account_title.name()
                );
            }
        }
    }

    #[test]
    fn holds_every_purchase_tax_category_on_assets_and_expenses() {
        for account_title in [account_title("現金"), account_title("消耗品費")] {
            for tax_category in [
                TaxCategory::Taxable10,
                TaxCategory::Taxable8,
                TaxCategory::NonTaxable,
                TaxCategory::OutOfScope,
            ] {
                let side = side(&account_title, Some(tax_category)).unwrap();
                assert_eq!(side.tax_category(), tax_category);
            }
        }
    }

    #[test]
    fn allows_nothing_but_out_of_scope_on_liabilities_and_equity() {
        for name in ["未払金", "事業主借", "元入金"] {
            let account_title = account_title(name);
            for tax_category in [
                TaxCategory::Taxable10,
                TaxCategory::Taxable8,
                TaxCategory::NonTaxable,
            ] {
                assert_eq!(
                    side(&account_title, Some(tax_category)),
                    Err(TaxCategoryNotAllowedError {
                        account_title_id: account_title.id(),
                        tax_category,
                    })
                );
            }
            for tax_category in [Some(TaxCategory::OutOfScope), None] {
                assert_eq!(
                    side(&account_title, tax_category).unwrap().tax_category(),
                    TaxCategory::OutOfScope
                );
            }
        }
    }
}
