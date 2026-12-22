terraform {
  required_version = ">= 1.10"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
    random = {
      source  = "hashicorp/random"
      version = "~> 3.6"
    }
  }
}

data "aws_region" "current" {}

resource "random_id" "suffix" {
  byte_length = 3
}

resource "aws_cognito_user_pool" "ledgy" {
  name = "ledgy-${var.environment}"

  admin_create_user_config {
    allow_admin_create_user_only = true
  }
}

resource "aws_cognito_user_pool_domain" "ledgy" {
  domain       = "ledgy-${var.environment}-${random_id.suffix.hex}"
  user_pool_id = aws_cognito_user_pool.ledgy.id
}

resource "aws_cognito_user_pool_client" "mcp" {
  name         = "mcp"
  user_pool_id = aws_cognito_user_pool.ledgy.id

  generate_secret                      = false
  allowed_oauth_flows_user_pool_client = true
  allowed_oauth_flows                  = ["code"]
  allowed_oauth_scopes                 = ["openid", "profile"]
  supported_identity_providers         = ["COGNITO"]
  callback_urls                        = var.oauth_callback_urls
  explicit_auth_flows                  = ["ALLOW_REFRESH_TOKEN_AUTH", "ALLOW_ADMIN_USER_PASSWORD_AUTH"]
  prevent_user_existence_errors        = "ENABLED"
}

locals {
  issuer = "https://cognito-idp.${data.aws_region.current.region}.amazonaws.com/${aws_cognito_user_pool.ledgy.id}"
}

resource "aws_iam_role" "mcp" {
  name = "ledgy-${var.environment}-mcp"
  assume_role_policy = jsonencode({
    Version   = "2012-10-17"
    Statement = [{ Effect = "Allow", Principal = { Service = "lambda.amazonaws.com" }, Action = "sts:AssumeRole" }]
  })
}

resource "aws_iam_role_policy_attachment" "mcp_logs" {
  role       = aws_iam_role.mcp.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AWSLambdaBasicExecutionRole"
}

# list_tenants names each tenant by its group's description.
resource "aws_iam_role_policy" "mcp_get_group" {
  name = "get-tenant-group"
  role = aws_iam_role.mcp.id
  policy = jsonencode({
    Version   = "2012-10-17"
    Statement = [{ Effect = "Allow", Action = "cognito-idp:GetGroup", Resource = aws_cognito_user_pool.ledgy.arn }]
  })
}

resource "aws_cloudwatch_log_group" "mcp" {
  name              = "/aws/lambda/ledgy-${var.environment}-mcp"
  retention_in_days = 14
}

resource "aws_lambda_function" "mcp" {
  function_name    = "ledgy-${var.environment}-mcp"
  role             = aws_iam_role.mcp.arn
  runtime          = "provided.al2023"
  architectures    = ["x86_64"]
  handler          = "bootstrap"
  filename         = var.lambda_zip
  source_code_hash = filebase64sha256(var.lambda_zip)
  memory_size      = 256
  timeout          = 15

  environment {
    variables = {
      LEDGY_OAUTH_ISSUER     = local.issuer
      LEDGY_TABLE_NAME       = aws_dynamodb_table.ledgy.name
      LEDGY_TENANT_ROLE_ARN  = aws_iam_role.tenant.arn
      LEDGY_DOCUMENTS_BUCKET = aws_s3_bucket.supporting_documents.bucket
      LEDGY_USER_POOL_ID     = aws_cognito_user_pool.ledgy.id
    }
  }

  depends_on = [aws_cloudwatch_log_group.mcp, aws_iam_role_policy_attachment.mcp_logs]
}

resource "aws_apigatewayv2_api" "mcp" {
  name          = "ledgy-${var.environment}-mcp"
  protocol_type = "HTTP"
}

resource "aws_apigatewayv2_authorizer" "cognito" {
  api_id           = aws_apigatewayv2_api.mcp.id
  name             = "cognito"
  authorizer_type  = "JWT"
  identity_sources = ["$request.header.Authorization"]
  jwt_configuration {
    issuer   = local.issuer
    audience = [aws_cognito_user_pool_client.mcp.id]
  }
}

resource "aws_apigatewayv2_integration" "mcp" {
  api_id                 = aws_apigatewayv2_api.mcp.id
  integration_type       = "AWS_PROXY"
  integration_uri        = aws_lambda_function.mcp.invoke_arn
  payload_format_version = "2.0"
}

resource "aws_apigatewayv2_route" "mcp" {
  api_id             = aws_apigatewayv2_api.mcp.id
  route_key          = "ANY /mcp"
  target             = "integrations/${aws_apigatewayv2_integration.mcp.id}"
  authorization_type = "JWT"
  authorizer_id      = aws_apigatewayv2_authorizer.cognito.id
}

# OAuth discovery documents are public by definition.
resource "aws_apigatewayv2_route" "well_known" {
  api_id    = aws_apigatewayv2_api.mcp.id
  route_key = "GET /.well-known/{proxy+}"
  target    = "integrations/${aws_apigatewayv2_integration.mcp.id}"
}

resource "aws_apigatewayv2_stage" "default" {
  api_id      = aws_apigatewayv2_api.mcp.id
  name        = "$default"
  auto_deploy = true
}

resource "aws_lambda_permission" "api_gateway" {
  statement_id  = "AllowApiGateway"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.mcp.function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${aws_apigatewayv2_api.mcp.execution_arn}/*/*"
}
