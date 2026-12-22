use application::change_tag::{self, ChangeTagError};
use application::create_tag::{self, CreateTagError};
use application::list_tags::{self, ListTagsError};
use application::ports::{Ledger, TenantDirectory};
use domain::ids::TagId;
use domain::tag::Tag;
use http::request::Parts;
use rmcp::{
    ErrorData,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    LedgyServer, TenantParams, answer, conflict, name, new_id, not_a_member, principal,
    read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateTagParams {
    /// The tenant (set of books) to create the tag in.
    tenant_id: String,
    /// The name, which no other tag of the tenant has.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RenameTagParams {
    /// The tenant (set of books) the tag belongs to.
    tenant_id: String,
    /// The tag's ID, as create_tag or list_tags returned it.
    tag_id: String,
    /// The new name, which no other tag of the tenant has.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TagParams {
    /// The tenant (set of books) the tag belongs to.
    tenant_id: String,
    /// The tag's ID, as create_tag or list_tags returned it.
    tag_id: String,
}

#[tool_router(router = tag_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Create a tag, a label that groups the tenant's transactions. The server issues its ID."
    )]
    async fn create_tag(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CreateTagParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let id = TagId::new(new_id()).expect("a UUID is not empty");
        let result = create_tag::create_tag(&*self.ledger, &principal, &tenant_id, id, name).await;
        match result {
            Ok(created) => answer(tag(&created)),
            Err(CreateTagError::NotAMember(error)) => not_a_member(error),
            Err(CreateTagError::NameTaken(error)) => refused(name_taken(error.name.as_str())),
            Err(CreateTagError::Storage(error)) => write_failure("create_tag", error),
        }
    }

    #[tool(description = "List the tenant's tags by name.")]
    async fn list_tags(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        match list_tags::list_tags(&*self.ledger, &principal, &tenant_id).await {
            Ok(tags) => answer(json!({ "tags": tags.iter().map(tag).collect::<Vec<_>>() })),
            Err(ListTagsError::NotAMember(error)) => not_a_member(error),
            Err(ListTagsError::Storage(error)) => read_failure("list_tags", error),
        }
    }

    #[tool(description = "Rename a tag. One a transaction names cannot be renamed.")]
    async fn rename_tag(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RenameTagParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = tag_id(params.tag_id)?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let result = change_tag::rename_tag(&*self.ledger, &principal, &tenant_id, id, name).await;
        changed(
            "rename_tag",
            result,
            |renamed| tag(&renamed),
            |error| name_taken(error.name.as_str()),
        )
    }

    #[tool(description = "Delete a tag. One a transaction names cannot be deleted.")]
    async fn delete_tag(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TagParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = tag_id(params.tag_id)?;
        let result = change_tag::delete_tag(&*self.ledger, &principal, &tenant_id, id).await;
        changed(
            "delete_tag",
            result,
            |deleted| json!({ "id": deleted.id.as_str(), "deleted": true }),
            |never| match never {},
        )
    }
}

pub(super) fn tag_id(id: String) -> Result<TagId, ErrorData> {
    TagId::new(id).map_err(|_| ErrorData::invalid_params("タグIDを指定してください。", None))
}

/// The changed tag rendered by `done`, or the refusal of the change
/// worded by `refusal`.
fn changed<E>(
    tool: &str,
    result: Result<Tag, ChangeTagError<E>>,
    done: impl FnOnce(Tag) -> Value,
    refusal: impl FnOnce(E) -> String,
) -> Result<CallToolResult, ErrorData> {
    match result {
        Ok(tag) => answer(done(tag)),
        Err(ChangeTagError::NotAMember(error)) => not_a_member(error),
        Err(ChangeTagError::NotFound(error)) => {
            refused(format!("タグ「{}」はありません。", error.id.as_str()))
        }
        Err(ChangeTagError::InUse(error)) => refused(format!(
            "タグ「{}」は取引で使われているため、名前の変更も削除もできません。",
            error.id.as_str()
        )),
        Err(ChangeTagError::Refused(error)) => refused(refusal(error)),
        Err(ChangeTagError::Conflict(_)) => conflict(),
        Err(ChangeTagError::Storage(error)) => write_failure(tool, error),
    }
}

fn name_taken(name: &str) -> String {
    format!("タグ「{name}」はすでにあります。")
}

fn tag(tag: &Tag) -> Value {
    json!({ "id": tag.id.as_str(), "name": tag.name.as_str() })
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::ids::TenantId;

    use crate::testing::{INVALID_PARAMS, TENANT_A, answer, call, error, refusal};

    use super::*;

    async fn create(ledger: &InMemoryLedger, name: &str) -> Value {
        let response = call(
            ledger,
            "create_tag",
            json!({ "tenantId": TENANT_A, "name": name }),
        )
        .await;
        answer(&response)
    }

    async fn listed(ledger: &InMemoryLedger) -> Value {
        let response = call(ledger, "list_tags", json!({ "tenantId": TENANT_A })).await;
        answer(&response)["tags"].clone()
    }

    #[tokio::test]
    async fn creates_lists_renames_and_deletes_tags() {
        let ledger = InMemoryLedger::default();

        let created = create(&ledger, " 出張 ").await;
        let id = created["id"].as_str().unwrap().to_owned();
        let renamed = call(
            &ledger,
            "rename_tag",
            json!({ "tenantId": TENANT_A, "tagId": id, "name": "出店" }),
        )
        .await;
        let after_rename = listed(&ledger).await;
        let deleted = call(
            &ledger,
            "delete_tag",
            json!({ "tenantId": TENANT_A, "tagId": id }),
        )
        .await;

        assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
        assert_eq!(id, id.to_lowercase());
        assert_eq!(created, json!({ "id": id, "name": "出張" }));
        assert_eq!(answer(&renamed), json!({ "id": id, "name": "出店" }));
        assert_eq!(after_rename, json!([{ "id": id, "name": "出店" }]));
        assert_eq!(answer(&deleted), json!({ "id": id, "deleted": true }));
        assert_eq!(listed(&ledger).await, json!([]));
    }

    #[tokio::test]
    async fn refuses_a_taken_name_and_a_tag_a_transaction_names() {
        let ledger = InMemoryLedger::default();
        let id = create(&ledger, "出張").await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        ledger.reference_tag(
            &TenantId::new(TENANT_A).unwrap(),
            &TagId::new(id.clone()).unwrap(),
        );

        let taken = call(
            &ledger,
            "create_tag",
            json!({ "tenantId": TENANT_A, "name": "出張" }),
        )
        .await;
        let used = call(
            &ledger,
            "delete_tag",
            json!({ "tenantId": TENANT_A, "tagId": id }),
        )
        .await;
        let unknown = call(
            &ledger,
            "delete_tag",
            json!({ "tenantId": TENANT_A, "tagId": "nobody" }),
        )
        .await;
        let blank = call(
            &ledger,
            "delete_tag",
            json!({ "tenantId": TENANT_A, "tagId": "" }),
        )
        .await;

        assert_eq!(refusal(&taken), "タグ「出張」はすでにあります。");
        assert_eq!(
            refusal(&used),
            format!("タグ「{id}」は取引で使われているため、名前の変更も削除もできません。")
        );
        assert_eq!(refusal(&unknown), "タグ「nobody」はありません。");
        assert_eq!(
            error(&blank),
            (INVALID_PARAMS, "タグIDを指定してください。")
        );
    }
}
