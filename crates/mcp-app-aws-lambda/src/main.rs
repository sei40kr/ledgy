#[tokio::main]
async fn main() -> Result<(), lambda_http::Error> {
    let config = mcp_adapter::Config {
        oauth_issuer: std::env::var("LEDGY_OAUTH_ISSUER")?,
    };
    lambda_http::run(mcp_adapter::router(config)).await
}
