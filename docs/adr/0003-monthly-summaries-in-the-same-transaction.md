# Monthly summaries update in the same DynamoDB transaction

Each write to a transaction runs as one `TransactWriteItems` call. The call appends the revision, updates the transaction header, and applies the delta to the monthly summaries. A ledger or a trial balance therefore matches the transactions as soon as the write returns.

The monthly summary is one item per tenant and month, holding the debit and credit totals of every account title, one top-level number attribute per account title and side: DynamoDB cannot update a path inside a map that does not exist yet, so a month's first write could not add to a nested map. A write adds to the summary of each month it changes: the old and the new month, and the last month of the fiscal year when it carries the system transaction of the household apportionments. Such a write also conditions on every month of the year (ADR 0006). The 100-action limit of `TransactWriteItems` therefore does not bound the number of lines. Concurrent writes to the same month conflict, and the losing write retries.

Writes are idempotent. The client chooses the transaction ID, and creation is a conditional put on `attribute_not_exists`. An update or a delete names the revision it was based on, and the write fails if that revision is no longer current.
