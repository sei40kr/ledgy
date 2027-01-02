# The role that .github/workflows/deploy.yml applies environments/prd with.
# It is a stack of its own so that a deploy cannot change its own permissions.

terraform {
  required_version = ">= 1.10"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    bucket       = "ledgy-tfstate"
    key          = "github-deploy/terraform.tfstate"
    region       = "ap-northeast-1"
    encrypt      = true
    use_lockfile = true
  }
}

provider "aws" {
  region = "ap-northeast-1"
  default_tags {
    tags = { Project = "ledgy", Environment = "prd" }
  }
}

data "aws_caller_identity" "current" {}

# The provider is account-wide and managed by another project's state.
data "aws_iam_openid_connect_provider" "github" {
  url = "https://token.actions.githubusercontent.com"
}

data "aws_cognito_user_pools" "prd" {
  name = "ledgy-prd"
}

locals {
  account      = data.aws_caller_identity.current.account_id
  state_bucket = "arn:aws:s3:::ledgy-tfstate"
}

resource "aws_iam_role" "github_deploy" {
  name = "ledgy-github-deploy"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Principal = { Federated = data.aws_iam_openid_connect_provider.github.arn }
      Action    = "sts:AssumeRoleWithWebIdentity"
      Condition = {
        StringEquals = {
          "token.actions.githubusercontent.com:aud" = "sts.amazonaws.com"
          # GitHub puts the immutable owner and repository IDs in the subject of this repository's tokens.
          "token.actions.githubusercontent.com:sub" = "repo:sei40kr@11665236/ledgy@1288598818:environment:production"
        }
      }
    }]
  })
}

# It can neither read the books and the supporting documents nor delete the table, the bucket, or the user pool.
resource "aws_iam_role_policy" "deploy" {
  name = "deploy-prd"
  role = aws_iam_role.github_deploy.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "ListState"
        Effect   = "Allow"
        Action   = "s3:ListBucket"
        Resource = local.state_bucket
      },
      {
        Sid      = "WriteState"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:PutObject"]
        Resource = ["${local.state_bucket}/prd/terraform.tfstate", "${local.state_bucket}/prd/terraform.tfstate.tflock"]
      },
      {
        Sid      = "ReleaseStateLock"
        Effect   = "Allow"
        Action   = "s3:DeleteObject"
        Resource = "${local.state_bucket}/prd/terraform.tfstate.tflock"
      },
      {
        Sid      = "Lambda"
        Effect   = "Allow"
        Action   = "lambda:*"
        Resource = "arn:aws:lambda:ap-northeast-1:${local.account}:function:ledgy-prd-*"
      },
      {
        Sid    = "HttpApi"
        Effect = "Allow"
        Action = "apigateway:*"
        Resource = [
          "arn:aws:apigateway:ap-northeast-1::/apis",
          "arn:aws:apigateway:ap-northeast-1::/apis/*",
          "arn:aws:apigateway:ap-northeast-1::/tags/*",
        ]
      },
      {
        Sid      = "Logs"
        Effect   = "Allow"
        Action   = "logs:*"
        Resource = "arn:aws:logs:ap-northeast-1:${local.account}:log-group:/aws/lambda/ledgy-prd-*"
      },
      {
        Sid      = "DescribeUnscoped"
        Effect   = "Allow"
        Action   = ["logs:DescribeLogGroups", "cognito-idp:DescribeUserPoolDomain"]
        Resource = "*"
      },
      {
        Sid    = "UserPool"
        Effect = "Allow"
        Action = [
          "cognito-idp:DescribeUserPool",
          "cognito-idp:GetUserPoolMfaConfig",
          "cognito-idp:UpdateUserPool",
          "cognito-idp:SetUserPoolMfaConfig",
          "cognito-idp:DescribeUserPoolClient",
          "cognito-idp:CreateUserPoolClient",
          "cognito-idp:UpdateUserPoolClient",
          "cognito-idp:DeleteUserPoolClient",
          "cognito-idp:ListTagsForResource",
          "cognito-idp:TagResource",
          "cognito-idp:UntagResource",
        ]
        Resource = data.aws_cognito_user_pools.prd.arns
      },
      {
        Sid    = "Table"
        Effect = "Allow"
        Action = [
          "dynamodb:Describe*",
          "dynamodb:ListTagsOfResource",
          "dynamodb:TagResource",
          "dynamodb:UntagResource",
          "dynamodb:UpdateContinuousBackups",
          "dynamodb:UpdateTable",
          "dynamodb:UpdateTimeToLive",
        ]
        Resource = "arn:aws:dynamodb:ap-northeast-1:${local.account}:table/ledgy-prd"
      },
      {
        Sid    = "SupportingDocumentsBucket"
        Effect = "Allow"
        Action = [
          "s3:GetBucket*",
          "s3:Get*Configuration",
          "s3:ListBucket",
          "s3:ListTagsForResource",
          "s3:PutBucket*",
          "s3:Put*Configuration",
          "s3:TagResource",
          "s3:UntagResource",
        ]
        Resource = "arn:aws:s3:::ledgy-prd-supporting-documents-*"
      },
      {
        Sid    = "Roles"
        Effect = "Allow"
        Action = [
          "iam:GetRole",
          "iam:CreateRole",
          "iam:UpdateRole",
          "iam:DeleteRole",
          "iam:UpdateAssumeRolePolicy",
          "iam:TagRole",
          "iam:UntagRole",
          "iam:ListRolePolicies",
          "iam:GetRolePolicy",
          "iam:PutRolePolicy",
          "iam:DeleteRolePolicy",
          "iam:ListAttachedRolePolicies",
          "iam:AttachRolePolicy",
          "iam:DetachRolePolicy",
          "iam:ListInstanceProfilesForRole",
        ]
        Resource = "arn:aws:iam::${local.account}:role/ledgy-prd-*"
      },
      {
        Sid       = "PassRoleToLambda"
        Effect    = "Allow"
        Action    = "iam:PassRole"
        Resource  = "arn:aws:iam::${local.account}:role/ledgy-prd-*"
        Condition = { StringEquals = { "iam:PassedToService" = "lambda.amazonaws.com" } }
      },
    ]
  })
}

output "role_arn" {
  value = aws_iam_role.github_deploy.arn
}
