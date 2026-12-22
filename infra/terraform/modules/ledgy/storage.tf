resource "aws_dynamodb_table" "ledgy" {
  name         = "ledgy-${var.environment}"
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "tenant_id"
  range_key    = "sk"

  attribute {
    name = "tenant_id"
    type = "S"
  }

  attribute {
    name = "sk"
    type = "S"
  }

  attribute {
    name = "live_date_id"
    type = "S"
  }

  # Live transactions by date and then ID. Only a live transaction's item carries live_date_id.
  global_secondary_index {
    name            = "live_by_date"
    projection_type = "ALL"

    key_schema {
      attribute_name = "tenant_id"
      key_type       = "HASH"
    }

    key_schema {
      attribute_name = "live_date_id"
      key_type       = "RANGE"
    }
  }

  point_in_time_recovery {
    enabled = true
  }
}

resource "aws_s3_bucket" "supporting_documents" {
  bucket = "ledgy-${var.environment}-supporting-documents-${random_id.suffix.hex}"
}

resource "aws_s3_bucket_public_access_block" "supporting_documents" {
  bucket                  = aws_s3_bucket.supporting_documents.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_iam_role" "tenant" {
  name = "ledgy-${var.environment}-tenant"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Principal = { AWS = aws_iam_role.mcp.arn }
      Action    = ["sts:AssumeRole", "sts:TagSession"]
      Condition = { StringLike = { "aws:RequestTag/tenant_id" = "?*" } }
    }]
  })
}

resource "aws_iam_role_policy" "tenant" {
  name = "tenant-scoped-books"
  role = aws_iam_role.tenant.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect = "Allow"
        Action = [
          "dynamodb:GetItem",
          "dynamodb:BatchGetItem",
          "dynamodb:Query",
          "dynamodb:PutItem",
          "dynamodb:UpdateItem",
          "dynamodb:ConditionCheckItem",
        ]
        Resource  = [aws_dynamodb_table.ledgy.arn, "${aws_dynamodb_table.ledgy.arn}/index/*"]
        Condition = { "ForAllValues:StringEquals" = { "dynamodb:LeadingKeys" = ["$${aws:PrincipalTag/tenant_id}"] } }
      },
      {
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:PutObject"]
        Resource = "${aws_s3_bucket.supporting_documents.arn}/$${aws:PrincipalTag/tenant_id}/*"
      },
    ]
  })
}

resource "aws_iam_role_policy" "mcp_assume_tenant" {
  name = "assume-tenant-role"
  role = aws_iam_role.mcp.id
  policy = jsonencode({
    Version   = "2012-10-17"
    Statement = [{ Effect = "Allow", Action = ["sts:AssumeRole", "sts:TagSession"], Resource = aws_iam_role.tenant.arn }]
  })
}
