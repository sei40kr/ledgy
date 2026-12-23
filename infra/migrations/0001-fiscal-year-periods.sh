#!/usr/bin/env bash
# Moves every fiscal year item keyed by its calendar year (`FY#<year>`) to a
# UUID key (`FY#<uuid>`) with a period of January to December, and claims the
# period's twelve months (`FYM#YYYY-MM`). Each year moves in one
# TransactWriteItems, which deletes the old item only if it is unchanged.
#
# Usage: 0001-fiscal-year-periods.sh <env> [--apply]
# Without --apply it prints each transaction instead of writing it.
set -euo pipefail

env=${1:?usage: $0 <env> [--apply]}
apply=${2:-}
table="ledgy-$env"
region=ap-northeast-1

aws dynamodb scan --region "$region" --table-name "$table" \
  --filter-expression 'begins_with(sk, :p)' \
  --expression-attribute-values '{":p":{"S":"FY#"}}' --output json |
  jq -c '.Items[] | select(.sk.S | test("^FY#[0-9]{4}$"))' |
  while read -r item; do
    id=$(cat /proc/sys/kernel/random/uuid)
    items=$(jq -c --arg table "$table" --arg id "$id" '
      (.sk.S | ltrimstr("FY#")) as $year
      | .tenant_id as $tenant
      | [
          { Put: {
              TableName: $table,
              Item: (. + {
                sk: { S: ("FY#" + $id) },
                first_day: { S: ($year + "-01-01") },
                last_day: { S: ($year + "-12-31") }
              }),
              ConditionExpression: "attribute_not_exists(sk)"
          } }
        ]
        + [ range(1; 13) | { Put: {
              TableName: $table,
              Item: {
                tenant_id: $tenant,
                sk: { S: ("FYM#" + $year + "-" + (if . < 10 then "0" else "" end) + tostring) },
                fiscal_year_id: { S: $id }
              },
              ConditionExpression: "attribute_not_exists(sk)"
          } } ]
        + [
          { Delete: {
              TableName: $table,
              Key: { tenant_id: $tenant, sk: .sk },
              ConditionExpression: "size(closing_records) = :count AND consumption_tax_method = :method",
              ExpressionAttributeValues: {
                ":count": { N: (.closing_records.L | length | tostring) },
                ":method": .consumption_tax_method
              }
          } }
        ]' <<<"$item")
    echo "$(jq -r '.tenant_id.S + " " + .sk.S' <<<"$item") -> FY#$id"
    if [[ $apply == --apply ]]; then
      aws dynamodb transact-write-items --region "$region" --transact-items "$items"
    else
      jq . <<<"$items"
    fi
  done
