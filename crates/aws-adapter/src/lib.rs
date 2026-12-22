mod fiscal_years;
mod item;

use application::ports::{Books, CreateError, Ledger, StorageError, UpdateError};
use application::principal::TenantAccess;
use aws_sdk_dynamodb::config::Credentials;
use aws_sdk_dynamodb::error::{DisplayErrorContext, SdkError};
use aws_sdk_dynamodb::operation::put_item::PutItemError;
use aws_sdk_sts::types::Tag;
use aws_types::SdkConfig;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::{FiscalYearId, TenantId, UserId};

use crate::item::{Item, s};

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
            .set_item(Some(fiscal_years::item(
                &self.tenant_id,
                &year.clone().into(),
            )))
            .condition_expression("attribute_not_exists(sk)")
            .send()
            .await
            .map(|_| ())
            .map_err(|error| {
                if put_condition_failed(&error) {
                    CreateError::Exists
                } else {
                    CreateError::Storage(storage_error(error))
                }
            })
    }

    async fn fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> {
        let items = self.query(fiscal_years::PREFIX).await?;
        items.iter().map(fiscal_years::parse).collect()
    }

    async fn fiscal_year(&self, id: FiscalYearId) -> Result<Option<FiscalYear>, StorageError> {
        let item = self.get(fiscal_years::sk(id)).await?;
        item.as_ref().map(fiscal_years::parse).transpose()
    }

    async fn update_fiscal_year(
        &self,
        read: &FiscalYear,
        updated: &FiscalYear,
    ) -> Result<(), UpdateError> {
        self.dynamodb
            .put_item()
            .table_name(&self.table_name)
            .set_item(Some(fiscal_years::item(&self.tenant_id, updated)))
            .condition_expression(fiscal_years::UNCHANGED)
            .set_expression_attribute_values(Some(fiscal_years::values(read)))
            .send()
            .await
            .map(|_| ())
            .map_err(|error| {
                if put_condition_failed(&error) {
                    UpdateError::Conflict
                } else {
                    UpdateError::Storage(storage_error(error))
                }
            })
    }
}

impl DynamoDbBooks {
    fn key(&self, sk: String) -> Item {
        Item::from([
            ("tenant_id".to_owned(), s(self.tenant_id.as_str())),
            ("sk".to_owned(), s(sk)),
        ])
    }

    /// The item with sort key `sk`, read strongly consistent so a request
    /// sees every write that returned before it.
    async fn get(&self, sk: String) -> Result<Option<Item>, StorageError> {
        let output = self
            .dynamodb
            .get_item()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk)))
            .consistent_read(true)
            .send()
            .await
            .map_err(storage_error)?;
        Ok(output.item)
    }

    /// Every item whose sort key starts with `prefix`, across every page.
    async fn query(&self, prefix: &str) -> Result<Vec<Item>, StorageError> {
        let mut items = Vec::new();
        let mut start = None;
        loop {
            let output = self
                .dynamodb
                .query()
                .table_name(&self.table_name)
                .key_condition_expression("tenant_id = :tenant_id AND begins_with(sk, :prefix)")
                .expression_attribute_values(":tenant_id", s(self.tenant_id.as_str()))
                .expression_attribute_values(":prefix", s(prefix))
                .consistent_read(true)
                .set_exclusive_start_key(start)
                .send()
                .await
                .map_err(storage_error)?;
            items.extend(output.items.unwrap_or_default());
            start = output.last_evaluated_key;
            if start.is_none() {
                return Ok(items);
            }
        }
    }
}

fn put_condition_failed(error: &SdkError<PutItemError, impl std::fmt::Debug>) -> bool {
    error
        .as_service_error()
        .is_some_and(PutItemError::is_conditional_check_failed_exception)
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
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::put_item::{PutItemError, PutItemInput, PutItemOutput};
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_sdk_dynamodb::types::AttributeValue;
    use aws_sdk_dynamodb::types::error::{
        ConditionalCheckFailedException, ResourceNotFoundException,
    };
    use aws_sdk_sts::error::ErrorMetadata;
    use aws_sdk_sts::operation::assume_role::{AssumeRoleError, AssumeRoleOutput};
    use aws_smithy_mocks::{
        MockResponseInterceptor, Rule, RuleBuilder, RuleMode, create_mock_http_client, mock,
        mock_client,
    };
    use chrono::DateTime;
    use domain::fiscal_year::ConsumptionTaxMethod;

    use super::*;

    const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/ledgy-dev-tenant";

    fn year(year: i32, method: ConsumptionTaxMethod) -> OpenFiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(year), method)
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

    /// A ledger whose STS calls answer `assume_roles` and whose DynamoDB calls
    /// answer `dynamodb`, both in order.
    fn ledger(
        assume_roles: &[&Rule],
        dynamodb: &[&Rule],
        tokens: &SessionTokens,
    ) -> DynamoDbLedger {
        let mut mocks = MockResponseInterceptor::new().rule_mode(RuleMode::Sequential);
        for rule in dynamodb {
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

    async fn books(dynamodb: &[&Rule]) -> DynamoDbBooks {
        let ledger = ledger(
            &[&assume_tenant_role("t-1", "t-1-session")],
            dynamodb,
            &SessionTokens::default(),
        );
        ledger.open(&access("t-1")).await.unwrap()
    }

    fn fiscal_year_item(year: &FiscalYear) -> Item {
        fiscal_years::item(&TenantId::new("t-1").unwrap(), year)
    }

    #[tokio::test]
    async fn reads_one_year_by_its_key_and_none_when_absent() {
        let stored: FiscalYear = year(2026, ConsumptionTaxMethod::General).into();
        let item = fiscal_year_item(&stored);
        let get = |sk: &'static str| {
            mock!(aws_sdk_dynamodb::Client::get_item).match_requests(move |req| {
                req.consistent_read() == Some(true)
                    && req.key()
                        == Some(&Item::from([
                            ("tenant_id".to_owned(), s("t-1")),
                            ("sk".to_owned(), s(sk)),
                        ]))
            })
        };
        let books = books(&[
            &get("FY#2026").then_output(move || {
                GetItemOutput::builder()
                    .set_item(Some(item.clone()))
                    .build()
            }),
            &get("FY#2025").then_output(|| GetItemOutput::builder().build()),
        ])
        .await;

        assert_eq!(
            books.fiscal_year(FiscalYearId::new(2026)).await,
            Ok(Some(stored))
        );
        assert_eq!(books.fiscal_year(FiscalYearId::new(2025)).await, Ok(None));
    }

    #[tokio::test]
    async fn lists_years_across_every_page() {
        let years: Vec<FiscalYear> = (2024..=2026)
            .map(|id| year(id, ConsumptionTaxMethod::Exempt).into())
            .collect();
        let items: Vec<Item> = years.iter().map(fiscal_year_item).collect();
        let first_page = items[..2].to_vec();
        let last_page = items[2..].to_vec();
        let last_key = Item::from([
            ("tenant_id".to_owned(), s("t-1")),
            ("sk".to_owned(), s("FY#2025")),
        ]);
        let page_key = last_key.clone();
        let query = |start: Option<Item>| {
            mock!(aws_sdk_dynamodb::Client::query).match_requests(move |req| {
                req.key_condition_expression()
                    == Some("tenant_id = :tenant_id AND begins_with(sk, :prefix)")
                    && req.expression_attribute_values()
                        == Some(&Item::from([
                            (":tenant_id".to_owned(), s("t-1")),
                            (":prefix".to_owned(), s("FY#")),
                        ]))
                    && req.exclusive_start_key() == start.as_ref()
            })
        };
        let books = books(&[
            &query(None).then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(first_page.clone()))
                    .set_last_evaluated_key(Some(page_key.clone()))
                    .build()
            }),
            &query(Some(last_key)).then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(last_page.clone()))
                    .build()
            }),
        ])
        .await;

        assert_eq!(books.fiscal_years().await, Ok(years));
    }

    #[tokio::test]
    async fn replaces_a_year_only_if_it_is_unchanged_since_the_read() {
        let read: FiscalYear = year(2026, ConsumptionTaxMethod::Simplified)
            .close(
                UserId::new("u-1").unwrap(),
                DateTime::from_timestamp(1, 0).unwrap(),
            )
            .into();
        let updated: FiscalYear = read
            .clone()
            .into_closed()
            .unwrap()
            .reopen(
                UserId::new("u-1").unwrap(),
                DateTime::from_timestamp(2, 0).unwrap(),
            )
            .into();
        let updated_item = fiscal_year_item(&updated);
        let put =
            || {
                let updated_item = updated_item.clone();
                mock!(aws_sdk_dynamodb::Client::put_item).match_requests(move |req| {
            req.item() == Some(&updated_item)
                && req.condition_expression()
                    == Some("size(closing_records) = :count AND consumption_tax_method = :method")
                && req.expression_attribute_values()
                    == Some(&Item::from([
                        (":count".to_owned(), AttributeValue::N("1".to_owned())),
                        (":method".to_owned(), s("simplified")),
                    ]))
            })
            };
        let changed = put().then_error(|| {
            PutItemError::ConditionalCheckFailedException(
                ConditionalCheckFailedException::builder().build(),
            )
        });
        let books = books(&[&put().then_output(written), &changed]).await;

        assert_eq!(books.update_fiscal_year(&read, &updated).await, Ok(()));
        assert_eq!(
            books.update_fiscal_year(&read, &updated).await,
            Err(UpdateError::Conflict)
        );
    }
}
