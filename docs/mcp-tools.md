<!-- Generated from crates/mcp-adapter. Do not edit; run `UPDATE_DOCS=1 cargo test -p mcp-adapter tool_reference`. -->

# MCP tools

Every tool the MCP server at `/mcp` serves, with the arguments it takes. `GLOSSARY.md` defines the domain terms.

A tool answers with JSON text. A business refusal is a tool result flagged `isError`, worded in Japanese. So is a missing argument or one of the wrong type, worded in English. An argument whose value cannot be read, such as a malformed ID or date, is a JSON-RPC `invalid params` error.

## Tenants

### `list_tenants`

List the tenants (sets of books) the signed-in user is a member of, each with its tenantId and its name (null when it has none).

Takes no arguments.

## Fiscal years

### `close_fiscal_year`

Close an open fiscal year so its transactions can no longer change. The closing is recorded with the user and the time.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |

### `create_fiscal_year`

Create a fiscal year in a tenant's books, open and with the given consumption tax method.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |
| `consumptionTaxMethod` | `exempt`, `general`, `simplified`, `twoTenthsSpecial` | yes | How the business stands toward consumption tax for the year. |

### `list_fiscal_years`

List every fiscal year of a tenant's books, oldest first, with its consumption tax method, whether it is closed, and every closing and reopening.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books). |

### `reopen_fiscal_year`

Reopen a closed fiscal year so its transactions can change again. The reopening is recorded with the user and the time.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |

### `set_consumption_tax_method`

Set the consumption tax method of an open fiscal year.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |
| `consumptionTaxMethod` | `exempt`, `general`, `simplified`, `twoTenthsSpecial` | yes | How the business stands toward consumption tax for the year. |

## Account titles

### `add_account_title`

Add an account title of the tenant's own, with the 青色申告決算書 line it is reported on and its default tax category. The server issues its ID.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to add the account title to. |
| `name` | string | yes | The name, which no standard account title and no other account title of the tenant has. |
| `category` | `asset`, `liability`, `equity`, `revenue`, `expense` | yes | What the account title records. |
| `line` | string | yes | The line of the 青色申告決算書 (一般用) the account title is reported on, one its category allows: asset takes depreciation, balanceSheet, ownerDrawings; liability takes balanceSheet, ownerContributions; equity takes capital; revenue takes sales, householdConsumption, miscIncome; expense takes purchases, taxesAndDues, packingAndFreight, utilities, travel, communication, advertising, entertainment, insurance, repairs, supplies, depreciationExpense, welfare, wages, outsourcing, interestAndDiscount, rent, badDebts, otherExpenses, miscExpenses, familyEmployeeSalary. |
| `defaultTaxCategory` | `taxable10`, `taxable8`, `nonTaxable`, `taxExempt`, `outOfScope` | no | The tax category a side booked to the account title takes when given none. An asset, a revenue, or an expense must name one, and only a revenue may take taxExempt. A liability or equity takes none. |

### `delete_account_title`

Delete one of the tenant's own account titles. A standard account title, or one a transaction uses, cannot be deleted.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the account title belongs to. |
| `accountTitleId` | string | yes | The ID of one of the tenant's own account titles. |

### `list_account_titles`

List the account titles a tenant books to: the standard ones every tenant shares, in chart order, then the tenant's own.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books). |

### `rename_account_title`

Rename one of the tenant's own account titles. A standard account title, or one a transaction uses, cannot be renamed.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the account title belongs to. |
| `accountTitleId` | string | yes | The ID of one of the tenant's own account titles. |
| `name` | string | yes | The new name, which no standard account title and no other account title of the tenant has. |

## Partners

### `create_partner`

Create a partner, a business or person the tenant trades with. The server issues its ID.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to create the partner in. |
| `name` | string | yes | The name, which no other partner of the tenant has. |

### `delete_partner`

Delete a partner. One a transaction names cannot be deleted.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the partner belongs to. |
| `partnerId` | string | yes | The partner's ID, as create_partner or list_partners returned it. |

### `list_partners`

List the tenant's partners by name.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books). |

### `rename_partner`

Rename a partner. One a transaction names cannot be renamed.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the partner belongs to. |
| `partnerId` | string | yes | The partner's ID, as create_partner or list_partners returned it. |
| `name` | string | yes | The new name, which no other partner of the tenant has. |

## Tags

### `create_tag`

Create a tag, a label that groups the tenant's transactions. The server issues its ID.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to create the tag in. |
| `name` | string | yes | The name, which no other tag of the tenant has. |

### `delete_tag`

Delete a tag. One a transaction names cannot be deleted.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the tag belongs to. |
| `tagId` | string | yes | The tag's ID, as create_tag or list_tags returned it. |

### `list_tags`

List the tenant's tags by name.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books). |

### `rename_tag`

Rename a tag. One a transaction names cannot be renamed.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the tag belongs to. |
| `tagId` | string | yes | The tag's ID, as create_tag or list_tags returned it. |
| `name` | string | yes | The new name, which no other tag of the tenant has. |

## Supporting documents

### `delete_supporting_document`

Delete a supporting document. One a transaction references cannot be deleted. Its file is kept and stays downloadable.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the supporting document belongs to. |
| `supportingDocumentId` | string | yes | The supporting document's ID, as request_supporting_document_upload returned it. |

### `get_supporting_document_download_url`

Get a signed URL that downloads a supporting document's file with GET before expiresAt, a few minutes away. A deleted supporting document stays downloadable, since earlier revisions of transactions reference it.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the supporting document belongs to. |
| `supportingDocumentId` | string | yes | The supporting document's ID, as request_supporting_document_upload returned it. |

### `list_supporting_documents`

List the tenant's supporting documents, oldest upload first.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books). |

### `register_supporting_document`

Register a file sent to the uploadUrl of request_supporting_document_upload as a supporting document, once the stored file has the size and content type the upload asked for. Calling it again after it succeeded returns the same supporting document.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the supporting document belongs to. |
| `supportingDocumentId` | string | yes | The supporting document's ID, as request_supporting_document_upload returned it. |

### `request_supporting_document_upload`

Start uploading a supporting document, a file such as a receipt or an invoice: a PDF, JPEG, PNG, or WebP of at most 20 MiB. Returns the new supportingDocumentId and a signed uploadUrl. Send the file's bytes to uploadUrl with the returned method and exactly the returned headers before expiresAt, then call register_supporting_document. The URL stores only a file of this size and content type, and only once.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to upload the file to. |
| `fileName` | string | yes | The file's name, such as 領収書.pdf. |
| `contentType` | string | yes | The file's media type: application/pdf, image/jpeg, image/png, or image/webp. |
| `size` | integer from 1 to 20971520 | yes | The file's size in bytes. The upload must send exactly this many. |

## Transactions

### `delete_transaction`

Delete a transaction. Nothing is erased: the deletion is recorded as the next revision, and the transaction stops counting toward the books. Its date must fall in an open fiscal year.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the transaction belongs to. |
| `transactionId` | string | yes | The transaction's ID. |
| `baseRevision` | integer, at least 1 | yes | The revision the deletion is based on: the transaction's current revision when it was last read. The deletion is refused if another change made a later one current. |

### `get_transaction`

Get a transaction, live or deleted, with every revision: what each recorded, who recorded it and when, and whether it recorded, updated, or deleted the transaction.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the transaction belongs to. |
| `transactionId` | string | yes | The transaction's ID. |

### `list_transactions`

List live transactions by date and then ID, optionally only those between two dates or with a side on an account title, naming a partner, or naming a tag. When more remain, nextCursor continues the list. A transaction just written may take a moment to appear.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to list. |
| `accountTitleId` | string | no | Only transactions with a side on this account title. |
| `cursor` | string | no | The nextCursor of the previous page, to continue from where it ended. |
| `from` | string | no | The first date, YYYY-MM-DD, inclusive. |
| `limit` | integer from 1 to 200 | no | The most transactions to return, 50 when omitted. |
| `partnerId` | string | no | Only transactions that name this partner. |
| `tagId` | string | no | Only transactions that name this tag. |
| `to` | string | no | The last date, YYYY-MM-DD, inclusive. |

### `record_transaction`

Record a transaction: lines whose debit and credit totals are equal, dated in an open fiscal year, optionally naming partners, tags, and the supporting documents that evidence it. A side without a tax category takes its account title's default. Returns the transaction at revision 1.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) to record the transaction in. |
| `transactionId` | string | yes | A new UUID the client chooses, lowercase and hyphenated. Sending the same request again with the same ID returns the transaction recorded the first time. |
| `date` | string | yes | The date, YYYY-MM-DD, which must fall in an open fiscal year. |
| `lines` | array of [Line](#line) | yes | From 1 to 50 lines. The debit total must equal the credit total. |
| `partnerIds` | array of string | no | The partners the transaction names, by the IDs list_partners returns. |
| `supportingDocumentIds` | array of string | no | The registered supporting documents that evidence the transaction, by the IDs list_supporting_documents returns. |
| `tagIds` | array of string | no | The tags the transaction names, by the IDs list_tags returns. |

### `update_transaction`

Correct a transaction by replacing its date, lines, partners, tags, and supporting documents. The change is recorded as the next revision, and the earlier revisions stay readable. Both the date it had and the new date must fall in open fiscal years.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the transaction belongs to. |
| `transactionId` | string | yes | The transaction's ID. |
| `baseRevision` | integer, at least 1 | yes | The revision the update is based on: the transaction's current revision when it was last read. The update is refused if another change made a later one current. |
| `date` | string | yes | The date, YYYY-MM-DD, which must fall in an open fiscal year. |
| `lines` | array of [Line](#line) | yes | From 1 to 50 lines. The debit total must equal the credit total. |
| `partnerIds` | array of string | no | The partners the transaction names, by the IDs list_partners returns. |
| `supportingDocumentIds` | array of string | no | The registered supporting documents that evidence the transaction, by the IDs list_supporting_documents returns. |
| `tagIds` | array of string | no | The tags the transaction names, by the IDs list_tags returns. |

## Balances

### `get_general_ledger`

Get the general ledger of one account title over a fiscal year: its opening balance, then each live transaction of the year booked to it, by date and then ID, with the memos of the lines booked to it, the account titles booked against it, its debit and credit in yen, and the balance after it, then the closing balance. A balance is debits minus credits, negative when credits are larger. A transaction just written may take a moment to appear.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |
| `accountTitleId` | string | yes | The account title, by the ID list_account_titles returns. |

### `get_trial_balance`

Get the trial balance of a fiscal year: each account title with an opening balance or bookings in the year, with its opening balance, the year's debit and credit totals, and its closing balance, all in yen, then the debit and credit totals of every row. A balance is debits minus credits, negative when credits are larger. Opening balances are derived from every earlier fiscal year: balance sheet account titles carry over, and the rest start at zero, folded into 元入金.

| Argument | Type | Required | Description |
|---|---|---|---|
| `tenantId` | string | yes | The tenant (set of books) the year belongs to. |
| `year` | integer | yes | The calendar year. A sole proprietor's fiscal year runs from January to December. |

## Types

### Line

| Argument | Type | Required | Description |
|---|---|---|---|
| `credit` | [Side](#side) | no | The credit side. |
| `debit` | [Side](#side) | no | The debit side. A line has a debit side, a credit side, or both. |
| `memo` | string | no | A note on the line. |

### Side

| Argument | Type | Required | Description |
|---|---|---|---|
| `accountTitleId` | string | yes | The account title the side books to, by the ID list_account_titles returns. |
| `amount` | integer from 1 to 9007199254740991 | yes | The amount in yen, a positive integer. |
| `taxCategory` | `taxable10`, `taxable8`, `nonTaxable`, `taxExempt`, `outOfScope` | no | The consumption tax category. Omit it to take the account title's default. |
