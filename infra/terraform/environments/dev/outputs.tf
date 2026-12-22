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
