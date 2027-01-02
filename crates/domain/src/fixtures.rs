use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};

use crate::account_title::AccountTitle;
use crate::fiscal_year::Period;
use crate::ids::{AccountTitleId, EquityAccountTitleId, FiscalYearId, TransactionId, UserId};
use crate::money::{MonetaryAmount, PositiveMonetaryAmount};
use crate::standard_account_titles::standard_account_titles;
use crate::transaction::{Line, LineSides, Side, TransactionContent};

pub fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

pub fn calendar_year(year: i32) -> Period {
    Period::new(date(year, 1, 1), date(year, 12, 31)).unwrap()
}

pub fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap()
}

pub fn user(name: &str) -> UserId {
    UserId::new(name).unwrap()
}

pub fn transaction_id(n: u8) -> TransactionId {
    TransactionId::new(format!("00000000-0000-4000-8000-0000000000{n:02x}")).unwrap()
}

pub fn fiscal_year_id(n: u8) -> FiscalYearId {
    FiscalYearId::new(format!("00000000-0000-4000-8000-0000000001{n:02x}")).unwrap()
}

/// The ID of the standard account title named `name`.
pub fn account_title_id(name: &str) -> AccountTitleId {
    standard(name).id()
}

fn standard(name: &str) -> AccountTitle {
    standard_account_titles()
        .into_iter()
        .find(|account_title| account_title.name() == name)
        .unwrap()
}

pub fn cash() -> AccountTitle {
    standard("現金")
}

pub fn drawings() -> AccountTitle {
    standard("事業主貸")
}

pub fn payable() -> AccountTitle {
    standard("未払金")
}

pub fn contributions() -> AccountTitle {
    standard("事業主借")
}

pub fn capital() -> AccountTitle {
    standard("元入金")
}

pub fn capital_id() -> EquityAccountTitleId {
    let AccountTitle::Equity(capital) = capital() else {
        unreachable!("元入金 is equity")
    };
    capital.id().clone()
}

pub fn sales() -> AccountTitle {
    standard("売上高")
}

pub fn supplies() -> AccountTitle {
    standard("消耗品費")
}

pub fn rent() -> AccountTitle {
    standard("地代家賃")
}

pub fn positive(amount: i64) -> PositiveMonetaryAmount {
    PositiveMonetaryAmount::new(MonetaryAmount::new(amount).unwrap()).unwrap()
}

/// A side at the account title's default tax category.
fn side(account_title: &AccountTitle, amount: i64) -> Side {
    let amount = positive(amount);
    match account_title {
        AccountTitle::Asset(asset) => Side::Asset {
            account_title_id: asset.id().clone(),
            tax_category: asset.default_tax_category(),
            amount,
        },
        AccountTitle::Liability(liability) => Side::Liability {
            account_title_id: liability.id().clone(),
            amount,
        },
        AccountTitle::Equity(equity) => Side::Equity {
            account_title_id: equity.id().clone(),
            amount,
        },
        AccountTitle::Revenue(revenue) => Side::Revenue {
            account_title_id: revenue.id().clone(),
            tax_category: revenue.default_tax_category(),
            amount,
        },
        AccountTitle::Expense(expense) => Side::Expense {
            account_title_id: expense.id().clone(),
            tax_category: expense.default_tax_category(),
            amount,
        },
    }
}

pub fn debit(account_title: &AccountTitle, amount: i64) -> Line {
    Line {
        sides: LineSides::Debit(side(account_title, amount)),
        memo: String::new(),
    }
}

pub fn credit(account_title: &AccountTitle, amount: i64) -> Line {
    Line {
        sides: LineSides::Credit(side(account_title, amount)),
        memo: String::new(),
    }
}

pub fn journal(debit: &AccountTitle, credit: &AccountTitle, amount: i64) -> Line {
    Line {
        sides: LineSides::Both {
            debit: side(debit, amount),
            credit: side(credit, amount),
        },
        memo: String::new(),
    }
}

pub fn content(date: NaiveDate, lines: Vec<Line>) -> TransactionContent {
    TransactionContent::new(
        date,
        lines,
        BTreeSet::new(),
        BTreeSet::new(),
        BTreeSet::new(),
    )
    .unwrap()
}
