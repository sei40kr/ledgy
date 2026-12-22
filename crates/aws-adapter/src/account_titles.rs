//! A tenant's own account title: an item of [`own::ACCOUNT_TITLES`] keyed by
//! its full ID, such as `AT#expense_<uuid>`, that adds `line` and, on an
//! asset, a revenue, or an expense, `default_tax_category`. The category is
//! the ID's prefix.

use application::add_account_title::account_title;
use application::ports::StorageError;
use domain::account_title::{AccountTitle, TaxCategory};
use domain::ids::AccountTitleId;
use domain::name::Name;

use crate::item::{Item, malformed, s, string};
use crate::own::{self, ACCOUNT_TITLES};

/// The attributes an account title adds to its item.
pub(crate) fn attributes(account_title: &AccountTitle) -> Item {
    let mut item = Item::from([("line".to_owned(), s(account_title.line().spelling()))]);
    if let Some(tax_category) = account_title.default_tax_category() {
        item.insert(
            "default_tax_category".to_owned(),
            s(tax_category.spelling()),
        );
    }
    item
}

pub(crate) fn parse(item: &Item) -> Result<AccountTitle, StorageError> {
    let id: AccountTitleId = own::id(&ACCOUNT_TITLES, item)?
        .parse()
        .map_err(|_| malformed(item, "the sort key holds no account title ID"))?;
    let name = Name::new(string(item, "name")?).map_err(|_| malformed(item, "invalid name"))?;
    let default_tax_category = match item.get("default_tax_category") {
        None => None,
        Some(_) => Some(
            TaxCategory::from_spelling(string(item, "default_tax_category")?)
                .ok_or_else(|| malformed(item, "unknown default tax category"))?,
        ),
    };
    account_title(id, name, string(item, "line")?, default_tax_category)
        .map_err(|error| malformed(item, &format!("{error:?}")))
}

#[cfg(test)]
mod tests {
    use domain::account_title::Category;
    use domain::ids::AccountTitleIdSuffix;

    use super::*;

    fn stored(account_title: &AccountTitle) -> Item {
        let mut item = attributes(account_title);
        item.extend([
            ("sk".to_owned(), s(format!("AT#{}", account_title.id()))),
            ("name".to_owned(), s(account_title.name())),
        ]);
        item
    }

    fn build(category: Category, line: &str, tax: Option<TaxCategory>) -> AccountTitle {
        let id = AccountTitleId::new(category, AccountTitleIdSuffix::new("u").unwrap());
        account_title(id, Name::new("科目").unwrap(), line, tax).unwrap()
    }

    #[test]
    fn stores_the_line_and_the_default_tax_category_by_their_spellings() {
        let supplies = build(Category::Expense, "supplies", Some(TaxCategory::Taxable8));
        let loan = build(Category::Liability, "balanceSheet", None);

        assert_eq!(
            attributes(&supplies),
            Item::from([
                ("line".to_owned(), s("supplies")),
                ("default_tax_category".to_owned(), s("taxable8")),
            ])
        );
        assert_eq!(
            attributes(&loan),
            Item::from([("line".to_owned(), s("balanceSheet"))])
        );
    }

    #[test]
    fn reads_back_every_category_it_writes() {
        for account_title in [
            build(
                Category::Asset,
                "ownerDrawings",
                Some(TaxCategory::NonTaxable),
            ),
            build(Category::Liability, "ownerContributions", None),
            build(Category::Equity, "capital", None),
            build(Category::Revenue, "sales", Some(TaxCategory::TaxExempt)),
            build(Category::Expense, "rent", Some(TaxCategory::OutOfScope)),
        ] {
            assert_eq!(parse(&stored(&account_title)), Ok(account_title));
        }
    }

    #[test]
    fn refuses_an_item_whose_line_its_category_does_not_report_on() {
        let mut item = stored(&build(
            Category::Asset,
            "balanceSheet",
            Some(TaxCategory::OutOfScope),
        ));
        item.insert("line".to_owned(), s("sales"));

        let error = parse(&item).unwrap_err();

        assert!(
            error.message.starts_with("item AT#asset_u is malformed"),
            "{}",
            error.message
        );
    }
}
