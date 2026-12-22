use application::change_partner::{self, ChangePartnerError};
use application::create_partner::{self, CreatePartnerError};
use application::list_partners::{self, ListPartnersError};
use application::ports::{Ledger, TenantDirectory};
use domain::ids::PartnerId;
use domain::partner::Partner;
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
struct CreatePartnerParams {
    /// The tenant (set of books) to create the partner in.
    tenant_id: String,
    /// The name, which no other partner of the tenant has.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RenamePartnerParams {
    /// The tenant (set of books) the partner belongs to.
    tenant_id: String,
    /// The partner's ID, as create_partner or list_partners returned it.
    partner_id: String,
    /// The new name, which no other partner of the tenant has.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PartnerParams {
    /// The tenant (set of books) the partner belongs to.
    tenant_id: String,
    /// The partner's ID, as create_partner or list_partners returned it.
    partner_id: String,
}

#[tool_router(router = partner_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Create a partner, a business or person the tenant trades with. The server issues its ID."
    )]
    async fn create_partner(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CreatePartnerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let id = PartnerId::new(new_id()).expect("a UUID is not empty");
        let result =
            create_partner::create_partner(&*self.ledger, &principal, &tenant_id, id, name).await;
        match result {
            Ok(created) => answer(partner(&created)),
            Err(CreatePartnerError::NotAMember(error)) => not_a_member(error),
            Err(CreatePartnerError::NameTaken(error)) => refused(name_taken(error.name.as_str())),
            Err(CreatePartnerError::Storage(error)) => write_failure("create_partner", error),
        }
    }

    #[tool(description = "List the tenant's partners by name.")]
    async fn list_partners(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        match list_partners::list_partners(&*self.ledger, &principal, &tenant_id).await {
            Ok(partners) => {
                answer(json!({ "partners": partners.iter().map(partner).collect::<Vec<_>>() }))
            }
            Err(ListPartnersError::NotAMember(error)) => not_a_member(error),
            Err(ListPartnersError::Storage(error)) => read_failure("list_partners", error),
        }
    }

    #[tool(description = "Rename a partner. One a transaction names cannot be renamed.")]
    async fn rename_partner(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RenamePartnerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = partner_id(params.partner_id)?;
        let name = match name(&params.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let result =
            change_partner::rename_partner(&*self.ledger, &principal, &tenant_id, id, name).await;
        changed(
            "rename_partner",
            result,
            |renamed| partner(&renamed),
            |error| name_taken(error.name.as_str()),
        )
    }

    #[tool(description = "Delete a partner. One a transaction names cannot be deleted.")]
    async fn delete_partner(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<PartnerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = partner_id(params.partner_id)?;
        let result =
            change_partner::delete_partner(&*self.ledger, &principal, &tenant_id, id).await;
        changed(
            "delete_partner",
            result,
            |deleted| json!({ "id": deleted.id.as_str(), "deleted": true }),
            |never| match never {},
        )
    }
}

pub(super) fn partner_id(id: String) -> Result<PartnerId, ErrorData> {
    PartnerId::new(id).map_err(|_| ErrorData::invalid_params("取引先IDを指定してください。", None))
}

/// The changed partner rendered by `done`, or the refusal of the change
/// worded by `refusal`.
fn changed<E>(
    tool: &str,
    result: Result<Partner, ChangePartnerError<E>>,
    done: impl FnOnce(Partner) -> Value,
    refusal: impl FnOnce(E) -> String,
) -> Result<CallToolResult, ErrorData> {
    match result {
        Ok(partner) => answer(done(partner)),
        Err(ChangePartnerError::NotAMember(error)) => not_a_member(error),
        Err(ChangePartnerError::NotFound(error)) => {
            refused(format!("取引先「{}」はありません。", error.id.as_str()))
        }
        Err(ChangePartnerError::InUse(error)) => refused(format!(
            "取引先「{}」は取引で使われているため、名前の変更も削除もできません。",
            error.id.as_str()
        )),
        Err(ChangePartnerError::Refused(error)) => refused(refusal(error)),
        Err(ChangePartnerError::Conflict(_)) => conflict(),
        Err(ChangePartnerError::Storage(error)) => write_failure(tool, error),
    }
}

fn name_taken(name: &str) -> String {
    format!("取引先「{name}」はすでにあります。")
}

fn partner(partner: &Partner) -> Value {
    json!({ "id": partner.id.as_str(), "name": partner.name.as_str() })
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
            "create_partner",
            json!({ "tenantId": TENANT_A, "name": name }),
        )
        .await;
        answer(&response)
    }

    async fn listed(ledger: &InMemoryLedger) -> Value {
        let response = call(ledger, "list_partners", json!({ "tenantId": TENANT_A })).await;
        answer(&response)["partners"].clone()
    }

    #[tokio::test]
    async fn creates_lists_renames_and_deletes_partners() {
        let ledger = InMemoryLedger::default();

        let created = create(&ledger, " 山田商店 ").await;
        let id = created["id"].as_str().unwrap().to_owned();
        let renamed = call(
            &ledger,
            "rename_partner",
            json!({ "tenantId": TENANT_A, "partnerId": id, "name": "山田商事" }),
        )
        .await;
        let after_rename = listed(&ledger).await;
        let deleted = call(
            &ledger,
            "delete_partner",
            json!({ "tenantId": TENANT_A, "partnerId": id }),
        )
        .await;

        assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
        assert_eq!(id, id.to_lowercase());
        assert_eq!(created, json!({ "id": id, "name": "山田商店" }));
        assert_eq!(answer(&renamed), json!({ "id": id, "name": "山田商事" }));
        assert_eq!(after_rename, json!([{ "id": id, "name": "山田商事" }]));
        assert_eq!(answer(&deleted), json!({ "id": id, "deleted": true }));
        assert_eq!(listed(&ledger).await, json!([]));
    }

    #[tokio::test]
    async fn refuses_a_taken_name_and_a_partner_a_transaction_names() {
        let ledger = InMemoryLedger::default();
        let id = create(&ledger, "山田商店").await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        ledger.reference_partner(
            &TenantId::new(TENANT_A).unwrap(),
            &PartnerId::new(id.clone()).unwrap(),
        );

        let taken = call(
            &ledger,
            "create_partner",
            json!({ "tenantId": TENANT_A, "name": "山田商店" }),
        )
        .await;
        let used = call(
            &ledger,
            "delete_partner",
            json!({ "tenantId": TENANT_A, "partnerId": id }),
        )
        .await;
        let unknown = call(
            &ledger,
            "delete_partner",
            json!({ "tenantId": TENANT_A, "partnerId": "nobody" }),
        )
        .await;
        let blank = call(
            &ledger,
            "delete_partner",
            json!({ "tenantId": TENANT_A, "partnerId": "" }),
        )
        .await;

        assert_eq!(refusal(&taken), "取引先「山田商店」はすでにあります。");
        assert_eq!(
            refusal(&used),
            format!("取引先「{id}」は取引で使われているため、名前の変更も削除もできません。")
        );
        assert_eq!(refusal(&unknown), "取引先「nobody」はありません。");
        assert_eq!(
            error(&blank),
            (INVALID_PARAMS, "取引先IDを指定してください。")
        );
    }
}
