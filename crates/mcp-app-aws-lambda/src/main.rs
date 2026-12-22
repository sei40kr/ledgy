#[tokio::main]
async fn main() -> Result<(), lambda_http::Error> {
    let config = mcp_adapter::Config {
        oauth_issuer: std::env::var("LEDGY_OAUTH_ISSUER")?,
    };
    let aws = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let ledger = aws_adapter::DynamoDbLedger::new(
        &aws,
        std::env::var("LEDGY_TENANT_ROLE_ARN")?,
        std::env::var("LEDGY_TABLE_NAME")?,
        std::env::var("LEDGY_DOCUMENTS_BUCKET")?,
    );
    let directory =
        aws_adapter::CognitoTenantDirectory::new(&aws, std::env::var("LEDGY_USER_POOL_ID")?);
    lambda_http::run(mcp_adapter::router(config, ledger, directory)).await
}
