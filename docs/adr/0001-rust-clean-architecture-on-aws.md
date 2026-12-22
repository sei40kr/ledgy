# Rust, Clean Architecture, and an MCP adapter on AWS

Ledgy is a Rust Cargo workspace laid out as Clean Architecture. Dependencies point inward: `domain` ← `application` (usecases and port traits) ← adapters. The MCP server is one inbound adapter among others, and a future screen is another inbound adapter that calls the same usecases.

Ledgy runs on AWS. API Gateway fronts a Lambda function that serves MCP as stateless Streamable HTTP with JSON responses. DynamoDB holds the books, S3 holds supporting document files, and Terraform provisions every resource. A Cognito User Pool is the OAuth authorization server. MCP clients such as Claude.ai use one pre-registered app client, so the user enters its client ID in the connector settings.
