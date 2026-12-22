# Tenant isolation with Cognito groups and STS session tags

IAM enforces tenant isolation in DynamoDB, so a bug in the application cannot read or write another tenant's items.

Each tenant is a Cognito group whose name is the tenant ID. Members are added to and removed from groups in the AWS console. The API Gateway JWT authorizer validates the access token. Every usecase refuses a tenant ID that is not in the token's `cognito:groups` claim. The DynamoDB adapter then calls STS `AssumeRole` with a `tenant_id` session tag, and it reads and writes DynamoDB only with those credentials. The role's policy allows only items whose partition key matches `${aws:PrincipalTag/tenant_id}`, through the `dynamodb:LeadingKeys` condition.

A member removed from a group keeps access until the access token expires.
