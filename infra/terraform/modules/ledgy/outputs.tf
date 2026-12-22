output "mcp_url" {
  value = "${aws_apigatewayv2_api.mcp.api_endpoint}/mcp"
}

output "oauth_client_id" {
  value = aws_cognito_user_pool_client.mcp.id
}

output "user_pool_id" {
  value = aws_cognito_user_pool.ledgy.id
}

output "oauth_issuer" {
  value = local.issuer
}

output "table_name" {
  value = aws_dynamodb_table.ledgy.name
}

output "supporting_documents_bucket" {
  value = aws_s3_bucket.supporting_documents.bucket
}

output "tenant_role_arn" {
  value = aws_iam_role.tenant.arn
}
