#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/environments/${1:-dev}"
export AWS_REGION="${AWS_REGION:-$(terraform output -raw region 2>/dev/null || echo ap-northeast-1)}"

role=$(terraform output -raw tenant_role_arn)
bucket=$(terraform output -raw supporting_documents_bucket)
table=$(aws dynamodb describe-table --table-name "$(terraform output -raw table_name)" --query Table.TableArn --output text)
failed=0

expect() {
	local want=$1 label=$2 action=$3 resource=$4 leading_keys=${5:-}
	local ctx=(--context-entries "ContextKeyName=aws:PrincipalTag/tenant_id,ContextKeyValues=t-a,ContextKeyType=string")
	if [ -n "$leading_keys" ]; then
		ctx+=("ContextKeyName=dynamodb:LeadingKeys,ContextKeyValues=$leading_keys,ContextKeyType=stringList")
	fi
	local got
	got=$(aws iam simulate-principal-policy --policy-source-arn "$role" --action-names "$action" \
		--resource-arns "$resource" "${ctx[@]}" --query 'EvaluationResults[0].EvalDecision' --output text)
	if [ "$got" = "$want" ]; then
		printf 'ok    %s\n' "$label"
	else
		printf 'FAIL  %s: want %s, got %s\n' "$label" "$want" "$got"
		failed=1
	fi
}

expect allowed "GetItem on its own tenant" dynamodb:GetItem "$table" t-a
expect allowed "PutItem on its own tenant" dynamodb:PutItem "$table" t-a
expect implicitDeny "GetItem on another tenant" dynamodb:GetItem "$table" t-b
expect implicitDeny "Query spanning two tenants" dynamodb:Query "$table" "t-a,t-b"
expect allowed "Query on an index for its own tenant" dynamodb:Query "$table/index/live_by_date" t-a
expect implicitDeny "Query on an index for another tenant" dynamodb:Query "$table/index/live_by_date" t-b
expect implicitDeny "Scan" dynamodb:Scan "$table"
expect implicitDeny "DeleteItem on its own tenant" dynamodb:DeleteItem "$table" t-a
expect allowed "GetObject under its own prefix" s3:GetObject "arn:aws:s3:::$bucket/t-a/doc.pdf"
expect implicitDeny "GetObject under another prefix" s3:GetObject "arn:aws:s3:::$bucket/t-b/doc.pdf"
expect implicitDeny "DeleteObject under its own prefix" s3:DeleteObject "arn:aws:s3:::$bucket/t-a/doc.pdf"

exit "$failed"
