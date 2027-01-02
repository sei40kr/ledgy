#!/usr/bin/env python3
"""Moves every fiscal year keyed by its calendar year (`FY#<year>`) to a UUID key.

The year gets a period of January to December and a claim on each of its months
(`FYM#<YYYY-MM>`), and its system transactions move to the IDs derived from the
UUID. Each year moves in one TransactWriteItems that lands only if nothing
changed since it was read, so a run that fails partway can be run again. Run it
with no Lambda of the earlier version serving requests.

Usage: 0001-fiscal-year-periods.py <env> [--apply]
Without --apply it prints each transaction instead of writing it.
"""

import json
import re
import subprocess
import sys
import uuid

REGION = "ap-northeast-1"
# `SYSTEM_TRANSACTIONS` and the sources of `system_transaction_id` in aws-adapter.
SYSTEM_TRANSACTIONS = uuid.UUID("5d1b3c0e-7f42-4a6b-9e58-c2a7146fd093")
SOURCES = ["householdApportionment", "depreciation"]


def aws(*arguments):
    command = ["aws", "dynamodb", *arguments, "--region", REGION, "--output", "json"]
    output = subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout
    return json.loads(output) if output.strip() else {}


def system_transaction_id(tenant_id, fiscal_year, source):
    return str(uuid.uuid5(SYSTEM_TRANSACTIONS, f"{tenant_id}/{fiscal_year}/{source}"))


def put(table, item):
    return {
        "Put": {
            "TableName": table,
            "Item": item,
            "ConditionExpression": "attribute_not_exists(sk)",
        }
    }


def unchanged(item, unversioned, values):
    """The condition that holds while `item` is as read."""
    if "version" in item:
        return {
            "ConditionExpression": "version = :version",
            "ExpressionAttributeValues": {":version": item["version"]},
        }
    return {
        "ConditionExpression": " AND ".join(["attribute_not_exists(version)", *unversioned]),
        **({"ExpressionAttributeValues": values} if values else {}),
    }


def system_transaction_moves(table, tenant_id, year, fiscal_year_id):
    for source in SOURCES:
        old_id = system_transaction_id(tenant_id, year, source)
        new_id = system_transaction_id(tenant_id, fiscal_year_id, source)
        key = {"tenant_id": {"S": tenant_id}, "sk": {"S": f"TX#{old_id}"}}
        item = aws(
            "get-item", "--table-name", table, "--key", json.dumps(key), "--consistent-read"
        ).get("Item")
        target = {"TableName": table, "Key": key}
        if item is None:
            absent = {"ConditionExpression": "attribute_not_exists(sk)"}
            yield {"ConditionCheck": {**target, **absent}}
            continue
        moved = {**item, "sk": {"S": f"TX#{new_id}"}}
        if "live_date_id" in item:
            moved["live_date_id"] = {"S": f"{item['date']['S']}#{new_id}"}
        yield put(table, moved)
        as_read = unchanged(item, ["attribute_exists(sk)"], {})
        yield {"Delete": {**target, **as_read}}


def year_move(table, item, fiscal_year_id):
    tenant_id, year = item["tenant_id"]["S"], item["sk"]["S"].removeprefix("FY#")
    moved = {
        **item,
        "sk": {"S": f"FY#{fiscal_year_id}"},
        "first_day": {"S": f"{year}-01-01"},
        "last_day": {"S": f"{year}-12-31"},
    }
    claims = [
        {
            "tenant_id": item["tenant_id"],
            "sk": {"S": f"FYM#{year}-{month:02}"},
            "fiscal_year_id": {"S": fiscal_year_id},
        }
        for month in range(1, 13)
    ]
    as_read = unchanged(
        item,
        ["size(closing_records) = :count", "consumption_tax_method = :method"],
        {
            ":count": {"N": str(len(item["closing_records"]["L"]))},
            ":method": item["consumption_tax_method"],
        },
    )
    key = {"tenant_id": item["tenant_id"], "sk": item["sk"]}
    return [
        put(table, moved),
        *(put(table, claim) for claim in claims),
        {"Delete": {"TableName": table, "Key": key, **as_read}},
        *system_transaction_moves(table, tenant_id, year, fiscal_year_id),
    ]


def main():
    arguments = sys.argv[1:]
    if not arguments or arguments[0].startswith("-") or arguments[1:] not in ([], ["--apply"]):
        sys.exit(__doc__)
    table = f"ledgy-{arguments[0]}"
    years = aws(
        "scan", "--table-name", table, "--consistent-read",
        "--filter-expression", "begins_with(sk, :prefix)",
        "--expression-attribute-values", json.dumps({":prefix": {"S": "FY#"}}),
    )["Items"]
    for item in years:
        if not re.fullmatch(r"FY#\d{4}", item["sk"]["S"]):
            continue
        fiscal_year_id = str(uuid.uuid4())
        actions = year_move(table, item, fiscal_year_id)
        print(f"{item['tenant_id']['S']} {item['sk']['S']} -> FY#{fiscal_year_id}")
        if arguments[1:]:
            aws("transact-write-items", "--transact-items", json.dumps(actions))
        else:
            print(json.dumps(actions, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
