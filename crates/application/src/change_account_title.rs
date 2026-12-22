//! Renaming and deleting one of a tenant's own account titles. The standard
//! account titles never change, and one of the tenant's own changes only
//! while no live transaction uses it.

use std::convert::Infallible;

use domain::account_title::AccountTitle;
use domain::ids::{AccountTitleId, TenantId};
use domain::name::Name;
use domain::standard_account_titles::standard_account_titles;

use crate::add_account_title::{AccountTitleNameTakenError, is_standard_name};
use crate::ports::{Books, ConflictError, Ledger, RenameError, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};

/// The account title is a standard one, which every tenant shares and which
/// never changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StandardAccountTitleError {
    pub id: AccountTitleId,
}

/// The tenant has no account title of its own with this ID, or it is
/// deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleNotFoundError {
    pub id: AccountTitleId,
}

/// The current revision of a live transaction references the account title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleInUseError {
    pub id: AccountTitleId,
}

/// Why a change to an account title was refused. `Refused` holds the refusal
/// of the change itself, such as a name that is taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeAccountTitleError<E> {
    NotAMember(NotAMemberError),
    Standard(StandardAccountTitleError),
    NotFound(AccountTitleNotFoundError),
    InUse(AccountTitleInUseError),
    Refused(E),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Renames one of the tenant's own account titles. Its current name is kept
/// as is.
pub async fn rename_account_title<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: AccountTitleId,
    name: Name,
) -> Result<AccountTitle, ChangeAccountTitleError<AccountTitleNameTakenError>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    if read.name() == name.as_str() {
        return Ok(read);
    }
    let name_taken = |name| ChangeAccountTitleError::Refused(AccountTitleNameTakenError { name });
    if is_standard_name(name.as_str()) {
        return Err(name_taken(name));
    }
    let renamed = read.clone().renamed(name.clone());
    books
        .rename_account_title(&read, &renamed)
        .await
        .map_err(|error| match error {
            RenameError::NameTaken => name_taken(name),
            RenameError::Conflict => ChangeAccountTitleError::Conflict(ConflictError),
            RenameError::Storage(error) => ChangeAccountTitleError::Storage(error),
        })?;
    Ok(renamed)
}

/// Soft-deletes one of the tenant's own account titles and frees its name.
pub async fn delete_account_title<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: AccountTitleId,
) -> Result<AccountTitle, ChangeAccountTitleError<Infallible>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    books
        .delete_account_title(&read)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => ChangeAccountTitleError::Conflict(ConflictError),
            UpdateError::Storage(error) => ChangeAccountTitleError::Storage(error),
        })?;
    Ok(read)
}

/// The tenant's books and its own account title `id`, unused.
async fn find<L: Ledger, E>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: &AccountTitleId,
) -> Result<(L::Books, AccountTitle), ChangeAccountTitleError<E>> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ChangeAccountTitleError::NotAMember)?;
    if standard_account_titles()
        .iter()
        .any(|standard| standard.id() == *id)
    {
        return Err(ChangeAccountTitleError::Standard(
            StandardAccountTitleError { id: id.clone() },
        ));
    }
    let books = ledger
        .open(&access)
        .await
        .map_err(ChangeAccountTitleError::Storage)?;
    let stored = books
        .account_title(id)
        .await
        .map_err(ChangeAccountTitleError::Storage)?
        .ok_or_else(|| {
            ChangeAccountTitleError::NotFound(AccountTitleNotFoundError { id: id.clone() })
        })?;
    if stored.in_use {
        return Err(ChangeAccountTitleError::InUse(AccountTitleInUseError {
            id: id.clone(),
        }));
    }
    Ok((books, stored.value))
}

#[cfg(test)]
mod tests {
    use domain::account_title::{Category, TaxCategory};
    use domain::ids::AccountTitleIdSuffix;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_account_titles::list_account_titles;

    fn id(suffix: &str) -> AccountTitleId {
        AccountTitleId::new(
            Category::Expense,
            AccountTitleIdSuffix::new(suffix).unwrap(),
        )
    }

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    /// A ledger where tenant `TENANT_A` has its own expense account titles
    /// `expense_a` named 書籍代 and `expense_b` named 研修費.
    async fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        for (suffix, name) in [("a", "書籍代"), ("b", "研修費")] {
            add_account_title(
                &ledger,
                &alice(),
                &tenant(TENANT_A),
                id(suffix),
                Name::new(name).unwrap(),
                "otherExpenses",
                Some(TaxCategory::Taxable10),
            )
            .await
            .unwrap();
        }
        ledger
    }

    async fn own_names(ledger: &InMemoryLedger) -> Vec<String> {
        let chart = list_account_titles(ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        chart.own.iter().map(|t| t.name().to_owned()).collect()
    }

    async fn rename(
        ledger: &InMemoryLedger,
        id: AccountTitleId,
        new_name: &str,
    ) -> Result<AccountTitle, ChangeAccountTitleError<AccountTitleNameTakenError>> {
        rename_account_title(ledger, &alice(), &tenant(TENANT_A), id, name(new_name)).await
    }

    async fn delete(
        ledger: &InMemoryLedger,
        id: AccountTitleId,
    ) -> Result<AccountTitle, ChangeAccountTitleError<Infallible>> {
        delete_account_title(ledger, &alice(), &tenant(TENANT_A), id).await
    }

    fn _is_send<L: Ledger>(ledger: &L, principal: &Principal, tenant_id: &TenantId) -> impl Send {
        rename_account_title(ledger, principal, tenant_id, id("a"), name("x"))
    }

    #[tokio::test]
    async fn renames_an_own_account_title_and_frees_its_old_name() {
        let ledger = ledger().await;

        let renamed = rename(&ledger, id("a"), "新聞図書費等").await.unwrap();
        let reused = rename(&ledger, id("b"), "書籍代").await;

        assert_eq!(renamed.id(), id("a"));
        assert_eq!(renamed.name(), "新聞図書費等");
        assert!(reused.is_ok());
        assert_eq!(own_names(&ledger).await, ["新聞図書費等", "書籍代"]);
    }

    #[tokio::test]
    async fn keeps_the_name_an_account_title_already_has() {
        let ledger = ledger().await;

        let renamed = rename(&ledger, id("a"), "書籍代").await.unwrap();

        assert_eq!(renamed.name(), "書籍代");
    }

    #[tokio::test]
    async fn refuses_a_name_a_standard_or_another_own_account_title_has() {
        let ledger = ledger().await;

        let own = rename(&ledger, id("a"), "研修費").await;
        let standard = rename(&ledger, id("a"), "雑費").await;

        let taken = |name: &str| {
            Err(ChangeAccountTitleError::Refused(
                AccountTitleNameTakenError {
                    name: Name::new(name).unwrap(),
                },
            ))
        };
        assert_eq!(own, taken("研修費"));
        assert_eq!(standard, taken("雑費"));
        assert_eq!(own_names(&ledger).await, ["書籍代", "研修費"]);
    }

    #[tokio::test]
    async fn deletes_an_own_account_title_and_frees_its_name() {
        let ledger = ledger().await;

        let deleted = delete(&ledger, id("a")).await.unwrap();
        let reused = rename(&ledger, id("b"), "書籍代").await;
        let again = delete(&ledger, id("a")).await;

        assert_eq!(deleted.id(), id("a"));
        assert!(reused.is_ok());
        assert_eq!(own_names(&ledger).await, ["書籍代"]);
        assert_eq!(
            again,
            Err(ChangeAccountTitleError::NotFound(
                AccountTitleNotFoundError { id: id("a") }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_to_change_a_standard_account_title() {
        let ledger = ledger().await;
        let cash: AccountTitleId = "asset_cash".parse().unwrap();

        let renamed = rename(&ledger, cash.clone(), "手元現金").await;
        let deleted = delete(&ledger, cash.clone()).await;

        assert_eq!(
            renamed,
            Err(ChangeAccountTitleError::Standard(
                StandardAccountTitleError { id: cash.clone() }
            ))
        );
        assert_eq!(
            deleted,
            Err(ChangeAccountTitleError::Standard(
                StandardAccountTitleError { id: cash }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_to_change_an_account_title_a_live_transaction_uses() {
        let ledger = ledger().await;
        ledger.reference_account_title(&tenant(TENANT_A), &id("a"));

        let renamed = rename(&ledger, id("a"), "新聞図書費等").await;
        let deleted = delete(&ledger, id("a")).await;

        let in_use = AccountTitleInUseError { id: id("a") };
        assert_eq!(renamed, Err(ChangeAccountTitleError::InUse(in_use.clone())));
        assert_eq!(deleted, Err(ChangeAccountTitleError::InUse(in_use)));
        assert_eq!(own_names(&ledger).await, ["書籍代", "研修費"]);
    }

    #[tokio::test]
    async fn refuses_an_account_title_the_tenant_does_not_have() {
        let ledger = ledger().await;

        let result = rename(&ledger, id("z"), "新聞図書費等").await;

        assert_eq!(
            result,
            Err(ChangeAccountTitleError::NotFound(
                AccountTitleNotFoundError { id: id("z") }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = delete_account_title(&ledger, &alice(), &tenant(TENANT_B), id("a")).await;

        assert_eq!(
            result,
            Err(ChangeAccountTitleError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
