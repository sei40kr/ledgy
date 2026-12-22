use domain::account_title::AccountTitle;
use domain::ids::{TenantId, UserId};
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
