use chrono::NaiveDate;
use domain::account_title::AccountTitle;
use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear, Period};
use domain::ids::{FiscalYearId, TenantId, UserId};
use domain::standard_account_titles::standard_account_titles;

use crate::principal::Principal;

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

/// Two tenants, each a UUID as a tenant ID must be.
pub const TENANT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub const TENANT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

pub fn tenant(id: &str) -> TenantId {
    TenantId::new(id).unwrap()
}

/// User `alice`, a member of `tenant_ids`.
pub fn member_of(tenant_ids: &[&str]) -> Principal {
    let tenant_ids = tenant_ids.iter().map(|id| tenant(id)).collect();
    Principal::new(UserId::new("alice").unwrap(), tenant_ids)
}

/// The ID these tests give the fiscal year over calendar year `year`.
pub fn year_id(year: i32) -> FiscalYearId {
    FiscalYearId::new(format!("00000000-0000-4000-8000-{year:012}")).unwrap()
}

/// The period of January to December of `year`.
pub fn calendar_year(year: i32) -> Period {
    let day = |month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
    Period::new(day(1, 1), day(12, 31)).unwrap()
}

/// Fiscal year [`year_id`]`(year)` over calendar year `year`, open and exempt.
pub fn open_year(year: i32) -> OpenFiscalYear {
    OpenFiscalYear::new(
        year_id(year),
        calendar_year(year),
        ConsumptionTaxMethod::Exempt,
    )
}
