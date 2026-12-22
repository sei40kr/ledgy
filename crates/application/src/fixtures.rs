use domain::account_title::AccountTitle;
use domain::ids::AccountTitleIdSuffix;
use domain::standard_account_titles::standard_account_titles;

/// The standard chart of accounts, each account title's ID suffix being its
/// name.
pub fn chart() -> Vec<AccountTitle> {
    standard_account_titles(|name| AccountTitleIdSuffix::new(name).unwrap())
}

pub fn account_title(name: &str) -> AccountTitle {
    chart()
        .into_iter()
        .find(|account_title| account_title.name() == name)
        .unwrap()
}
