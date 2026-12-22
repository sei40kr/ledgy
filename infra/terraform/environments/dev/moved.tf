# The stack lived in this root module before it moved to modules/ledgy.

moved {
  from = aws_apigatewayv2_api.mcp
  to   = module.ledgy.aws_apigatewayv2_api.mcp
}

moved {
  from = aws_apigatewayv2_authorizer.cognito
  to   = module.ledgy.aws_apigatewayv2_authorizer.cognito
}

moved {
  from = aws_apigatewayv2_integration.mcp
  to   = module.ledgy.aws_apigatewayv2_integration.mcp
}

moved {
  from = aws_apigatewayv2_route.mcp
  to   = module.ledgy.aws_apigatewayv2_route.mcp
}

moved {
  from = aws_apigatewayv2_route.well_known
  to   = module.ledgy.aws_apigatewayv2_route.well_known
}

moved {
  from = aws_apigatewayv2_stage.default
  to   = module.ledgy.aws_apigatewayv2_stage.default
}

moved {
  from = aws_cloudwatch_log_group.mcp
  to   = module.ledgy.aws_cloudwatch_log_group.mcp
}

moved {
  from = aws_cognito_user_pool.ledgy
  to   = module.ledgy.aws_cognito_user_pool.ledgy
}

moved {
  from = aws_cognito_user_pool_client.mcp
  to   = module.ledgy.aws_cognito_user_pool_client.mcp
}

moved {
  from = aws_cognito_user_pool_domain.ledgy
  to   = module.ledgy.aws_cognito_user_pool_domain.ledgy
}

moved {
  from = aws_dynamodb_table.ledgy
  to   = module.ledgy.aws_dynamodb_table.ledgy
}

moved {
  from = aws_iam_role.mcp
  to   = module.ledgy.aws_iam_role.mcp
}

moved {
  from = aws_iam_role.tenant
  to   = module.ledgy.aws_iam_role.tenant
}

moved {
  from = aws_iam_role_policy.mcp_assume_tenant
  to   = module.ledgy.aws_iam_role_policy.mcp_assume_tenant
}

moved {
  from = aws_iam_role_policy.tenant
  to   = module.ledgy.aws_iam_role_policy.tenant
}

moved {
  from = aws_iam_role_policy_attachment.mcp_logs
  to   = module.ledgy.aws_iam_role_policy_attachment.mcp_logs
}

moved {
  from = aws_lambda_function.mcp
  to   = module.ledgy.aws_lambda_function.mcp
}

moved {
  from = aws_lambda_permission.api_gateway
  to   = module.ledgy.aws_lambda_permission.api_gateway
}

moved {
  from = aws_s3_bucket.supporting_documents
  to   = module.ledgy.aws_s3_bucket.supporting_documents
}

moved {
  from = aws_s3_bucket_public_access_block.supporting_documents
  to   = module.ledgy.aws_s3_bucket_public_access_block.supporting_documents
}

moved {
  from = random_id.suffix
  to   = module.ledgy.random_id.suffix
}
