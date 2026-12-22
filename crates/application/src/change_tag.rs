//! Renaming and deleting a tag, which changes only while no live
//! transaction names it.

use std::convert::Infallible;

use domain::ids::{TagId, TenantId};
use domain::name::Name;
use domain::tag::Tag;

use crate::create_tag::TagNameTakenError;
use crate::ports::{Books, ConflictError, Ledger, RenameError, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};

/// The tenant has no tag with this ID, or it is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagNotFoundError {
    pub id: TagId,
}

/// The current revision of a live transaction names the tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagInUseError {
    pub id: TagId,
}

/// Why a change to a tag was refused. `Refused` holds the refusal of the
/// change itself, such as a name that is taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeTagError<E> {
    NotAMember(NotAMemberError),
    NotFound(TagNotFoundError),
    InUse(TagInUseError),
    Refused(E),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Renames a tag. Its current name is kept as is.
pub async fn rename_tag<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TagId,
    name: Name,
) -> Result<Tag, ChangeTagError<TagNameTakenError>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    if read.name == name {
        return Ok(read);
    }
    let renamed = Tag { id, name };
    books
        .rename_tag(&read, &renamed)
        .await
        .map_err(|error| match error {
            RenameError::NameTaken => ChangeTagError::Refused(TagNameTakenError {
                name: renamed.name.clone(),
            }),
            RenameError::Conflict => ChangeTagError::Conflict(ConflictError),
            RenameError::Storage(error) => ChangeTagError::Storage(error),
        })?;
    Ok(renamed)
}

/// Soft-deletes a tag and frees its name.
pub async fn delete_tag<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TagId,
) -> Result<Tag, ChangeTagError<Infallible>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    books.delete_tag(&read).await.map_err(|error| match error {
        UpdateError::Conflict => ChangeTagError::Conflict(ConflictError),
        UpdateError::Storage(error) => ChangeTagError::Storage(error),
    })?;
    Ok(read)
}

/// The tenant's books and its tag `id`, unused.
async fn find<L: Ledger, E>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: &TagId,
) -> Result<(L::Books, Tag), ChangeTagError<E>> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ChangeTagError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ChangeTagError::Storage)?;
    let stored = books
        .tag(id)
        .await
        .map_err(ChangeTagError::Storage)?
        .ok_or_else(|| ChangeTagError::NotFound(TagNotFoundError { id: id.clone() }))?;
    if stored.in_use {
        return Err(ChangeTagError::InUse(TagInUseError { id: id.clone() }));
    }
    Ok((books, stored.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_tag::create_tag;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_tags::list_tags;

    fn id(id: &str) -> TagId {
        TagId::new(id).unwrap()
    }

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    /// A ledger where tenant `TENANT_A` has tags `tg-1` named 出張 and
    /// `tg-2` named 接待.
    async fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        for (tag, tag_name) in [("tg-1", "出張"), ("tg-2", "接待")] {
            create_tag(
                &ledger,
                &alice(),
                &tenant(TENANT_A),
                id(tag),
                name(tag_name),
            )
            .await
            .unwrap();
        }
        ledger
    }

    async fn names(ledger: &InMemoryLedger) -> Vec<String> {
        let tags = list_tags(ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        tags.into_iter()
            .map(|p| p.name.as_str().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn renames_a_tag_and_frees_its_old_name() {
        let ledger = ledger().await;

        let renamed = rename_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-1"),
            name("出店"),
        )
        .await;
        let reused = create_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-3"),
            name("出張"),
        )
        .await;

        assert_eq!(
            renamed,
            Ok(Tag {
                id: id("tg-1"),
                name: name("出店")
            })
        );
        assert!(reused.is_ok());
        assert_eq!(names(&ledger).await, ["出店", "出張", "接待"]);
    }

    #[tokio::test]
    async fn keeps_a_tag_renamed_to_its_own_name() {
        let ledger = ledger().await;

        let renamed = rename_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-1"),
            name("出張"),
        )
        .await;

        assert_eq!(
            renamed,
            Ok(Tag {
                id: id("tg-1"),
                name: name("出張")
            })
        );
    }

    #[tokio::test]
    async fn refuses_a_name_another_tag_has() {
        let ledger = ledger().await;

        let renamed = rename_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-1"),
            name("接待"),
        )
        .await;

        assert_eq!(
            renamed,
            Err(ChangeTagError::Refused(TagNameTakenError {
                name: name("接待")
            }))
        );
        assert_eq!(names(&ledger).await, ["出張", "接待"]);
    }

    #[tokio::test]
    async fn deletes_a_tag_and_frees_its_name() {
        let ledger = ledger().await;

        let deleted = delete_tag(&ledger, &alice(), &tenant(TENANT_A), id("tg-1")).await;
        let again = delete_tag(&ledger, &alice(), &tenant(TENANT_A), id("tg-1")).await;
        let reused = create_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-3"),
            name("出張"),
        )
        .await;

        assert_eq!(
            deleted,
            Ok(Tag {
                id: id("tg-1"),
                name: name("出張")
            })
        );
        assert_eq!(
            again,
            Err(ChangeTagError::NotFound(TagNotFoundError {
                id: id("tg-1")
            }))
        );
        assert!(reused.is_ok());
    }

    #[tokio::test]
    async fn refuses_to_change_a_tag_a_transaction_names() {
        let ledger = ledger().await;
        ledger.reference_tag(&tenant(TENANT_A), &id("tg-1"));

        let renamed = rename_tag(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("tg-1"),
            name("出店"),
        )
        .await;
        let deleted = delete_tag(&ledger, &alice(), &tenant(TENANT_A), id("tg-1")).await;

        let in_use = TagInUseError { id: id("tg-1") };
        assert_eq!(renamed, Err(ChangeTagError::InUse(in_use.clone())));
        assert_eq!(deleted, Err(ChangeTagError::InUse(in_use)));
        assert_eq!(names(&ledger).await, ["出張", "接待"]);
    }

    #[tokio::test]
    async fn refuses_a_tag_of_another_tenant_as_not_found() {
        let ledger = ledger().await;
        let bob = member_of(&[TENANT_B]);

        let renamed = rename_tag(&ledger, &bob, &tenant(TENANT_B), id("tg-1"), name("出店")).await;

        assert_eq!(
            renamed,
            Err(ChangeTagError::NotFound(TagNotFoundError {
                id: id("tg-1")
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let deleted = delete_tag(&ledger, &alice(), &tenant(TENANT_B), id("tg-1")).await;

        assert_eq!(
            deleted,
            Err(ChangeTagError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
