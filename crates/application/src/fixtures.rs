use domain::account_title::AccountTitle;
use domain::standard_account_titles::standard_account_titles;

/// The standard chart of accounts.
pub fn chart() -> Vec<AccountTitle> {
    standard_account_titles()
}

pub fn account_title(name: &str) -> AccountTitle {
    chart()
        .into_iter()
        .find(|account_title| account_title.name() == name)
        .unwrap()
}
