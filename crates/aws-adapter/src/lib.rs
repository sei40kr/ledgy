use std::collections::HashMap;

use application::ports::{Books, CreateError, Ledger, StorageError};
use application::principal::TenantAccess;
use aws_sdk_dynamodb::config::Credentials;
use aws_sdk_dynamodb::error::DisplayErrorContext;
use aws_sdk_dynamodb::types::AttributeValue;
use aws_sdk_sts::types::Tag;
use aws_types::SdkConfig;
use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
use domain::ids::{TenantId, UserId};

/// Opens a tenant's books by assuming the tenant role with a `tenant_id`
/// session tag, so IAM limits every access to that tenant's partition.
pub struct DynamoDbLedger {
    sts: aws_sdk_sts::Client,
    dynamodb: aws_sdk_dynamodb::Config,
    tenant_role_arn: String,
    table_name: String,
}

/// One tenant's books, read and written only with the tenant role's
/// credentials.
pub struct DynamoDbBooks {
    dynamodb: aws_sdk_dynamodb::Client,
    table_name: String,
    tenant_id: TenantId,
}

impl DynamoDbLedger {
    pub fn new(config: &SdkConfig, tenant_role_arn: String, table_name: String) -> Self {
        Self {
            sts: aws_sdk_sts::Client::new(config),
            dynamodb: aws_sdk_dynamodb::Config::new(config),
            tenant_role_arn,
            table_name,
        }
    }
}

impl Ledger for DynamoDbLedger {
    type Books = DynamoDbBooks;

    async fn open(&self, access: &TenantAccess) -> Result<DynamoDbBooks, StorageError> {
        let tag = Tag::builder()
            .key("tenant_id")
            .value(access.tenant_id().as_str())
            .build()
            .map_err(storage_error)?;
        let output = self
            .sts
            .assume_role()
            .role_arn(&self.tenant_role_arn)
            .role_session_name(session_name(access.user_id()))
            .tags(tag)
            .send()
            .await
            .map_err(storage_error)?;
        let credentials = output.credentials().ok_or_else(|| StorageError {
            message: "AssumeRole returned no credentials".to_owned(),
        })?;
        let config = self
            .dynamodb
            .to_builder()
            .credentials_provider(Credentials::new(
                credentials.access_key_id(),
                credentials.secret_access_key(),
                Some(credentials.session_token().to_owned()),
                None,
                "tenant-role",
            ))
            .build();
        Ok(DynamoDbBooks {
            dynamodb: aws_sdk_dynamodb::Client::from_conf(config),
            table_name: self.table_name.clone(),
            tenant_id: access.tenant_id().clone(),
        })
    }
}

impl Books for DynamoDbBooks {
    async fn create_fiscal_year(&self, year: &OpenFiscalYear) -> Result<(), CreateError> {
        self.dynamodb
            .put_item()
            .table_name(&self.table_name)
            .set_item(Some(fiscal_year_item(&self.tenant_id, year)))
            .condition_expression("attribute_not_exists(sk)")
            .send()
            .await
            .map(|_| ())
            .map_err(|error| {
                if error
                    .as_service_error()
                    .is_some_and(|e| e.is_conditional_check_failed_exception())
                {
                    CreateError::Exists
                } else {
                    CreateError::Storage(storage_error(error))
                }
            })
    }
}

/// A fiscal year's item: sort key `FY#<year>` in the tenant's partition.
fn fiscal_year_item(
    tenant_id: &TenantId,
    year: &OpenFiscalYear,
) -> HashMap<String, AttributeValue> {
    let method = match year.consumption_tax_method() {
        ConsumptionTaxMethod::Exempt => "exempt",
        ConsumptionTaxMethod::General => "general",
        ConsumptionTaxMethod::Simplified => "simplified",
        ConsumptionTaxMethod::TwoTenthsSpecial => "twoTenthsSpecial",
    };
    HashMap::from([
        (
            "tenant_id".to_owned(),
            AttributeValue::S(tenant_id.as_str().to_owned()),
        ),
        (
            "sk".to_owned(),
            AttributeValue::S(format!("FY#{}", year.id().year())),
        ),
        (
            "consumption_tax_method".to_owned(),
            AttributeValue::S(method.to_owned()),
        ),
        // shortcut: writes no closing records, since only a new year is created so far; lay them out when closing a
        // year is served.
        ("closing_records".to_owned(), AttributeValue::L(Vec::new())),
    ])
}

/// The STS role session name for a user, which CloudTrail records: the user ID
/// with every character outside `[\w+=,.@-]` replaced by `-`, cut to 64
/// characters, and padded with `-` to the minimum of 2.
fn session_name(user_id: &UserId) -> String {
    let mut name: String = user_id
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_+=,.@-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if name.len() < 2 {
        name.push('-');
    }
    name
}

/// Keeps the whole error chain, which a plain `Display` of an SDK error drops.
fn storage_error(error: impl std::error::Error) -> StorageError {
    StorageError {
        message: DisplayErrorContext(error).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use application::principal::Principal;
    use aws_sdk_dynamodb::config::interceptors::BeforeTransmitInterceptorContextRef;
    use aws_sdk_dynamodb::config::{ConfigBag, Intercept, RuntimeComponents};
    use aws_sdk_dynamodb::error::BoxError;
    use aws_sdk_dynamodb::operation::put_item::{PutItemError, PutItemInput, PutItemOutput};
    use aws_sdk_dynamodb::types::error::{
        ConditionalCheckFailedException, ResourceNotFoundException,
    };
    use aws_sdk_sts::error::ErrorMetadata;
    use aws_sdk_sts::operation::assume_role::{AssumeRoleError, AssumeRoleOutput};
    use aws_smithy_mocks::{
        MockResponseInterceptor, Rule, RuleBuilder, RuleMode, create_mock_http_client, mock,
        mock_client,
    };
    use domain::ids::FiscalYearId;

    use super::*;

    const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/ledgy-dev-tenant";

    fn year(year: i32, method: ConsumptionTaxMethod) -> OpenFiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(year), method)
    }

    fn s(value: &str) -> AttributeValue {
        AttributeValue::S(value.to_owned())
    }

    #[test]
    fn lays_out_a_fiscal_year_in_its_tenants_partition() {
        let item = fiscal_year_item(
            &TenantId::new("t-1").unwrap(),
            &year(2026, ConsumptionTaxMethod::General),
        );

        assert_eq!(
            item,
            HashMap::from([
                ("tenant_id".to_owned(), s("t-1")),
                ("sk".to_owned(), s("FY#2026")),
                ("consumption_tax_method".to_owned(), s("general")),
                ("closing_records".to_owned(), AttributeValue::L(Vec::new())),
            ])
        );
    }

    #[test]
    fn spells_every_consumption_tax_method() {
        for (method, spelling) in [
            (ConsumptionTaxMethod::Exempt, "exempt"),
            (ConsumptionTaxMethod::General, "general"),
            (ConsumptionTaxMethod::Simplified, "simplified"),
            (ConsumptionTaxMethod::TwoTenthsSpecial, "twoTenthsSpecial"),
        ] {
            let item = fiscal_year_item(&TenantId::new("t-1").unwrap(), &year(2026, method));
            assert_eq!(item["consumption_tax_method"], s(spelling), "{method:?}");
        }
    }

    #[test]
    fn derives_a_session_name_sts_accepts_from_any_user_id() {
        let name = |id: &str| session_name(&UserId::new(id).unwrap());

        let sub = "8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b";
        assert_eq!(name(sub), sub);
        assert_eq!(name("a_b+c=d,e.f@g-h"), "a_b+c=d,e.f@g-h");
        assert_eq!(name("a b/c:dé"), "a-b-c-d-");
        assert_eq!(name(&"x".repeat(100)), "x".repeat(64));
        assert_eq!(name("x"), "x-");
    }

    /// Records the session token each DynamoDB request is signed with.
    #[derive(Debug, Clone, Default)]
    struct SessionTokens(Arc<Mutex<Vec<String>>>);

    impl Intercept for SessionTokens {
        fn name(&self) -> &'static str {
            "SessionTokens"
        }

        fn read_after_signing(
            &self,
            context: &BeforeTransmitInterceptorContextRef<'_>,
            _: &RuntimeComponents,
            _: &mut ConfigBag,
        ) -> Result<(), BoxError> {
            let token = context.request().headers().get("x-amz-security-token");
            self.0
                .lock()
                .unwrap()
                .push(token.unwrap_or_default().to_owned());
            Ok(())
        }
    }

    fn ledger(
        assume_roles: &[&Rule],
        put_items: &[&Rule],
        tokens: &SessionTokens,
    ) -> DynamoDbLedger {
        let mut mocks = MockResponseInterceptor::new().rule_mode(RuleMode::Sequential);
        for rule in put_items {
            mocks = mocks.with_rule(rule);
        }
        DynamoDbLedger {
            sts: mock_client!(aws_sdk_sts, assume_roles),
            dynamodb: aws_sdk_dynamodb::Config::builder()
                .with_test_defaults_v2()
                .http_client(create_mock_http_client())
                .interceptor(mocks)
                .interceptor(tokens.clone())
                .build(),
            tenant_role_arn: ROLE_ARN.to_owned(),
            table_name: "ledgy-dev".to_owned(),
        }
    }

    /// AssumeRole on the tenant role, tagged with `tenant_id`, answered with
    /// credentials whose session token is `token`.
    fn assume_tenant_role(tenant_id: &'static str, token: &'static str) -> Rule {
        mock!(aws_sdk_sts::Client::assume_role)
            .match_requests(move |req| {
                req.role_arn() == Some(ROLE_ARN)
                    && req.role_session_name() == Some("u-1")
                    && req.tags().len() == 1
                    && req.tags()[0].key() == "tenant_id"
                    && req.tags()[0].value() == tenant_id
            })
            .then_output(move || {
                AssumeRoleOutput::builder()
                    .credentials(
                        aws_sdk_sts::types::Credentials::builder()
                            .access_key_id("ASIATENANT")
                            .secret_access_key("secret")
                            .session_token(token)
                            .expiration(aws_sdk_sts::primitives::DateTime::from_secs(0))
                            .build()
                            .unwrap(),
                    )
                    .build()
            })
    }

    /// A conditional PutItem into `tenant_id`'s partition.
    fn put_into(tenant_id: &'static str) -> RuleBuilder<PutItemInput, PutItemOutput, PutItemError> {
        mock!(aws_sdk_dynamodb::Client::put_item).match_requests(move |req| {
            req.table_name() == Some("ledgy-dev")
                && req.condition_expression() == Some("attribute_not_exists(sk)")
                && req.item().and_then(|item| item.get("tenant_id")) == Some(&s(tenant_id))
        })
    }

    fn written() -> PutItemOutput {
        PutItemOutput::builder().build()
    }

    fn access(tenant_id: &str) -> TenantAccess {
        let tenant_id = TenantId::new(tenant_id).unwrap();
        Principal::new(UserId::new("u-1").unwrap(), vec![tenant_id.clone()])
            .require_member(&tenant_id)
            .unwrap()
    }

    #[tokio::test]
    async fn writes_a_year_once_with_the_tenant_roles_credentials() {
        let tokens = SessionTokens::default();
        let exists = put_into("t-1").then_error(|| {
            PutItemError::ConditionalCheckFailedException(
                ConditionalCheckFailedException::builder().build(),
            )
        });
        let ledger = ledger(
            &[&assume_tenant_role("t-1", "t-1-session")],
            &[&put_into("t-1").then_output(written), &exists],
            &tokens,
        );
        let books = ledger.open(&access("t-1")).await.unwrap();
        let year = year(2026, ConsumptionTaxMethod::Exempt);

        assert_eq!(books.create_fiscal_year(&year).await, Ok(()));
        assert_eq!(
            books.create_fiscal_year(&year).await,
            Err(CreateError::Exists)
        );
        assert_eq!(*tokens.0.lock().unwrap(), ["t-1-session", "t-1-session"]);
    }

    #[tokio::test]
    async fn writes_each_tenant_with_its_own_credentials() {
        let tokens = SessionTokens::default();
        let ledger = ledger(
            &[
                &assume_tenant_role("t-1", "t-1-session"),
                &assume_tenant_role("t-2", "t-2-session"),
            ],
            &[
                &put_into("t-1").then_output(written),
                &put_into("t-2").then_output(written),
            ],
            &tokens,
        );
        let year = year(2026, ConsumptionTaxMethod::Exempt);

        for tenant_id in ["t-1", "t-2"] {
            let books = ledger.open(&access(tenant_id)).await.unwrap();
            assert_eq!(books.create_fiscal_year(&year).await, Ok(()));
        }

        assert_eq!(*tokens.0.lock().unwrap(), ["t-1-session", "t-2-session"]);
    }

    #[tokio::test]
    async fn reports_any_other_failure_with_its_cause() {
        let denied = mock!(aws_sdk_sts::Client::assume_role).then_error(|| {
            AssumeRoleError::generic(
                ErrorMetadata::builder()
                    .code("AccessDenied")
                    .message("not authorized to perform sts:TagSession")
                    .build(),
            )
        });
        let ledger_denied = ledger(&[&denied], &[], &SessionTokens::default());
        let Err(error) = ledger_denied.open(&access("t-1")).await else {
            panic!("AssumeRole was denied, so opening must fail");
        };
        assert!(
            error
                .message
                .contains("not authorized to perform sts:TagSession"),
            "{}",
            error.message
        );

        let missing = mock!(aws_sdk_dynamodb::Client::put_item).then_error(|| {
            PutItemError::ResourceNotFoundException(
                ResourceNotFoundException::builder()
                    .message("Requested resource not found")
                    .build(),
            )
        });
        let ledger = ledger(
            &[&assume_tenant_role("t-1", "t-1-session")],
            &[&missing],
            &SessionTokens::default(),
        );
        let books = ledger.open(&access("t-1")).await.unwrap();
        match books
            .create_fiscal_year(&year(2026, ConsumptionTaxMethod::Exempt))
            .await
        {
            Err(CreateError::Storage(error)) => assert!(
                error.message.contains("Requested resource not found"),
                "{}",
                error.message
            ),
            other => panic!("expected a storage error, got {other:?}"),
        }
    }
}
