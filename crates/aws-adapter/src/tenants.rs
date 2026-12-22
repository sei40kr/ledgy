use application::ports::{StorageError, TenantDirectory};
use aws_sdk_cognitoidentityprovider::operation::get_group::GetGroupError;
use aws_types::SdkConfig;
use domain::ids::TenantId;

use crate::storage_error;

/// Names each tenant by the description of the Cognito group its ID names.
/// It reads only group metadata, so it uses the function's own credentials.
pub struct CognitoTenantDirectory {
    cognito: aws_sdk_cognitoidentityprovider::Client,
    user_pool_id: String,
}

impl CognitoTenantDirectory {
    pub fn new(config: &SdkConfig, user_pool_id: String) -> Self {
        Self {
            cognito: aws_sdk_cognitoidentityprovider::Client::new(config),
            user_pool_id,
        }
    }
}

impl TenantDirectory for CognitoTenantDirectory {
    async fn tenant_name(&self, id: &TenantId) -> Result<Option<String>, StorageError> {
        let result = self
            .cognito
            .get_group()
            .user_pool_id(&self.user_pool_id)
            .group_name(id.as_str())
            .send()
            .await;
        match result {
            Ok(output) => Ok(output
                .group()
                .and_then(|group| group.description())
                .filter(|description| !description.is_empty())
                .map(str::to_owned)),
            Err(error)
                if error
                    .as_service_error()
                    .is_some_and(GetGroupError::is_resource_not_found_exception) =>
            {
                Ok(None)
            }
            Err(error) => Err(storage_error(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use aws_sdk_cognitoidentityprovider::error::ErrorMetadata;
    use aws_sdk_cognitoidentityprovider::operation::get_group::GetGroupOutput;
    use aws_sdk_cognitoidentityprovider::types::GroupType;
    use aws_sdk_cognitoidentityprovider::types::error::ResourceNotFoundException;
    use aws_smithy_mocks::{Rule, RuleMode, mock, mock_client};

    use super::*;
    use crate::tests::{TENANT_A, TENANT_B};

    const USER_POOL_ID: &str = "ap-northeast-1_example";

    fn directory(rules: &[&Rule]) -> CognitoTenantDirectory {
        CognitoTenantDirectory {
            cognito: mock_client!(aws_sdk_cognitoidentityprovider, RuleMode::Sequential, rules),
            user_pool_id: USER_POOL_ID.to_owned(),
        }
    }

    /// GetGroup on group `tenant_id` of the pool, answered with `description`.
    fn group(tenant_id: &'static str, description: Option<&'static str>) -> Rule {
        mock!(aws_sdk_cognitoidentityprovider::Client::get_group)
            .match_requests(move |req| {
                req.user_pool_id() == Some(USER_POOL_ID) && req.group_name() == Some(tenant_id)
            })
            .then_output(move || {
                let group = GroupType::builder()
                    .group_name(tenant_id)
                    .set_description(description.map(str::to_owned))
                    .build();
                GetGroupOutput::builder().group(group).build()
            })
    }

    async fn name(directory: &CognitoTenantDirectory, tenant_id: &str) -> Option<String> {
        let id = TenantId::new(tenant_id).unwrap();
        directory.tenant_name(&id).await.unwrap()
    }

    #[tokio::test]
    async fn names_a_tenant_by_its_groups_description() {
        let directory = directory(&[
            &group(TENANT_A, Some("山田商店")),
            &group(TENANT_B, None),
            &group(TENANT_B, Some("")),
        ]);

        assert_eq!(
            name(&directory, TENANT_A).await.as_deref(),
            Some("山田商店")
        );
        assert_eq!(name(&directory, TENANT_B).await, None);
        assert_eq!(name(&directory, TENANT_B).await, None);
    }

    #[tokio::test]
    async fn a_missing_group_has_no_name() {
        let missing = mock!(aws_sdk_cognitoidentityprovider::Client::get_group).then_error(|| {
            GetGroupError::ResourceNotFoundException(
                ResourceNotFoundException::builder()
                    .message("Group not found.")
                    .build(),
            )
        });
        let directory = directory(&[&missing]);

        assert_eq!(name(&directory, TENANT_A).await, None);
    }

    #[tokio::test]
    async fn reports_any_other_failure_with_its_cause() {
        let denied = mock!(aws_sdk_cognitoidentityprovider::Client::get_group).then_error(|| {
            GetGroupError::generic(
                ErrorMetadata::builder()
                    .code("AccessDeniedException")
                    .message("not authorized to perform cognito-idp:GetGroup")
                    .build(),
            )
        });
        let directory = directory(&[&denied]);

        let Err(error) = directory
            .tenant_name(&TenantId::new(TENANT_A).unwrap())
            .await
        else {
            panic!("GetGroup was denied, so naming must fail");
        };
        assert!(
            error
                .message
                .contains("not authorized to perform cognito-idp:GetGroup"),
            "{}",
            error.message
        );
    }
}
